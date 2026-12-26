//! As preferências do app (idioma, tema e a verificação de atualização ao abrir) num JSON pequeno na pasta de
//! config: `%APPDATA%\local-image` no Windows, `$XDG_CONFIG_HOME/local-image` ou `~/.config/local-image` fora
//! dele. Só essas escolhas moram aqui.
//!
//! Ler é tolerante: arquivo ausente ou ilegível dá o padrão, e os valores gravados pelas versões do piloto (`lab-ui`)
//! (`"lang": "Pt"`, ids de tema velhos) caem no equivalente — nunca impedem o app de abrir.
//!
//! The app can be open more than once over the same file, and a newer version may have written it: [`Store`] writes
//! only what changed in its own window, and keeps the rest as it is there.

use std::fs::{self, File, TryLockError};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::i18n;

/// O que o app lembra entre execuções.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    /// `auto` (segue o sistema) ou um código de `i18n::LANGUAGES`. `lang` era o nome no `lab-ui`.
    pub language: String,
    /// `system` (segue o sistema), `light` ou `dark`: os ids de `craft_icons::ThemeMode`.
    pub theme: String,
    /// Procurar uma release nova ao abrir o app. Ligada por padrão: a consulta do arranque roda e o prompt do
    /// updater abre se houver release nova. Desligada, a consulta não roda (o "Check for Updates…" das
    /// Configurações continua funcionando).
    pub check_updates_at_startup: bool,
}

fn auto_language() -> String {
    i18n::AUTO.to_string()
}

impl Default for Prefs {
    fn default() -> Self {
        Self { language: auto_language(), theme: craft_icons::ThemeMode::System.id().to_string(), check_updates_at_startup: true }
    }
}

impl Prefs {
    /// Preferências de um idioma e um modo (os testes montam o app com elas).
    #[cfg(test)]
    pub fn new(language: &str, theme: craft_icons::ThemeMode) -> Self {
        Self { language: language.to_string(), theme: theme.id().to_string(), check_updates_at_startup: true }
    }

    /// O modo de tema salvo; id desconhecido cai no Automático.
    pub fn mode(&self) -> craft_icons::ThemeMode {
        craft_icons::ThemeMode::from_id(&self.theme)
    }

    /// Lê o arquivo (ausente ou ilegível = padrão) e normaliza os valores antigos.
    pub fn load_from(path: &Path) -> Self {
        match read(path) {
            Ok(OnDisk::Settings(prefs, _)) => prefs,
            Ok(OnDisk::Nothing | OnDisk::Unreadable) | Err(_) => Self::default(),
        }
    }

    /// Each choice on its own: one that is missing, or that isn't written as this version writes it, is the default.
    fn from_fields(settings: &Map<String, Value>) -> Self {
        let default = Self::default();
        let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
        Self {
            language: text(settings.get("language").or_else(|| settings.get("lang"))).unwrap_or(default.language),
            theme: text(settings.get("theme")).unwrap_or(default.theme),
            check_updates_at_startup: settings.get("check_updates_at_startup").and_then(Value::as_bool).unwrap_or(default.check_updates_at_startup),
        }
        .normalized()
    }

    /// Os valores antigos no equivalente de hoje.
    fn normalized(mut self) -> Self {
        self.language = match self.language.as_str() {
            "Pt" => "pt-br".into(),
            "En" => "en".into(),
            "Es" => "es".into(),
            code if code == i18n::AUTO || i18n::LANGUAGES.contains(&code) => self.language,
            _ => auto_language(),
        };
        self.theme = self.mode().id().to_string();
        self
    }

    /// Each choice under its name in the file.
    fn fields(&self) -> [(&'static str, Value); 3] {
        let Self { language, theme, check_updates_at_startup } = self;
        [("language", language.as_str().into()), ("theme", theme.as_str().into()), ("check_updates_at_startup", (*check_updates_at_startup).into())]
    }
}

/// What the file holds.
enum OnDisk {
    Nothing,
    /// The choices, and all the file has as it has it: also what this version doesn't know.
    Settings(Prefs, Map<String, Value>),
    /// Something that is not a JSON object.
    Unreadable,
}

fn read(path: &Path) -> Result<OnDisk> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(OnDisk::Nothing),
        Err(e) => return Err(e),
    };
    let settings = serde_json::from_slice::<Map<String, Value>>(&bytes);
    Ok(settings.map_or(OnDisk::Unreadable, |settings| OnDisk::Settings(Prefs::from_fields(&settings), settings)))
}

