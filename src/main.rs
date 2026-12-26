//! Local Image — visualizador de imagens 100% local e offline.
//! Viewer + EXIF + export re-encodado (privacidade: EXIF nunca sobrevive).
//! Núcleo de decodificação e export em `img.rs`; idiomas em `i18n.rs`, preferências em `prefs.rs`, cores em
//! `theme.rs`, a casca da suíte (engrenagem, tema, paleta) em `shell.rs`.
//!
//! Visualização: a image crate decodifica → textura egui; zoom por roda do
//! mouse com âncora no cursor, pan com arrastar, encaixe na janela (tecla
//! 0), centralizar mantendo o zoom (tecla C), tela cheia preenchendo a tela
//! (F), janela no tamanho da imagem (R), setas ←/→ navegam a pasta, i
//! abre/fecha o painel EXIF. Vídeo não é decodificado: vai pro player do
//! sistema e o viewer segue pra próxima imagem à frente.
//!
//! Boot SEM arquivo = estado vazio: o miolo mostra o hint de abrir pasta, com
//! a pill primária que chama o seletor NATIVO do sistema (rfd) logo acima, e
//! o rodapé aceita o caminho digitado/colado. O app é só o VIEWER: gerenciar
//! arquivos (renomear, mover, excluir, criar pasta) é do gerenciador do SO,
//! que faz isso melhor — aqui o app fica leve e simples.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod automation;
mod files;
mod i18n;
mod img;
mod live;
mod pickers;
mod prefs;
mod shell;
mod system;
mod theme;
mod ui;
mod workarea;

#[cfg(test)]
mod scratch;
#[cfg(test)]
mod ui_tests;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use craft_platform::graphics::{FailureText, Launch, OpenGlProbe};
use craft_update::updater::{Action, Updater};
use eframe::egui;
use i18n::{tr, tr_fmt};
use prefs::{Prefs, Store};
use ui::{begin_dialog, ghost, line, modal_frame, pill};
use workarea::fit_to_work_area;

const APP_ID: &str = "local-image";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// O seletor NATIVO de pasta existe neste build? Desde a mudança pro rfd
/// global (padrão dos apps maduros) o diálogo nativo existe em todo SO:
/// Windows nativo, Linux via portal XDG (ver `src/pickers.rs`).
const NATIVE_PICKER: bool = true;

/// O menor tamanho da janela: a largura e a altura em que `ui_tests` mede cada diálogo e a barra estreita
/// (o teste `the_window_cannot_be_resized_below_the_size_the_dialogs_are_measured_at` cobra a relação).
const MIN_INNER_SIZE: [f32; 2] = [340.0, 640.0];

/// Ícone da janela (além do .exe cunhado no build.rs - Windows pega os
/// dois; AppImage/desktop só vendo com o PNG do pacote).
const ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");

/// Decodifica o PNG do ícone pra `IconData` (o `.with_icon` do egui).
fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(ICON_PNG).ok()?;
    let rgba = img.to_rgba8().into_raw();
    Some(egui::IconData { width: img.width(), height: img.height(), rgba })
}

fn main() -> ExitCode {
    // First of all. Windows: `Launch` may start a copy of this program just to see whether the OpenGL
    // driver loads; in that copy this ends the process. Whatever came before would run in the copy too.
    let opengl = craft_platform::graphics::answer_opengl_probe();

    // The control token's variable leaves the environment before anything else, in every mode, so no
    // process the app starts (the system's opener, the updater's helper, the file picker) inherits
    // it; its value goes on by hand: to the window's channel and to `mcp --connect`.
    let token_variable = match automation::control::channel_name() {
        Ok(name) => {
            let value = std::env::var_os(name.env_var());
            // SAFETY: this is the only thread of the process, so no other reads or writes the
            // environment. No static of this program starts one, and the only thing before this, the
            // probe, starts one only in the copy, where it ends the process and never returns.
            unsafe { std::env::remove_var(name.env_var()) };
            value
        }
        // A constant name: never refused (the channel would then refuse to open, saying why).
        Err(_) => None,
    };

    // JPEG XL: registra o decoder jxl-rs (o mesmo do Chrome/Firefox) no
    // `image` — processo inteiro, ANTES de qualquer open/dimensions.
    jxl_image_rs_integration::register_image_decoding_hook();

    // As the system gave them: a file name need not be valid text.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    // Windows: the update helper is a copy of this program started with `--finish-update`
    // (craft_update). It does nothing else.
    #[cfg(windows)]
    if let Some(result) = craft_update::self_update::finish(&craft_update::suite::LOCALIMAGE, &args) {
        return ExitCode::from(u8::from(result.is_err()));
    }

    // The command line (mcp, run, commands, the help) leaves before the window. The rest is the
    // window: a file (the "Open with" of Windows), `--control PORT` and the automation roots.
    if let Some(code) = automation::cli::run(&args, token_variable.clone()) {
        return ExitCode::from(code);
    }
    let asked = automation::launch::parse(&args).and_then(|launch| automation::launch::roots(&launch.roots).map(|roots| (launch, roots)));
    let (launch, roots) = match asked {
        Ok(asked) => asked,
        Err(e) => return refuse(&e, 2),
    };
    // The control channel (agents, scripts).
    // It listens on loopback before the window, so a taken port or a token that cannot be set up
    // fails here and not in the middle of use. The token: `--control-token`, else the variable taken
    // above, else a generated one written for the port. The `Control` goes with `creator` to the
    // app's state; its drop on the way out, whether a window opened or not, stops the channel and
    // removes the token file (no `std::process::exit` follows).
    let control = match launch.control.map(|port| automation::control::Control::start(port, launch.token, token_variable)) {
        None => None,
        Some(Ok(control)) => {
            // Not `eprintln!` once the channel is open: it panics when the write fails, and a panic
            // (an abort in the release build) would leave the token file behind.
            let mut err = std::io::stderr();
            let _ = writeln!(err, "local-image: control channel on 127.0.0.1:{}", control.port());
            // Where the token is, never the token itself.
            let _ = match control.token_file() {
                Some(file) => writeln!(err, "local-image: control token in {}", file.display()),
                None => writeln!(err, "local-image: control token chosen with --control-token or LOCALIMAGE_CONTROL_TOKEN"),
            };
            Some(control)
        }
        Some(Err(e)) => return refuse(&e, 1),
    };

    let settings = system::settings_folder();
    let store = Store::open(settings.join("config.json"));

    // "Abrir com" do Windows manda o caminho como primeiro arg.
    // canonicalize normaliza o casing/curto-caminho (o match com a listagem
    // depende disso); strip_verbatim tira o `\\?\` que o canonicalize devolve —
    // sem ele o prefixo vaza no rodapé e no breadcrumb.
    let initial_file = launch.file.and_then(|p| p.canonicalize().ok()).map(|p| img::strip_verbatim_path(&p));

    // "Abrir com" = janela no tamanho REAL da imagem (header only — sem
    // decode). ppp ainda é desconhecido aqui (points ≈ px em 100%); o
    // primeiro update corrige a escala e clampa na tela.
    let inner_size = initial_file.as_ref().and_then(|p| image::image_dimensions(p).ok()).map(|(w, h)| [w as f32, h as f32]).unwrap_or([900.0, 640.0]);

    let mut viewport = egui::ViewportBuilder::default().with_title("Local Image").with_inner_size(inner_size).with_min_inner_size(MIN_INNER_SIZE);
    // Ícone da janela (o .exe já cunha o mesmo no build.rs — Resources).
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    opening(opengl, store.saved(), &settings, control.is_some()).run_to_exit_code(options, creator(store, initial_file, control, roots))
}

