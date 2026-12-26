//! What closing the app would cut: an update waits for it, and the end of the Windows session saves what it can.

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use craft_mcp::control_auth::testing::TestTokenDir;
use craft_update::updater::Action;
use eframe::SessionEndPhase;

use super::*;
use crate::{Done, EXPORT_GRACE, EXPORT_LIMIT, Export};

/// A release with nothing for any system: even an app that forgets to refuse gets to no network and no file.
pub fn a_release() -> craft_update::Release {
    craft_update::Release {
        tag: "v99.0.0".into(),
        version: craft_update::parse_version("99.0.0"),
        name: "Local Image v99.0.0".into(),
        html_url: "https://github.com/Styx-Studios/Local-Image/releases/tag/v99.0.0".into(),
        assets: vec![craft_update::Asset { name: "nothing.txt".into(), size: 0, url: String::new(), sha256: None }],
        ..craft_update::Release::default()
    }
}

fn english(name: &str) -> ImageApp {
    app(name, Prefs::new("en", ThemeMode::Dark))
}

/// One turn of the update card, with `answer` in the place of the real card's. Returns what the card was told about
/// closing the app, and whether the window was asked to close.
fn update_step(app: &mut ImageApp, answer: Action) -> (bool, bool) {
    let mut answer = Some(answer);
    let mut told = None;
    let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
        if let Some(answer) = answer.take() {
            app.update_step(ui.ctx(), |_, _, can_close| {
                told = Some(can_close);
                answer
            });
        }
    });
    // Nothing paints here.
    output.textures_delta.clear();
    let asked = output.viewport_output.values().any(|view| view.commands.contains(&egui::ViewportCommand::Close));
    (told.expect("the card was asked"), asked)
}

/// An app with one image of 4×3 open, in a folder of the test's; and where its clean export goes.
fn with_a_file(name: &str) -> (ImageApp, PathBuf) {
    let folder = scratch(name);
    let photo = folder.join("photo.png");
    image::RgbImage::from_pixel(4, 3, image::Rgb([1, 2, 3])).save(&photo).expect("a test image");
    let mut app = english(name);
    app.files = vec![photo];
    app.idx = Some(0);
    (app, folder.join("photo.clean.png"))
}

#[test]
fn only_a_close_closes_the_app_and_a_page_opens_in_the_browser() {
    let mut app = english("update-card");
    assert_eq!(update_step(&mut app, Action::None), (true, false));
    let page = a_release().html_url;
    assert_eq!(update_step(&mut app, Action::OpenUrl(page.clone())), (true, false));
    assert_eq!(crate::system::opened(), [page]);
    assert_eq!(update_step(&mut app, Action::Close), (true, true));
}

/// An export holds the update from the click to its end, also when the person goes on to the next file.
#[test]
fn an_update_waits_for_an_export() {
    let (mut app, exported) = with_a_file("update-export");
    app.export_clean();
    app.goto(0);
    assert_eq!(update_step(&mut app, Action::None), (false, false));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.exports.is_empty() {
        assert!(Instant::now() < deadline, "the export did not end");
        std::thread::sleep(Duration::from_millis(5));
        app.drain_exports();
    }
    assert!(exported.is_file() && app.status.contains("photo.clean.png"), "{}", app.status);
    assert_eq!(update_step(&mut app, Action::None), (true, false));
}

/// One that never ends holds it only for a while.
#[test]
fn an_export_that_never_ends_does_not_hold_the_update_for_ever() {
    let mut app = english("update-export-stuck");
    let (_writing, done) = channel::<Done>();
    let Some(since) = Instant::now().checked_sub(EXPORT_LIMIT) else { return };
    app.exports.push(Export { done, since });
    app.drain_exports();
    assert_eq!(app.exports.len(), 1);
    assert_eq!(update_step(&mut app, Action::None), (true, false));
}

#[test]
fn an_update_waits_for_the_folder_dialog() {
    let mut app = english("update-dialog");
    app.pickers.pretend_open(true);
    assert_eq!(update_step(&mut app, Action::None), (false, false));
    app.pickers.pretend_open(false);
    assert_eq!(update_step(&mut app, Action::None), (true, false));
}