/// How long a save waits for another window that is saving.
const LOCK_WAIT: Duration = Duration::from_secs(1);

/// The settings file, and what this window last read from it or wrote to it.
#[derive(Debug)]
pub struct Store {
    file: PathBuf,
    saved: Prefs,
}

impl Store {
    pub fn open(file: PathBuf) -> Self {
        Self { saved: Prefs::load_from(&file), file }
    }

    /// A file whose settings are `saved` (tests).
    #[cfg(test)]
    pub fn with(file: PathBuf, saved: Prefs) -> Self {
        Self { file, saved }
    }

    #[cfg(test)]
    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn saved(&self) -> &Prefs {
        &self.saved
    }

    /// Whether `prefs` has a choice that is not in the file yet: a save that failed.
    pub fn is_pending(&self, prefs: &Prefs) -> bool {
        self.saved != *prefs
    }

    /// Writes the choices of `prefs` that changed in this window; the rest stays as the file has it: what another
    /// window saved, a field of a newer version, a theme or a language this one doesn't know. A file that can't be
    /// understood is copied to `config.unreadable.json` before it is written over, and one that can't be read is left
    /// alone. After an error everything is still pending: the next save tries it again.
    pub fn save(&mut self, prefs: &Prefs) -> Result<()> {
        if !self.is_pending(prefs) {
            return Ok(());
        }
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let _saving = self.lock()?;
        let on_disk = match read(&self.file)? {
            OnDisk::Settings(_, settings) => Some(settings),
            OnDisk::Nothing => None,
            OnDisk::Unreadable => {
                fs::copy(&self.file, self.file.with_extension("unreadable.json"))?;
                None
            }
        };
        let all = on_disk.is_none();
        let mut settings = on_disk.unwrap_or_default();
        for ((name, ours), (_, before)) in prefs.fields().into_iter().zip(self.saved.fields()) {
            if all || ours != before {
                if name == "language" {
                    // Its name in the `lab-ui`: the versions up to 0.7.8 don't understand a file with both.
                    settings.remove("lang");
                }
                settings.insert(name.into(), ours);
            }
        }
        let text = serde_json::to_string_pretty(&settings)?;
        crate::files::replace(&self.file, |to| fs::write(to, text))?;
        self.saved = prefs.clone();
        Ok(())
    }