/// Says why no window opens, for the exit code `code`. (Not `eprintln!`: it panics when the write fails.)
fn refuse(why: &str, code: u8) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "local-image: {why}");
    ExitCode::from(code)
}

/// How the window opens. On Windows: never Vulkan, OpenGL only where DirectX 12 has no usable GPU and its driver
/// loads in a copy of the app, and a second start when the first finds no graphics. When nothing opens, a message
/// says so, in the language of the settings: this sets it, for the interface as well. With a control channel a
/// program opened the app, and the message goes to stderr. The record of the start's graphics goes to `settings`,
/// the app's settings folder (the app has no log).
fn opening(opengl: OpenGlProbe, prefs: &Prefs, settings: &Path, automated: bool) -> Launch {
    i18n::set_language(&prefs.language);
    // A relative folder (no profile in the environment) would leave the file wherever the app was started from.
    let record = settings.is_absolute().then(|| settings.join("graphics.log"));
    Launch::new(APP_ID)
        .probe_opengl(opengl)
        .automated(automated)
        .record_in(record)
        .failure_text(FailureText::default().translated(|source| i18n::tr_text(source).to_owned()))
}

/// Makes the app, once there is a window for it. It runs once at most, whatever the number of starts; when no window
/// opens it is dropped, and the control channel with it.
fn creator(
    store: Store,
    initial_file: Option<PathBuf>,
    control: Option<automation::control::Control>,
    roots: Option<craft_mcp::automation::Roots>,
) -> eframe::AppCreator<'static> {
    Box::new(move |cc| {
        // O carregador de SVG dos ícones da suíte (craft-icons).
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, store.saved().mode());
        // Linux: a escolha clara/escura do desktop, que o winit não informa.
        craft_desktop_theme::follow(&cc.egui_ctx);
        let mut app = ImageApp::new(store, initial_file, control, roots);
        // Check de update no arranque: achou release nova, o prompt do updater abre sozinho
        // (craft_update::dialog), a nao ser que a pessoa o tenha desligado nas Configurações.
        app.check_updates_at_start(&cc.egui_ctx);
        Ok(Box::new(app))
    })
}

/// Trabalho pesado fora da UI (thread de decode).
enum Job {
    List(String),
    Decode(PathBuf),
    Exif(PathBuf),
    /// Export de privacidade: re-encoda girado `deg` (múltiplo de 90 — a
    /// rotação corrente do viewer) como PNG ao lado do original
    /// (`nome.clean.png`) — EXIF nunca sobrevive.
    Export(PathBuf, u32),
}

enum Done {
    List(Result<Vec<PathBuf>, String>),
    Decode { path: PathBuf, result: Result<(egui::ColorImage, Option<img::ImageInfo>), String> },
    Exif(Vec<(&'static str, String)>),
    Export(Result<PathBuf, String>),
}

fn spawn_job(job: Job, tx: Sender<Done>) {
    std::thread::spawn(move || match job {
        Job::List(dir) => {
            let _ = tx.send(Done::List(img::list_dir(&dir)));
        }
        Job::Decode(path) => {
            // Dimensões/tamanho sem decodificar de novo (cabeçalho).
            let info = img::image_info(&path).ok();
            let result = image::open(&path).map(|im| {
                let rgba = im.to_rgba8();
                (egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()), info)
            });
            let _ = tx.send(Done::Decode { path, result: result.map_err(|e| e.to_string()) });
        }
        Job::Exif(path) => {
            let _ = tx.send(Done::Exif(img::exif_info(&path)));
        }
        Job::Export(src, deg) => {
            let dst = src.with_extension("clean.png");
            let _ = tx.send(Done::Export(img::export(&src, &dst, deg, None, 90).map(|_| dst)));
        }
    });
}

/// How long an export holds an update: one that never ends (a folder of the network that is gone) must not hold it for
/// ever.
const EXPORT_LIMIT: Duration = Duration::from_secs(5 * 60);

/// How long the end of the Windows session waits for the exports, counted from before the last save, out of the 5
/// seconds the system gives.
const EXPORT_GRACE: Duration = Duration::from_secs(2);

/// An export being written.
struct Export {
    done: Receiver<Done>,
    since: Instant,
}

struct ImageApp {
    prefs: Prefs,
    /// Where the preferences are saved.
    store: Store,
    /// The last save failed, and the person was told.
    save_failed: bool,
    dir: String,
    files: Vec<PathBuf>,
    idx: Option<usize>,
    /// Última imagem decodificada (path → textura) — trocou de imagem,
    /// trocou de textura (sem cache infinito: RAM manda).
    tex: Option<(PathBuf, egui::TextureHandle)>,
    exif: Option<Vec<(&'static str, String)>>,
    /// The exports being written. Each has a channel of its own: the next file's EXIF takes the place of `rx`.
    exports: Vec<Export>,
    /// Canal geral: List / Exif.
    rx: Option<Receiver<Done>>,
    /// Canal dedicado do Decode — não pode ser sobrescrito pelo Exif.
    decode_rx: Option<Receiver<Done>>,
    /// Seletor nativo de pasta (async: resposta chega num frame posterior).
    pickers: pickers::Pickers,
    status: String,
    // viewport do zoom
    zoom: f32,
    pan: egui::Vec2,
    fit: bool,
    /// Pedido de "centralizar mantendo o zoom" (tecla C / botão ◎): o offset
    /// depende do `avail` do painel central, então é consumido lá dentro.
    center_pending: bool,
    show_exif: bool,
    /// Rotação do viewer em quartos de volta horário (0..3). Persiste na
    /// sessão (varredura de fotos giradas não re-gira a cada foto).
    rot: u32,
    /// Se o app foi aberto com um arquivo via args, guardamos o path até
    /// a lista da pasta estar pronta (decode é async via channel).
    initial_file: Option<PathBuf>,
    /// Interface visível (toolbar/rodapé). "Abrir com" abre limpa (só a
    /// imagem); clique na imagem ou F traz de volta.
    chrome: bool,
    /// Ajuste único de escala/tamanho da janela após o primeiro frame
    /// (corrige ppp != 1.0 e clampa imagens maiores que a tela).
    window_fix: Option<[f32; 2]>,
    /// Viewport vista no frame anterior (largura×altura do `inner_rect`) —
    /// detecta o resize da tela cheia e agenda o frame extra de assentamento.
    last_vp: Option<[f32; 2]>,
    /// Preencher a tela (cover) pendente do F que ENTROU em fullscreen: o
    /// zoom final depende do `avail` da viewport JÁ em tela cheia, então
    /// fica pendente e é aplicado no painel central até a viewport assentar.
    fs_cover: bool,
    /// Verificação e instalação de atualização (craft_update): check no
    /// arranque/pedido, prompt egui próprio e self-update em thread própria.
    updater: Updater,
    /// Janela de Configurações (idioma, tema, verificação de atualização ao abrir, Sobre) — a engrenagem e a
    /// paleta abrem (`shell.rs`).
    settings_open: bool,
    /// Paleta de comandos da suíte (lupa e Ctrl+K).
    palette: craft_palette::Palette,
    /// "Sair" da paleta: o quadro responde com `ViewportCommand::Close`.
    quit: bool,
    /// Zoom pedido pela paleta (fator): o painel central aplica ancorado no centro da imagem.
    zoom_request: Option<f32>,
    /// O canal de controle do `--control PORT` (agentes e scripts), quando o app foi iniciado com ele.
    control: Option<automation::control::Control>,
    /// As raízes de automação dadas com `--control` (nenhuma: nada é confinado).
    roots: Option<craft_mcp::automation::Roots>,
}

impl ImageApp {
    fn new(
        store: Store,
        initial_file: Option<PathBuf>,
        control: Option<automation::control::Control>,
        roots: Option<craft_mcp::automation::Roots>,
    ) -> Self {
        Self {
            prefs: store.saved().clone(),
            store,
            save_failed: false,
            dir: String::new(),
            files: Vec::new(),
            idx: None,
            tex: None,
            exif: None,
            exports: Vec::new(),
            rx: None,
            decode_rx: None,
            pickers: pickers::Pickers::default(),
            status: String::new(),
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            fit: true,
            center_pending: false,
            show_exif: false,
            rot: 0,
            initial_file: initial_file.clone(),
            chrome: initial_file.is_none(),
            window_fix: initial_file.as_ref().and_then(|p| image::image_dimensions(p).ok()).map(|(w, h)| [w as f32, h as f32]),
            last_vp: None,
            fs_cover: false,
            updater: system::updater(),
            settings_open: false,
            palette: craft_palette::Palette::default(),
            quit: false,
            zoom_request: None,
            control,
            roots,
        }
    }