/// A request that arrived is answered before the app closes.
#[test]
fn an_update_waits_for_the_reply_to_an_agent() {
    let tmp = TestTokenDir::new("update-agent").expect("temp folder");
    let limits = craft_mcp::control_auth::AuthLimits::default();
    let control = crate::automation::control::Control::start_with(0, limits, |listener| tmp.establish(listener, None)).expect("a free port");
    let to = format!("127.0.0.1:{}", control.port());
    let source = TestTokenDir::lookup(&crate::automation::control::channel_name().expect("a name"), tmp.tokens());
    let mut app = english("update-agent");
    app.control = Some(control);
    assert_eq!(update_step(&mut app, Action::None), (true, false), "an open channel alone holds nothing");
    let agent = std::thread::spawn(move || {
        let mut remote = craft_mcp::remote::Remote::connect_authenticated(&to, source).expect("the channel");
        remote.call("app.info", serde_json::json!({})).expect("a reply")
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while update_step(&mut app, Action::None).0 {
        assert!(Instant::now() < deadline, "the request never arrived");
        std::thread::sleep(Duration::from_millis(2));
    }
    // It counts from its arrival, a moment before the window can see it.
    while !agent.is_finished() {
        assert!(Instant::now() < deadline, "the request was never answered");
        app.pump_control(&egui::Context::default());
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(agent.join().expect("the agent")["backend"], "window");
    while !update_step(&mut app, Action::None).0 {
        assert!(Instant::now() < deadline, "the reply was written, and still holds the update");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What is quick to do again, or could wait for ever, holds nothing.
#[test]
fn an_update_does_not_wait_for_what_loses_nothing() {
    let (mut app, _) = with_a_file("update-free");
    app.dir = "C:/half a pa".into();
    app.settings_open = true;
    app.show_exif = true;
    app.rot = 1;
    app.prefs.language = "es".into();
    assert!(app.store.is_pending(&app.prefs));
    assert_eq!(update_step(&mut app, Action::None), (true, false));
}

/// The real card, as each frame shows it: with work in progress, UPDATE AND RESTART is refused and nothing is installed.
///
/// A program run by cargo is offered only the download, unless a variable says otherwise, and a debug build alone
/// reads it: the test runs itself again with that variable.
#[cfg(debug_assertions)]
#[test]
fn the_update_card_of_the_frame_refuses_while_the_dialog_is_open() {
    const NAME: &str = "ui_tests::closing::the_update_card_of_the_frame_refuses_while_the_dialog_is_open";
    if std::env::var_os(craft_update::self_update::DEV_VAR).is_none() {
        let mut again = std::process::Command::new(std::env::current_exe().expect("this program"));
        again.args(["--exact", NAME, "--nocapture"]).env(craft_update::self_update::DEV_VAR, "1").env_remove("CRAFT_UPDATE_TEST_DIR");
        let again = again.output().expect("the program starts");
        let said = String::from_utf8_lossy(&again.stdout);
        assert!(again.status.success() && said.contains("1 passed"), "{said}\n{}", String::from_utf8_lossy(&again.stderr));
        return;
    }
    let mut harness = harness(english("update-refused"));
    harness.run_steps(2);
    harness.state_mut().pickers.pretend_open(true);
    harness.state_mut().updater.offer(a_release());
    harness.run_steps(3);
    harness.get_by_label("UPDATE AND RESTART").click();
    harness.run_steps(3);
    harness.get_by_label_contains("Save or close your open work first");
    assert!(!harness.state().quit);
}

/// Settings that can't be written say so once, in the footer; when a save works again, a new failure is news.
#[test]
fn settings_that_could_not_be_saved_say_so_once() {
    let mut app = english("prefs-refused");
    app.chrome = false;
    let (ctx, file) = (egui::Context::default(), app.store.file().to_path_buf());
    // A folder where the file goes.
    std::fs::create_dir_all(&file).expect("temp dir");
    app.set_mode(&ctx, ThemeMode::Light);
    assert!(app.status.starts_with("⚠ the settings could not be saved") && app.chrome, "{:?}", app.status);
    assert_eq!(app.prefs.mode(), ThemeMode::Light, "the choice holds in this window");
    app.status.clear();
    app.set_mode(&ctx, ThemeMode::System);
    assert_eq!(app.status, "", "said twice");
    std::fs::remove_dir(&file).expect("the folder goes");
    app.set_mode(&ctx, ThemeMode::Light);
    assert_eq!((app.status.as_str(), Prefs::load_from(&file).mode()), ("", ThemeMode::Light));
    std::fs::remove_file(&file).expect("the file goes");
    std::fs::create_dir_all(&file).expect("temp dir");
    app.set_mode(&ctx, ThemeMode::Dark);
    assert!(app.status.starts_with('⚠'), "{:?}", app.status);
}

/// The end of the session tries again the save that had failed, and writes nothing when there is nothing to save.
#[test]
fn the_end_of_the_session_saves_a_choice_that_could_not_be_saved() {
    let mut app = english("session-prefs");
    let file = app.store.file().to_path_buf();
    app.before_the_session_ends(SessionEndPhase::Query);
    app.before_the_session_ends(SessionEndPhase::Ending);
    assert!(!file.exists(), "nothing was waiting");
    std::fs::create_dir_all(&file).expect("temp dir");
    app.set_mode(&egui::Context::default(), ThemeMode::Light);
    std::fs::remove_dir(&file).expect("the folder goes");
    app.before_the_session_ends(SessionEndPhase::Cancelled);
    assert!(!file.exists(), "the session goes on");
    app.before_the_session_ends(SessionEndPhase::Query);
    assert_eq!(Prefs::load_from(&file).mode(), ThemeMode::Light);
}

/// What the window tells the app goes on to it.
#[test]
fn the_window_tells_the_app_that_the_session_ends() {
    let mut app = english("session-window");
    app.prefs.language = "es".into();
    let file = app.store.file().to_path_buf();
    eframe::App::on_session_end(&mut app, &eframe::SessionEnding::new(SessionEndPhase::Cancelled));
    assert!(!file.exists());
    eframe::App::on_session_end(&mut app, &eframe::SessionEnding::new(SessionEndPhase::Ending));
    assert_eq!(Prefs::load_from(&file).language, "es");
}

/// An export under way gets a moment to end, and no more than that.
#[test]
fn the_end_of_the_session_waits_a_moment_for_an_export() {
    let (mut app, exported) = with_a_file("session-export");
    app.export_clean();
    app.before_the_session_ends(SessionEndPhase::Ending);
    assert!(exported.is_file() && app.exports.is_empty(), "{}", app.status);

    let (_writing, done) = channel::<Done>();
    app.exports.push(Export { done, since: Instant::now() });
    let started = Instant::now();
    app.before_the_session_ends(SessionEndPhase::Query);
    assert!(started.elapsed() < Duration::from_secs(1), "the session can still go on");
    app.before_the_session_ends(SessionEndPhase::Ending);
    assert!(started.elapsed() >= EXPORT_GRACE && started.elapsed() < EXPORT_GRACE * 2, "{:?}", started.elapsed());
    assert_eq!(app.exports.len(), 1);
}