    /// One window at a time between reading the file and writing it. The system lets go of the lock with its holder,
    /// also after a crash. `None` where the folder's file system has no locks: better to save without one.
    fn lock(&self) -> Result<Option<File>> {
        let file = File::options().create(true).write(true).truncate(false).open(self.file.with_extension("lock"))?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::Error(_)) => return Ok(None),
                Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => std::thread::sleep(Duration::from_millis(10)),
                Err(TryLockError::WouldBlock) => return Err(Error::new(ErrorKind::TimedOut, crate::files::SETTINGS_BUSY)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_icons::ThemeMode;

    fn scratch(name: &str) -> PathBuf {
        crate::scratch::folder(name).join("config.json")
    }

    #[test]
    fn a_saved_choice_comes_back() {
        // The folder is made with the first save.
        let path = crate::scratch::folder("roundtrip").join("new").join("config.json");
        let prefs = Prefs::new("es", ThemeMode::Dark);
        let mut store = Store::open(path.clone());
        assert_eq!((store.saved(), store.is_pending(&prefs)), (&Prefs::default(), true));
        store.save(&prefs).expect("grava");
        assert!(!store.is_pending(&prefs));
        assert_eq!(Prefs::load_from(&path), prefs);
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        assert_eq!(Prefs::load_from(Path::new("/caminho/que/nao/existe.json")), Prefs::default());
        let path = scratch("broken");
        std::fs::write(&path, "{ isso não é json").expect("estraga");
        assert_eq!(Prefs::load_from(&path), Prefs::default());
    }

    /// O config.json do `lab-ui` (até a 0.11.x) abre com o mesmo idioma e tema.
    #[test]
    fn the_lab_ui_file_keeps_its_choices() {
        let path = scratch("lab-ui");
        std::fs::write(&path, r#"{"theme":"dark","lang":"Pt"}"#).expect("grava");
        assert_eq!(Prefs::load_from(&path), Prefs::new("pt-br", ThemeMode::Dark));
        std::fs::write(&path, r#"{"theme":"PunkPrincess","lang":"Klingon"}"#).expect("grava");
        assert_eq!(Prefs::load_from(&path), Prefs::default());
    }

    #[test]
    fn the_update_check_choice_comes_back() {
        let path = scratch("update-check");
        let mut prefs = Prefs::new("en", ThemeMode::Light);
        prefs.check_updates_at_startup = false;
        Store::open(path.clone()).save(&prefs).expect("grava");
        assert!(!Prefs::load_from(&path).check_updates_at_startup);
    }

    /// Um config.json de antes da opção (sem o campo) abre com a verificação ao abrir ligada.
    #[test]
    fn an_old_file_without_the_update_check_opens_checking() {
        let path = scratch("old-update-check");
        std::fs::write(&path, r#"{"language":"es","theme":"dark"}"#).expect("grava");
        assert!(Prefs::load_from(&path).check_updates_at_startup);
    }

    /// Two windows over the same file: each saves its own choice and keeps the other's.
    #[test]
    fn a_window_keeps_what_another_saved() {
        let path = scratch("two-windows");
        let start = Prefs::new("en", ThemeMode::Light);
        Store::open(path.clone()).save(&start).expect("a file");
        let (mut one, mut other) = (Store::open(path.clone()), Store::open(path.clone()));
        one.save(&Prefs { language: "es".into(), ..start.clone() }).expect("the language");
        other.save(&Prefs { check_updates_at_startup: false, ..start.clone() }).expect("the update check");
        let both = Prefs { check_updates_at_startup: false, ..Prefs::new("es", ThemeMode::Light) };
        assert_eq!(Prefs::load_from(&path), both);
        // Again from the first, whose window never heard of the other's choice.
        one.save(&Prefs::new("es", ThemeMode::Dark)).expect("the theme");
        assert_eq!(Prefs::load_from(&path), Prefs { theme: "dark".into(), ..both });
    }

    /// What this version doesn't know stays in the file until the person changes that very choice.
    #[test]
    fn what_a_newer_version_wrote_is_kept() {
        let path = scratch("newer");
        std::fs::write(&path, r#"{"language":"tlh","theme":"sepia","zoom":{"last":2}}"#).expect("a file");
        let on_disk = || serde_json::from_slice::<Value>(&std::fs::read(&path).expect("the file")).expect("JSON");
        let mut store = Store::open(path.clone());
        let mut prefs = store.saved().clone();
        assert_eq!(prefs, Prefs::default());
        prefs.check_updates_at_startup = false;
        store.save(&prefs).expect("saved");
        let mut expected = serde_json::json!({"language": "tlh", "theme": "sepia", "zoom": {"last": 2}, "check_updates_at_startup": false});
        assert_eq!(on_disk(), expected);
        prefs.theme = "dark".into();
        store.save(&prefs).expect("saved");
        expected["theme"] = "dark".into();
        assert_eq!(on_disk(), expected);
        prefs.language = "es".into();
        store.save(&prefs).expect("saved");
        expected["language"] = "es".into();
        assert_eq!(on_disk(), expected);
    }

    /// A choice that a newer version writes as something else is the default here, and spoils none of the others.
    #[test]
    fn a_choice_of_another_type_is_the_default_and_is_kept() {
        let path = scratch("other-type");
        std::fs::write(&path, r#"{"language":"es","theme":{"day":"sepia"},"check_updates_at_startup":false}"#).expect("a file");
        let mut prefs = Prefs { check_updates_at_startup: false, ..Prefs::new("es", ThemeMode::System) };
        assert_eq!(Prefs::load_from(&path), prefs);
        let on_disk = || serde_json::from_slice::<Value>(&std::fs::read(&path).expect("the file")).expect("JSON");
        let mut store = Store::open(path.clone());
        prefs.language = "en".into();
        store.save(&prefs).expect("saved");
        assert_eq!(on_disk(), serde_json::json!({"language": "en", "theme": {"day": "sepia"}, "check_updates_at_startup": false}));
        assert!(!path.with_file_name("config.unreadable.json").exists());
        prefs.theme = "dark".into();
        store.save(&prefs).expect("saved");
        assert_eq!(on_disk()["theme"], "dark");
    }

    /// With both names of the language in the file, today's counts.
    #[test]
    fn the_language_counts_over_its_old_name() {
        let path = scratch("both-names");
        std::fs::write(&path, r#"{"lang":"Pt","language":"es","theme":"dark"}"#).expect("a file");
        assert_eq!(Prefs::load_from(&path), Prefs::new("es", ThemeMode::Dark));
    }

    /// `lang` gives way to `language`, and only when the language changes.
    #[test]
    fn the_old_name_of_the_language_goes_with_the_next_choice() {
        let path = scratch("lang");
        std::fs::write(&path, r#"{"theme":"dark","lang":"Pt"}"#).expect("a file");
        let mut store = Store::open(path.clone());
        store.save(&Prefs::new("pt-br", ThemeMode::Light)).expect("the theme");
        assert_eq!(Prefs::load_from(&path), Prefs::new("pt-br", ThemeMode::Light));
        store.save(&Prefs::new("es", ThemeMode::Light)).expect("the language");
        assert_eq!(Prefs::load_from(&path), Prefs::new("es", ThemeMode::Light));
        assert!(!std::fs::read_to_string(&path).expect("the file").contains("\"lang\""));
    }

    /// Reading, merging and writing are one step for the other windows: with nothing between them, choices get lost.
    #[test]
    fn windows_that_save_at_the_same_time_lose_nothing() {
        let path = scratch("same-time");
        for round in 0..20 {
            let start = Prefs::new("en", ThemeMode::Light);
            std::fs::write(&path, r#"{"language":"en","theme":"light"}"#).expect("a file");
            let choices = [
                Prefs { language: "es".into(), ..start.clone() },
                Prefs { theme: "dark".into(), ..start.clone() },
                Prefs { check_updates_at_startup: false, ..start.clone() },
            ];
            let together = std::sync::Barrier::new(choices.len());
            std::thread::scope(|scope| {
                for choice in &choices {
                    scope.spawn(|| {
                        let mut store = Store::open(path.clone());
                        together.wait();
                        // On a slow disk the others may keep the file longer than a save waits.
                        let deadline = Instant::now() + Duration::from_secs(60);
                        while let Err(e) = store.save(choice) {
                            assert!(e.kind() == ErrorKind::TimedOut && Instant::now() < deadline, "{e}");
                        }
                    });
                }
            });
            let all = Prefs { check_updates_at_startup: false, ..Prefs::new("es", ThemeMode::Dark) };
            assert_eq!(Prefs::load_from(&path), all, "round {round}");
        }
    }

    /// Settings nobody can understand are kept aside before the app writes its own over them.
    #[test]
    fn an_unreadable_file_is_kept_before_it_is_written_over() {
        let path = scratch("kept");
        std::fs::write(&path, "{ by hand, and wrong").expect("a file");
        let prefs = Prefs::new("es", ThemeMode::Dark);
        Store::open(path.clone()).save(&prefs).expect("saved");
        assert_eq!(Prefs::load_from(&path), prefs);
        let kept = std::fs::read_to_string(path.with_file_name("config.unreadable.json")).expect("the copy");
        assert_eq!(kept, "{ by hand, and wrong");
    }

    /// A save that fails is still to be done, and the next one does it.
    #[test]
    fn a_save_that_failed_is_done_by_the_next_one() {
        let path = scratch("retry");
        // A folder where the file goes.
        std::fs::create_dir_all(&path).expect("a folder");
        let mut store = Store::with(path.clone(), Prefs::default());
        let mut prefs = Prefs { language: "es".into(), ..Prefs::default() };
        store.save(&prefs).expect_err("a folder is no file");
        assert!(store.is_pending(&prefs));
        std::fs::remove_dir(&path).expect("the folder goes");
        prefs.theme = "dark".into();
        store.save(&prefs).expect("saved");
        assert_eq!(Prefs::load_from(&path), prefs);
    }
}