    /// Se a verificação do arranque roda: a opção de Configurações, ligada por padrão.
    fn wants_the_startup_update_check(prefs: &Prefs) -> bool {
        prefs.check_updates_at_startup
    }

    /// A verificação de atualização do arranque: só quando a pessoa não a desligou em Configurações
    /// (a manual continua lá). A decisão é uma função à parte porque chamá-la de verdade dispara uma
    /// consulta de rede, que teste não faz.
    fn check_updates_at_start(&mut self, ctx: &egui::Context) {
        if Self::wants_the_startup_update_check(&self.prefs) {
            self.updater.check_at_start(ctx);
        }
    }

    /// Vai para a imagem anterior (`-1`) ou a próxima (`1`), se houver.
    fn step(&mut self, delta: isize) {
        if let Some(i) = self.idx.and_then(|i| i.checked_add_signed(delta))
            && i < self.files.len()
        {
            self.goto(i);
        }
    }

    /// Gira o viewer em quartos de volta horários (`1` = horário, `3` = anti-horário).
    fn rotate(&mut self, quarters: u32) {
        self.rot = (self.rot + quarters) % 4;
        self.refit();
    }

    /// Exporta a imagem atual re-encodada, sem EXIF (ao lado do original).
    fn export_clean(&mut self) {
        if let Some(p) = self.current() {
            let (tx, done) = std::sync::mpsc::channel();
            spawn_job(Job::Export(p.clone(), (self.rot % 4) * 90), tx);
            self.exports.push(Export { done, since: Instant::now() });
        }
    }

    /// Pede a janela do tamanho da imagem atual (já com a rotação aplicada).
    fn resize_to_image(&mut self) {
        let size = self.tex.as_ref().map(|(_, t)| displayed_size(t, self.rot));
        if let Some(s) = size {
            self.window_fix = Some([s.x, s.y]);
        }
    }

    /// Alterna a tela cheia. ENTRAR preenche a tela (cover): sai do fit e deixa o zoom "cover" pendente — o avail
    /// da viewport em tela cheia só existe DEPOIS que o SO aplica o comando, então é consumido no painel central.
    /// SAIR volta pro fit (contain).
    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        if fs {
            self.refit();
            self.fs_cover = false;
        } else {
            self.fit = false;
            self.zoom = 1.0;
            self.pan = egui::Vec2::ZERO;
            self.fs_cover = true;
        }
        ctx.request_repaint();
    }

    /// What an export came to, in the footer.
    fn show_export(&mut self, done: Done) {
        match done {
            Done::Export(Ok(dst)) => self.status = tr_fmt("exported: {path}", &[("path", &dst.display().to_string())]),
            // A text of `files.rs` has a translation; the system's come in its language.
            Done::Export(Err(e)) => self.status = format!("⚠ {}", i18n::tr_text(&e)),
            // An export's channel carries nothing else.
            Done::List(_) | Done::Decode { .. } | Done::Exif(_) => {}
        }
    }

    /// Takes the exports that ended.
    fn drain_exports(&mut self) {
        for export in std::mem::take(&mut self.exports) {
            match export.done.try_recv() {
                Ok(done) => self.show_export(done),
                Err(TryRecvError::Empty) => self.exports.push(export),
                // Its thread panicked and will never answer (a release build ends the whole app there).
                Err(TryRecvError::Disconnected) => {}
            }
        }
    }

    /// Whether closing the app now would cut something the person or an agent started: an export being written, the
    /// folder dialog, a reply of the control channel. An update waits for it. The path typed in the footer is quick to
    /// type again, and a choice that could not be saved could wait for ever: neither counts.
    fn work_in_progress(&self) -> bool {
        self.exports.iter().any(|export| export.since.elapsed() < EXPORT_LIMIT)
            || self.pickers.pending()
            || self.control.as_ref().is_some_and(automation::control::Control::is_answering)
    }

    /// The update card for this frame (`show` is [`Updater::show_if`]), and what it asks for. The close goes through
    /// the window (`ViewportCommand::Close`): the updater's helper installs and starts the app again once it is gone.
    fn update_step(&mut self, ctx: &egui::Context, show: impl FnOnce(&mut Updater, &egui::Context, bool) -> Action) {
        let can_close = !self.work_in_progress();
        match show(&mut self.updater, ctx, can_close) {
            Action::None => {}
            Action::OpenUrl(url) => {
                // The page of the release, for an installation that doesn't update itself (a loose zip).
                if let Err(e) = system::open(&url) {
                    self.status = format!("⚠ {e}");
                }
            }
            Action::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    /// Windows is signing out or shutting down, and may end the process as soon as `Ending` is handled. What could
    /// still be lost is a choice whose save had failed, tried once more, and an export under way, which gets a moment
    /// to end (its thread needs nothing of this one; cut, it leaves the export that was there). Nothing is asked.
    fn before_the_session_ends(&mut self, phase: eframe::SessionEndPhase) {
        if phase == eframe::SessionEndPhase::Cancelled {
            return;
        }
        // Before the save, which may itself wait for another window: both are out of the same few seconds.
        let started = Instant::now();
        self.save_prefs();
        if phase == eframe::SessionEndPhase::Ending {
            for export in std::mem::take(&mut self.exports) {
                match export.done.recv_timeout(EXPORT_GRACE.saturating_sub(started.elapsed())) {
                    Ok(done) => self.show_export(done),
                    Err(RecvTimeoutError::Timeout) => self.exports.push(export),
                    // As in `drain_exports`.
                    Err(RecvTimeoutError::Disconnected) => {}
                }
            }
        }
    }

    /// Enfileira um job nos canais genéricos (List / Exif).
    fn request(&mut self, job: Job) {
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_job(job, tx);
        self.rx = Some(rx);
    }

    /// Enfileira um decode — canal dedicado para não ser sobrescrito.
    fn request_decode(&mut self, job: Job) {
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_job(job, tx);
        self.decode_rx = Some(rx);
    }

    fn current(&self) -> Option<&PathBuf> {
        // `.get` e não indexação: a lista pode ser re-listada pelo rodapé por
        // baixo do viewer, e um `idx` velho estouraria.
        self.idx.and_then(|i| self.files.get(i))
    }

    fn goto(&mut self, i: usize) {
        if i < self.files.len() {
            self.idx = Some(i);
            self.tex = None;
            self.exif = None;
            self.refit();
            let path = self.files[i].clone();
            // Vídeo: a image crate não abre contêiner — decodificar daria
            // erro e o Exif giraria pra sempre. Abre no player do sistema e
            // salta pra próxima IMAGEM à frente (senão o viewer pararia no
            // primeiro vídeo da pasta); sem imagem à frente, fica no vídeo
            // com o placeholder do painel central.
            if img::is_video(&path) {
                self.status = match system::open(&path.to_string_lossy()) {
                    Ok(()) => format!("▶ {}", tr("video — opened in the system player")),
                    Err(e) => format!("⚠ {e}"),
                };
                // Busca num `let` separado: o iterador empresta `files` e
                // não pode viver até o `self.goto` (que pede &mut self).
                let next = (i + 1..self.files.len()).find(|j| img::is_image(&self.files[*j]));
                if let Some(next) = next {
                    self.goto(next);
                }
                return;
            }
            self.request_decode(Job::Decode(path.clone()));
            self.request(Job::Exif(path));
        }
    }

    /// Abre a pasta do rodapé do viewer (o campo binda em `self.dir`, que
    /// ali é sempre o caminho da pasta aberta — limpo no Enter). O caminho
    /// passa pelo saneamento: colar do "Copiar como caminho" do Windows traz
    /// aspas em volta.
    fn open_dir(&mut self) {
        let dir = img::sanitize_path_input(&self.dir);
        if dir.is_empty() {
            return;
        }
        // Devolve o caminho limpo pro campo: o usuário vê o que abriu.
        self.dir = dir.clone();
        // Pasta nova = o viewer recomeça: sem o reset, o open_first do dreno
        // não dispara (idx ocupado) e o viewer ficaria no idx da pasta
        // anterior.
        self.idx = None;
        self.tex = None;
        self.exif = None;
        self.request(Job::List(dir));
    }

    /// Volta pro modo "encaixar" (contain). Toda transição manual→fit precisa
    /// zerar o zoom junto: `fit` desenha com `base_scale * zoom`, e um zoom
    /// residual (scroll/drag anteriores) fazia a imagem sair do encaixe
    /// duplicada/truncada (bug 0.2.0: sair do fullscreen, C, mover).
    fn refit(&mut self) {
        self.fit = true;
        self.zoom = 1.0;
        self.pan = egui::Vec2::ZERO;
        self.center_pending = false;
    }
}

/// Tamanho exibido da textura com rotação aplicada (90°/270° trocam eixos).
fn displayed_size(tex: &egui::TextureHandle, rot: u32) -> egui::Vec2 {
    let s = tex.size_vec2();
    if rot % 2 == 1 { egui::vec2(s.y, s.x) } else { s }
}

/// Atalho de uma tecla só (R, F, C, I, 0, `[`, `]`): vale sem Ctrl, Alt, Shift nem Cmd. Ctrl+C é "copiar" do
/// sistema e Ctrl+F, Ctrl+I, Alt+R… são dos atalhos de quem usa o app, não do viewer.
fn plain_key(ctx: &egui::Context, key: egui::Key) -> bool {
    ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && modifiers.is_none())))
}

/// Quanto da imagem (em px de tela) fica sempre visível por eixo: o pan
/// pode levar a imagem pro canto, nunca pra fora ("arrastar às cegas").
const MIN_VISIBLE: f32 = 48.0;

/// Limita o pan do viewer: imagem menor que o canvas num eixo → centrada
/// nesse eixo (arrastar ali não tinha função); maior → no máximo
/// (tamanho − MIN_VISIBLE) fora de cada lado. Eixo de canvas menor que
/// 2×MIN_VISIBLE também centraliza — clamp com min>max entraria em pânico.
fn clamp_pan(rect: egui::Rect, size: egui::Vec2, pan: &mut egui::Vec2) {
    pan.x = clamp_axis(rect.width(), size.x, pan.x);
    pan.y = clamp_axis(rect.height(), size.y, pan.y);
}

/// Regra de um eixo: centraliza quando o clamp não tem espaço válido
/// (imagem menor que o canvas ou canvas anão), senão aperta nos limites.
fn clamp_axis(rect_len: f32, size_len: f32, pan: f32) -> f32 {
    if size_len <= rect_len {
        // Cabe inteira: centrada — pan ali só deslocaria pra fora.
        (rect_len - size_len) / 2.0
    } else {
        let min = MIN_VISIBLE - size_len;
        let max = rect_len - MIN_VISIBLE;
        // Canvas anão (< 2×MIN_VISIBLE) inverte min/max: clamp pânica.
        if min < max { pan.clamp(min, max) } else { (rect_len - size_len) / 2.0 }
    }
}

/// Pinta a textura em `dest` girada em quartos de volta horário — mesh
/// com os cantos do UV permutados (`painter.image` só mapeia rect→rect,
/// rotação de 90° não é expressável assim).
fn paint_rotated(painter: &egui::Painter, tex: egui::TextureId, dest: egui::Rect, rot: u32) {
    let white = egui::Color32::WHITE;
    let (dtl, utl) = (dest.left_top(), egui::pos2(0.0, 0.0));
    let (dtr, utr) = (dest.right_top(), egui::pos2(1.0, 0.0));
    let (dbr, ubr) = (dest.right_bottom(), egui::pos2(1.0, 1.0));
    let (dbl, ubl) = (dest.left_bottom(), egui::pos2(0.0, 1.0));
    // Rotação horário: o pixel do canto superior-esquerdo da textura vai
    // parar no canto superior-direito do destino (e segue a volta).
    let v = |pos: egui::Pos2, uv: egui::Pos2| egui::epaint::Vertex { pos, uv, color: white };
    let quad = match rot % 4 {
        0 => [v(dtl, utl), v(dtr, utr), v(dbr, ubr), v(dbl, ubl)],
        1 => [v(dtl, ubl), v(dtr, utl), v(dbr, utr), v(dbl, ubr)],
        2 => [v(dtl, ubr), v(dtr, ubl), v(dbr, utl), v(dbl, utr)],
        _ => [v(dtl, utr), v(dtr, ubr), v(dbr, ubl), v(dbl, utl)],
    };
    let mut mesh = egui::Mesh::default();
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    mesh.vertices = quad.to_vec();
    mesh.texture_id = tex;
    painter.add(egui::Shape::mesh(mesh));
}

/// Placeholder do painel central quando o arquivo atual é vídeo (o viewer
/// não decodifica contêiner — o vídeo foi pro player do sistema): hint
/// traduzido + nome do arquivo, centrados, em tinta fraca. Desenhado à mão
/// porque `centered_and_justified` só aceita UM widget e aqui são duas
/// linhas de tamanhos diferentes. O `rect` vem do caller (a área do clique
/// que revela a interface).
fn video_placeholder(ui: &mut egui::Ui, rect: egui::Rect, hint: &str, name: &str) {
    let painter = ui.painter_at(rect);
    let weak = ui.visuals().weak_text_color();
    let f_hint = egui::TextStyle::Body.resolve(ui.style());
    let f_name = egui::TextStyle::Small.resolve(ui.style());
    let gap = ui.spacing().item_spacing.y;
    let hint_galley = painter.layout(hint.to_owned(), f_hint, weak, rect.width());
    let name_galley = painter.layout(name.to_owned(), f_name, weak, rect.width());
    // Bloco centrado na área do viewer: alturas medidas dos próprios galleys
    // (sem constante mágica de "altura de duas linhas").
    let total_h = hint_galley.size().y + gap + name_galley.size().y;
    let top = rect.center().y - total_h / 2.0;
    let hint_pos = egui::pos2(rect.center().x - hint_galley.size().x / 2.0, top);
    let name_pos = egui::pos2(rect.center().x - name_galley.size().x / 2.0, top + hint_galley.size().y + gap);
    painter.galley(hint_pos, hint_galley, weak);
    painter.galley(name_pos, name_galley, weak);
}

impl ImageApp {
    /// Um quadro da interface: o `eframe::App::ui` e os testes de UI (`ui_tests.rs`) chamam isto.
    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        if self.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Canal de controle (`--control PORT`): responde o que o agente pediu, com o estado da janela.
        self.pump_control(ctx);

        // Updater (craft_update): drena o check/instalação pendente (o tick
        // acorda a UI por si). Resultado de um check PEDIDO sai na barra de
        // status do rodapé; release nova abre o prompt do updater lá embaixo.
        self.updater.tick(ctx);
        // Com as Configurações abertas o resultado aparece nelas (shell.rs), não no rodapé.
        match self.updater.status().clone() {
            _ if self.settings_open => {}
            craft_update::updater::Status::UpToDate => {
                self.status = tr("up to date").to_string();
                self.updater.dismiss_status();
            }
            craft_update::updater::Status::Failed(e) => {
                self.status = format!("⚠ {e}");
                self.updater.dismiss_status();
            }
            _ => {}
        }
        // Seletor nativo (src/pickers.rs): consome a resposta que chegou da
        // thread (ela acorda este frame com request_repaint).
        for picked in self.pickers.take() {
            match picked {
                pickers::Picked::Folder(dir) => {
                    self.dir = dir.to_string_lossy().into_owned();
                    self.open_dir();
                }
            }
        }
        // Se abriu com um arquivo via args, dispara o scan da pasta agora.
        if let Some(ref p) = self.initial_file
            && self.dir.is_empty()
            && let Some(parent) = p.parent()
        {
            let dir = parent.to_string_lossy().to_string();
            self.dir = dir.clone();
            self.request(Job::List(dir));
            ctx.request_repaint();
            return;
        }

        // Fullscreen/resize: o tamanho da viewport muda FORA do egui, como
        // evento do SO. Com `fit` ativo o encaixe é recalculado todo frame,
        // mas o frame do próprio evento pode ainda ver o tamanho velho —
        // um frame EXTRA logo após a mudança garante a re-avaliação com a
        // área já assentada (sem isso o app idle não repinta de novo).
        let mut vp_changed = false;
        let vp = ctx.input(|i| {
            let r = i.viewport().inner_rect.unwrap_or_else(|| i.raw.screen_rect.unwrap_or(egui::Rect::NOTHING));
            [r.width(), r.height()]
        });
        if self.last_vp.is_none() {
            self.last_vp = Some(vp); // baseline do boot
        } else if self.last_vp != Some(vp) {
            self.last_vp = Some(vp);
            vp_changed = true;
            if self.fit || self.fs_cover {
                ctx.request_repaint();
            }
        }

        // Ajuste da janela pro tamanho da imagem ("Abrir com" no boot e
        // tecla R): px→points, clamp na área útil (taskbar descontada) e
        // centralização — `workarea.rs`.
        if let Some([w, h]) = self.window_fix.take() {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            if !fullscreen {
                let (inner, pos) = fit_to_work_area(ctx, w, h);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(inner));
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
            }
        }

        // Under a modal (the update card, the Settings, any other) the app reads no key: the keyboard is the modal's.
        // `craft-update` already keeps the keys of its card, and this doesn't count on it.
        let modal = ctx.memory(|m| m.top_modal_layer()).is_some();
        // Ctrl+K: the palette. Not over a modal.
        if !modal && craft_palette::Palette::shortcut_pressed(ctx) {
            self.palette.toggle();
        }
        // With the palette open the viewer's shortcuts stay quiet too (it is no modal, and Esc and the arrows are its).
        let overlay = modal || self.settings_open || self.palette.is_open();

        // Atalhos de LETRA só fora de campo de texto (o rodapé tem o
        // caminho da pasta: digitar "f" não pode disparar tela cheia).
        let kb_free = !ctx.egui_wants_keyboard_input() && !overlay;

        // R = redimensiona a janela pra imagem ATUAL (abriu com uma,
        // navegou pras setas — a janela acompanha a nova). Dims já com a
        // rotação aplicada (90° troca os eixos).
        if kb_free && plain_key(ctx, egui::Key::R) {
            self.resize_to_image();
            // O resize roda no PRÓXIMO frame — sem isso o app idle não
            // repinta e o comando nunca executa.
            ctx.request_repaint();
        }

        // [ / ] = girar 90° (anti-horário / horário) — a rotação é do
        // VIEWER (pan/zoom/fit seguem as dimensões giradas; o export
        // usa o mesmo ângulo).
        if kb_free && self.tex.is_some() {
            if plain_key(ctx, egui::Key::OpenBracket) {
                self.rotate(3);
            }
            if plain_key(ctx, egui::Key::CloseBracket) {
                self.rotate(1);
            }
        }

        // Drena resultados das threads; `goto(0)` fica fora do borrow.
        let mut open_first = false;
        // `goto` de revalidação da lista (ver o braço `List(Ok)`).
        let mut revalidate_goto: Option<usize> = None;
        if let Some(rx) = &self.rx {
            while let Ok(done) = rx.try_recv() {
                match done {
                    Done::List(Ok(files)) => {
                        self.files = files;
                        self.status.clear();
                        // `idx` ocupado = o usuário já está numa foto: um List
                        // atrasado (rodapé, "Abrir com") não pode pular ele de
                        // volta pra foto 0.
                        if !self.files.is_empty() && self.idx.is_none() {
                            open_first = true;
                        }
                        // A lista pode ter mudado por baixo do viewer (a
                        // pasta foi re-listada pelo rodapé): revalida o índice
                        // e a textura — foto removida vira "sem foto" e
                        // textura de outro arquivo é redecodificada. O `goto`
                        // fica pra DEPOIS do laço: dentro dele o `self.rx`
                        // ainda está emprestado.
                        if self.idx.is_some_and(|i| i >= self.files.len()) {
                            self.idx = None;
                            self.tex = None;
                            self.exif = None;
                        } else if let Some(path) = self.current().cloned() {
                            let stale = match &self.tex {
                                Some((t, _)) => t != &path,
                                None => true,
                            };
                            if stale && img::is_image(&path) {
                                revalidate_goto = self.idx;
                            }
                        }
                    }
                    Done::List(Err(e)) => {
                        // Só o aviso no rodapé — nada de recuperação de campo
                        // (o campo da pasta segue ali, sempre visível). A
                        // lista em memória sai junto pra o viewer cair no
                        // estado vazio em vez de girar spinner numa pasta que
                        // não abriu. O `initial_file` some pra um boot com
                        // caminho ruim não reapontar a foto depois.
                        self.status = format!("⚠ {e}");
                        self.files.clear();
                        self.initial_file = None;
                    }
                    Done::Exif(entries) => self.exif = Some(entries),
                    // These have channels of their own (`decode_rx`, `exports`).
                    Done::Decode { .. } | Done::Export(_) => {}
                }
            }
            if matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) {
                self.rx = None;
            }
        }
        self.drain_exports();
        // Canal dedicado do decode (não compartilhado com Exif). O
        // resultado SÓ entra se ainda for a imagem atual — navegação
        // rápida tinha race: o decode antigo chegava atrasado e
        // sobrescrevia a imagem errada.
        if let Some(rx) = &self.decode_rx {
            while let Ok(done) = rx.try_recv() {
                if let Done::Decode { path, result } = done {
                    if self.current() != Some(&path) {
                        continue; // usuário já navegou pra outra
                    }
                    match result {
                        Ok((image, info)) => {
                            if let Some(i) = info {
                                self.status = format!("{}×{} · {:.1} MB", i.width, i.height, i.size_bytes as f64 / 1e6);
                            }
                            let tex = ctx.load_texture("view", image, egui::TextureOptions::default());
                            self.tex = Some((path, tex));
                        }
                        Err(e) => self.status = format!("⚠ {e}"),
                    }
                }
            }
            if matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) {
                self.decode_rx = None;
            }
        }
        if open_first {
            if let Some(ref target) = self.initial_file {
                if let Some(i) = self.files.iter().position(|f| f == target) {
                    self.goto(i);
                } else {
                    self.goto(0);
                }
            } else {
                self.goto(0);
            }
            self.initial_file = None;
        }
        // Textura de outro arquivo (lista trocou por baixo do viewer):
        // redecodifica a foto do índice corrente.
        if let Some(i) = revalidate_goto {
            self.goto(i);
        }
        // Repaint enquanto QUALQUER job estiver no ar. Antes só o canal
        // genérico (rx) agendava: se o Exif terminasse antes do decode, o
        // app ficava idle e a imagem só aparecia quando o usuário movia
        // o mouse — o "às vezes demora" do viewer.
        if self.rx.is_some() || self.decode_rx.is_some() || !self.exports.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }

        // Atalhos de navegação.
        if !overlay && ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            self.step(-1);
        }
        if !overlay && ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            self.step(1);
        }
        if !overlay && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.chrome && self.show_exif {
                self.show_exif = false;
            } else {
                // Só manda o comando quando está em tela cheia (idem toggle
                // abaixo: sair dela muda a área → re-encaixa a imagem).
                let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                if fs {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    self.refit();
                    self.fs_cover = false;
                    ctx.request_repaint();
                }
            }
        }
        // F = tela cheia; 0 = encaixar. ENTRAR preenche a tela (cover):
        // sai do fit e deixa o zoom "cover" pendente — o avail da viewport
        // em tela cheia só existe DEPOIS que o SO aplica o comando, então
        // é consumido no painel central (o watch de last_vp agenda o frame
        // extra da viewport assentada). SAIR volta pro fit (contain).
        // Alternar a tela cheia muda a viewport FORA do egui: sem repaint
        // agendado o app idle não refaz o layout e a imagem continuava no
        // tamanho da janela antiga.
        if kb_free && plain_key(ctx, egui::Key::F) {
            self.toggle_fullscreen(ctx);
        }
        // C = centralizar mantendo o zoom (o offset materializa como pan,
        // igual ao primeiro scroll saindo do fit); 0 = fit completo.
        if kb_free && self.tex.is_some() && plain_key(ctx, egui::Key::C) {
            self.center_pending = true;
        }
        if kb_free && plain_key(ctx, egui::Key::Num0) {
            self.refit();
        }
        // i = painel EXIF (mesma guarda de letra: digitar "i" no campo do
        // rodapé não pode abrir o painel).
        if kb_free && plain_key(ctx, egui::Key::I) {
            self.show_exif = !self.show_exif;
        }

        // Interface: toolbar/rodapé só quando `chrome`.
        let chrome = self.chrome;
        if chrome {
            egui::containers::Panel::top("topo").show(ui, |ui| {
                // Janela estreita: o contador sai primeiro e, mais estreita ainda, os botões de girar, exportar e
                // centralizar (a paleta tem os três) — assim nada cobre o título nem os botões da suíte.
                let width = ctx.viewport_rect().width();
                let (show_count, show_tools) = (width >= 480.0, width >= 440.0);
                ui.horizontal(|ui| {
                    ui.strong("Local Image");
                    if show_count {
                        let n = self.idx.map(|i| format!("{}/{}", i + 1, self.files.len())).unwrap_or_default();
                        ui.label(egui::RichText::new(n).small().weak());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.shell_buttons(ui);
                        if !show_tools {
                            return;
                        }
                        if self.tex.is_some() && ghost(ui, "⟳").on_hover_text(tr("rotate 90° ([ and ] also rotate)")).clicked() {
                            self.rotate(1);
                        }
                        // Export de privacidade em texto: o glifo "⤴" não
                        // dizia nada e o painel EXIF agora é a tecla "i".
                        // A guarda acompanha o ⟳/⊙ ao lado (`tex`): vídeo ou
                        // decode no ar só dariam "⚠ decodificar" ao clicar.
                        if self.tex.is_some()
                            && pill(ui, tr("Export clean"), false)
                                .on_hover_text(tr("re-encodes without EXIF — saves name.clean.png next to the original"))
                                .clicked()
                        {
                            self.export_clean();
                        }
                        if self.tex.is_some() && ghost(ui, "◎").on_hover_text(tr("center (C)")).clicked() {
                            self.center_pending = true;
                        }
                    });
                });
            });
        }

        if chrome {
            egui::containers::Panel::bottom("rodape").show(ui, |ui| {
                // Direita→esquerda: o pill entra PRIMEIRO (canto direito) e o
                // campo vem depois preenchendo o resto. Na ordem natural o
                // `desired_width(INFINITY)` do campo tomava a largura toda e
                // empurrava o "abrir" pra fora da janela.
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if pill(ui, tr("Open"), true).clicked() {
                            self.open_dir();
                        }
                        // `align`: o campo vive num layout da direita pra
                        // esquerda, mas caminho é conteúdo LTR — sem isso o
                        // texto digitado encostava à direita.
                        let resp = ui
                            .add(line(&mut self.dir).hint_text(r"C:\...\fotos").align(egui::Align2::LEFT_CENTER).desired_width(f32::INFINITY))
                            .accessible_name(tr("Folder path"));
                        // Enter abre a pasta: o TextEdit singleline perde o
                        // foco no Enter, então o pedido chega como lost_focus.
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.open_dir();
                        }
                    });
                });
                if !self.status.is_empty() {
                    ui.label(egui::RichText::new(&self.status).small().weak());
                }
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            if self.files.is_empty() {
                // Estado vazio (boot sem arquivo): a AÇÃO principal é escolher
                // a pasta no seletor NATIVO, com o hint fraco embaixo. Clicar
                // na área revela a interface — sem isso uma janela nascida
                // limpa ficaria sem toolbar e sem rodapé.
                let area = ui.allocate_response(ui.available_size(), egui::Sense::click());
                let mut pick = false;
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area.rect).layout(egui::Layout::top_down(egui::Align::Center)));
                // Bloco desce ~1/3 da área livre (proporcional: escala com a
                // janela, sem altura mágica).
                child.add_space(area.rect.height() * 0.36);
                if NATIVE_PICKER && pill(&mut child, tr("Open folder"), true).clicked() {
                    pick = true;
                }
                child.add_space(10.0);
                child.label(egui::RichText::new(tr("open a folder to browse")).weak());
                // Seletor NATIVO (async — src/pickers.rs): a pasta escolhida
                // é aplicada no drain do frame seguinte; cancelamento =
                // silêncio, sem status.
                if pick {
                    self.pickers.ask_folder(ctx, Some(&self.dir));
                } else if area.clicked() {
                    self.chrome = true;
                }
                return;
            }

            let screen = ui.available_size();
            // Painel EXIF é uma Window ancorada (clip/scroll grátis); aqui
            // só reservamos o espaço pra ela não cobrir a imagem.
            let exif_w = if self.show_exif { 240.0 } else { 0.0 };
            let avail = egui::vec2(screen.x - exif_w, screen.y);

            if let Some((_, tex)) = &self.tex {
                // Dimensões exibidas: rotação de 90°/270° troca os eixos
                // (fit/zoom/pan trabalham no espaço girado).
                let size = displayed_size(tex, self.rot);

                // Cover do fullscreen: o frame do F ainda vê a área da
                // janela velha — aplica o zoom "preencher" nos frames em
                // que a viewport muda e para quando ela assenta.
                if self.fs_cover {
                    let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    if fs && vp_changed {
                        // base_scale é 1.0 com fit=false: o zoom É a
                        // escala final — cover = maior razão dos eixos.
                        self.zoom = (avail.x / size.x).max(avail.y / size.y);
                        self.pan = egui::Vec2::ZERO;
                        ctx.request_repaint(); // um frame a mais pra fechar o pedido
                    } else if fs {
                        self.fs_cover = false; // assentou — para de aplicar
                    }
                }

                let (base_scale, base_off) = if self.fit {
                    let s = (avail.x / size.x).min(avail.y / size.y).min(1.0);
                    let scaled = size * s;
                    (s, egui::vec2((avail.x - scaled.x) / 2.0, (avail.y - scaled.y) / 2.0))
                } else {
                    (1.0, egui::Vec2::ZERO)
                };

                let response = ui.allocate_response(avail, egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
                let rect = response.rect;

                // C centraliza SEM trocar o zoom VISUAL: sai do fit
                // materializando a escala corrente como zoom (o draw de
                // fora do fit é `1.0 * zoom` — sem isso o zoom caía pra 1.0
                // e a imagem pulava pro tamanho nativo, bug 0.2.0).
                if self.center_pending {
                    self.center_pending = false;
                    if self.fit {
                        self.zoom *= base_scale;
                        self.fit = false;
                    }
                    let scale = self.zoom;
                    self.pan = egui::vec2((avail.x - size.x * scale) / 2.0, (avail.y - size.y * scale) / 2.0);
                }

                // Zoom pela roda, ancorado no cursor (o "natural"): o
                // ponto da imagem que está sob o mouse fica lá. Sair do fit
                // MATERIALIZA escala e centralização (zoom = base*zoom,
                // pan = base_off) — sem isso o primeiro scroll pulava pro
                // zoom 100% (bug 0.2.0).
                let scroll = response.hovered() && ui.input(|i| i.smooth_scroll_delta.y.abs() > 0.0);
                if scroll {
                    if self.fit {
                        self.pan = base_off;
                        self.zoom *= base_scale;
                        self.fit = false;
                    }
                    let factor = if ui.input(|i| i.smooth_scroll_delta.y > 0.0) { 1.1 } else { 1.0 / 1.1 };
                    let new_zoom = (self.zoom * factor).clamp(0.05, 40.0);
                    if let Some(m) = response.hover_pos() {
                        let m = m - rect.min; // cursor na área do viewer
                        // p_img = (m - pan)/zoom fica fixo em m (base é 1.0 fora do fit):
                        self.pan = m - (m - self.pan) / self.zoom * new_zoom;
                    }
                    self.zoom = new_zoom;
                }

                // Zoom pedido pela paleta: o mesmo caminho da roda, ancorado no centro do viewer.
                if let Some(factor) = self.zoom_request.take() {
                    if self.fit {
                        self.pan = base_off;
                        self.zoom *= base_scale;
                        self.fit = false;
                    }
                    let new_zoom = (self.zoom * factor).clamp(0.05, 40.0);
                    let m = rect.size() / 2.0;
                    self.pan = m - (m - self.pan) / self.zoom * new_zoom;
                    self.zoom = new_zoom;
                }

                // Pan com arrastar. Primeiro arraste também materializa
                // (mesma razão do scroll — o draw fora do fit é zoom*1.0).
                if response.dragged() {
                    if self.fit {
                        self.pan = base_off;
                        self.zoom *= base_scale;
                        self.fit = false;
                    }
                    self.pan += response.drag_delta();
                }
                // Clique simples (sem drag) alterna a interface.
                if response.clicked() {
                    self.chrome = !self.chrome;
                }
                if response.double_clicked() {
                    // (refit inline: `tex` empresta self aqui em cima)
                    self.fit = true;
                    self.zoom = 1.0;
                    self.pan = egui::Vec2::ZERO;
                    self.center_pending = false;
                }

                // Pan limitado: a imagem nunca some do canvas (mesma regra
                // do editor do Utilities, com guard pra canvas anão — clamp
                // com min>max pânica). Imagem menor que o canvas: centrada.
                if !self.fit {
                    clamp_pan(rect, size * base_scale * self.zoom, &mut self.pan);
                }

                // Base pós-interações: se uma transição fit→manual aconteceu
                // ACIMA, o draw deste frame tem que usar a base nova (1.0)
                // senão escala dupla por um frame (flash).
                let (base_scale, base_off) = if self.fit {
                    let scaled = size * base_scale;
                    (base_scale, egui::vec2((avail.x - scaled.x) / 2.0, (avail.y - scaled.y) / 2.0))
                } else {
                    (1.0, egui::Vec2::ZERO)
                };

                let scale = base_scale * self.zoom;
                let dest = egui::Rect::from_min_size(rect.min + base_off + self.pan, size * scale);
                let painter = ui.painter_at(rect);
                paint_rotated(&painter, tex.id(), dest, self.rot);
            } else if self.current().is_some_and(|p| img::is_video(p)) {
                // Vídeo (sem imagem à frente): em vez de spinner eterno, a
                // informação útil — o que aconteceu e qual arquivo. Clique
                // revela a interface (mesma saída do estado vazio: sem isso,
                // "abrir com" num vídeo de pasta só-de-vídeos deixaria a
                // janela sem NENHUMA forma de trazer o chrome de volta).
                let resp = ui.allocate_response(ui.available_size(), egui::Sense::click());
                let hint = tr("video — opened in the system player");
                let name = self.current().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                video_placeholder(ui, resp.rect, hint, &name);
                if resp.clicked() {
                    self.chrome = true;
                }
            } else {
                // Spinner SÓ para imagem decodificando.
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            }
        });

        // Painel EXIF do viewer.
        if self.show_exif {
            egui::Window::new("EXIF")
                .id(egui::Id::unique("exif"))
                .frame(modal_frame(ctx))
                .default_open(true)
                .collapsible(true)
                .resizable(false)
                .anchor(egui::Align2::RIGHT_TOP, [-8.0, 56.0])
                .show(ctx, |ui| {
                    begin_dialog(ui);
                    // Largura fixa (a moldura come 40 pt e a margem da âncora 16): na janela estreita o painel não
                    // passa da borda, e valor comprido (lente, software) quebra a linha em vez de alargá-lo.
                    ui.set_width((ctx.viewport_rect().width() - 56.0).clamp(120.0, 260.0));
                    match &self.exif {
                        Some(entries) if entries.is_empty() => {
                            ui.label(egui::RichText::new(tr("no EXIF")).weak());
                        }
                        Some(entries) => {
                            egui::Grid::new("exif").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                                for (k, v) in entries {
                                    ui.label(egui::RichText::new(tr(k)).small().weak());
                                    ui.add(egui::Label::new(v).wrap());
                                    ui.end_row();
                                }
                            });
                        }
                        None => {
                            // Sem imagem não há EXIF chegando; vídeo também
                            // nunca dispara o Exif (`goto` pula) — nos dois
                            // casos o spinner giraria pra sempre.
                            let cur = self.current();
                            if cur.is_none() {
                                ui.label(egui::RichText::new(tr("no image")).weak());
                            } else if cur.is_some_and(|p| img::is_video(p)) {
                                ui.label(egui::RichText::new(tr("no EXIF")).weak());
                            } else {
                                ui.spinner();
                            }
                        }
                    }
                });
        }

        self.settings_modal(ctx);
        self.palette_ui(ctx);

        // The update card, over everything.
        self.update_step(ctx, Updater::show_if);

        // Repaint de novo no FIM: este `ui()` roda antes do próximo dreno, e
        // um job que chegou durante o desenho só seria visto no frame
        // seguinte. Sem este segundo agendamento o app idle ficava parado até
        // o mouse se mexer.
        if self.rx.is_some() || self.decode_rx.is_some() || !self.exports.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }
}

impl eframe::App for ImageApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    fn on_session_end(&mut self, ending: &eframe::SessionEnding) {
        self.before_the_session_ends(ending.phase);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The copy of the app that tries the OpenGL driver runs `main` down to that line, so nothing may come before it.
    #[test]
    fn main_answers_the_opengl_probe_first() {
        assert_eq!(craft_platform::graphics::main_answers_first(include_str!("main.rs")), Ok(()));
    }

    /// Every line of the message of a window that never opens is in both catalogs.
    #[test]
    fn the_message_of_a_window_that_never_opens_is_translated() {
        for code in i18n::LANGUAGES {
            i18n::set_language(code);
            let _ = FailureText::default().translated(|source| {
                assert!(code == "en" || i18n::tr_text(source) != source, "{code}: no translation of {source:?}");
                String::new()
            });
        }
        i18n::set_language("en");
    }

    /// The language of the settings holds before there is a window, for that message and for the first frame, and
    /// the automatic one is the system's. The record goes to the settings folder, and nowhere without one.
    #[test]
    fn the_window_opens_in_the_language_of_the_settings() {
        let folder = scratch::folder("opening");
        let probe = craft_platform::graphics::answer_opengl_probe;
        let system = i18n::resolve(i18n::AUTO);
        for (code, title) in [("pt-br", "O {app} não abriu"), ("es", "{app} no se abrió"), ("en", "{app} could not start")] {
            let launch = format!("{:?}", opening(probe(), &Prefs::new(code, craft_icons::ThemeMode::System), &folder, true));
            for part in [title, "graphics.log", "OpenGlProbe", "automated: true"] {
                assert!(launch.contains(part), "{code}: no {part:?} in {launch}");
            }
            if i18n::resolve(code) == system {
                let auto = format!("{:?}", opening(probe(), &Prefs::default(), &folder, false));
                assert!(auto.contains(title) && auto.contains("automated: false"), "{auto}");
            }
        }
        let relative = format!("{:?}", opening(probe(), &Prefs::default(), Path::new("local-image"), false));
        assert!(!relative.contains("graphics.log"), "{relative}");
        i18n::set_language("en");
    }

    /// When no window opens, `Launch` drops what would have made the app, and the control channel closes with it: the
    /// token file goes.
    #[test]
    fn a_window_that_never_opens_takes_the_token_file_along() {
        let tmp = craft_mcp::control_auth::testing::TestTokenDir::new("no-window").expect("temp folder");
        let limits = craft_mcp::control_auth::AuthLimits::default();
        let control = automation::control::Control::start_with(0, limits, |listener| tmp.establish(listener, None)).expect("a free port");
        let file = control.token_file().expect("a generated token").to_path_buf();
        let creator = creator(Store::open(scratch::folder("no-window").join("config.json")), None, Some(control), None);
        assert!(file.is_file());
        drop(creator);
        assert!(!file.exists());
    }

    fn rect(w: f32, h: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))
    }

    fn clamp(r: egui::Rect, size: egui::Vec2, pan: egui::Vec2) -> egui::Vec2 {
        let mut p = pan;
        clamp_pan(r, size, &mut p);
        p
    }

    #[test]
    fn imagem_maior_pode_ir_pro_canto_mas_deixa_48px_visiveis() {
        // Canvas 800×600, imagem 2000×1000: limites x ∈ [48−2000, 800−48].
        let p = clamp(rect(800.0, 600.0), egui::vec2(2000.0, 1000.0), egui::vec2(-5000.0, 5000.0));
        assert_eq!(p, egui::vec2(48.0 - 2000.0, 600.0 - 48.0));
    }

    #[test]
    fn pan_dentro_dos_limites_nao_muda() {
        let p = clamp(rect(800.0, 600.0), egui::vec2(2000.0, 1000.0), egui::vec2(-300.0, 50.0));
        assert_eq!(p, egui::vec2(-300.0, 50.0));
    }

    #[test]
    fn imagem_menor_que_canvas_fica_centrada_por_eixo() {
        // Eixo x menor (400<800): centrado. Eixo y maior (900>600): clamp
        // normal — pan 456 está dentro de [48−900, 600−48] e sobrevive.
        let p = clamp(rect(800.0, 600.0), egui::vec2(400.0, 900.0), egui::vec2(-123.0, 456.0));
        assert_eq!(p, egui::vec2((800.0 - 400.0) / 2.0, 456.0));
    }

    #[test]
    fn canvas_anao_nao_panica_e_centraliza() {
        // Eixo com menos de 2×MIN_VISIBLE (96px): min>max — antes do guard,
        // f32::clamp entraria em pânico aqui. No eixo y, pan extremo é
        // apertado no limite (−952 = 48 − 1000: 48px visíveis na base).
        let p = clamp(rect(70.0, 600.0), egui::vec2(5.0, 1000.0), egui::vec2(0.0, -9999.0));
        assert_eq!(p, egui::vec2((70.0 - 5.0) / 2.0, 48.0 - 1000.0));
    }

    #[test]
    fn pan_centrado_de_imagem_maior_esta_dentro_dos_limites() {
        // O C centraliza mantendo o zoom: valor tem que sobreviver ao clamp.
        let r = rect(800.0, 600.0);
        let size = egui::vec2(2000.0, 1000.0);
        let centrado = egui::vec2((800.0 - 2000.0) / 2.0, (600.0 - 1000.0) / 2.0);
        assert_eq!(clamp(r, size, centrado), centrado);
    }
}
