//! The keyboard and the wheel are the modal's while one is open: the update card, the Settings or any other.

use egui::{Key, Modifiers};

use super::closing::a_release;
use super::*;

const SHORTCUTS: [Key; 8] =
    [Key::F, Key::R, Key::OpenBracket, Key::CloseBracket, Key::C, Key::I, Key::ArrowLeft, Key::ArrowRight];

/// What a shortcut of the viewer changes: the state, and what the window is asked for.
#[derive(Debug, PartialEq)]
struct Seen {
    idx: Option<usize>,
    rot: u32,
    fit: bool,
    zoom: f32,
    fs_cover: bool,
    show_exif: bool,
    palette: bool,
    window: Vec<egui::ViewportCommand>,
}

fn seen(harness: &Harness<'_, ImageApp>) -> Seen {
    let app = harness.state();
    let asked = harness.output().viewport_output.values().flat_map(|view| view.commands.clone());
    Seen {
        idx: app.idx,
        rot: app.rot,
        fit: app.fit,
        zoom: app.zoom,
        fs_cover: app.fs_cover,
        show_exif: app.show_exif,
        palette: app.palette.is_open(),
        window: asked.filter(|c| matches!(c, egui::ViewportCommand::InnerSize(_) | egui::ViewportCommand::Fullscreen(_))).collect(),
    }
}

fn viewer(name: &str) -> Harness<'static, ImageApp> {
    let mut harness = harness_sized(app_with_image(name, Prefs::new("en", ThemeMode::Dark)), 700.0, true);
    harness.run_steps(2);
    harness
}

/// The same, with a modal over it that is not the app's: nothing but the app's own care keeps the keys from it.
fn under_another_modal(name: &str) -> Harness<'static, ImageApp> {
    let mut harness = Harness::builder().with_size(egui::vec2(700.0, HEIGHT)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut ImageApp| {
            egui_extras::install_image_loaders(ui.ctx());
            crate::i18n::set_language("en");
            if app.tex.is_none() {
                app.tex = Some((PathBuf::from("b.png"), test_texture(ui.ctx())));
            }
            app.frame(ui);
            egui::Modal::new(egui::Id::unique("another modal")).show(ui.ctx(), |ui| ui.label("another"));
        },
        app_with_image(name, Prefs::new("en", ThemeMode::Dark)),
    );
    harness.run_steps(2);
    harness
}

fn with_the_card(name: &str) -> Harness<'static, ImageApp> {
    let mut harness = viewer(name);
    offer(&mut harness);
    harness
}

fn offer(harness: &mut Harness<'_, ImageApp>) {
    harness.state_mut().updater.offer_without_a_pause(a_release());
    harness.run_steps(3);
    assert!(harness.state().updater.prompt_open());
}

fn turn_the_wheel(harness: &mut Harness<'_, ImageApp>) {
    // Over the image, clear of a card in the middle of the window.
    harness.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(30.0, 320.0)));
    harness.run_steps(1);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 60.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    };
    harness.input_mut().events.push(wheel);
    harness.run_steps(2);
}

/// Without a modal each of them does something: the tests below prove nothing otherwise.
#[test]
fn the_shortcuts_act_on_the_viewer() {
    for key in SHORTCUTS {
        let mut harness = viewer("keys-free");
        let before = seen(&harness);
        press(&mut harness, key, Modifiers::NONE);
        assert_ne!(seen(&harness), before, "{key:?} did nothing");
    }
    let mut harness = viewer("keys-free-palette");
    press(&mut harness, Key::K, Modifiers::COMMAND);
    assert!(harness.state().palette.is_open());
    let mut harness = viewer("wheel-free");
    let before = seen(&harness);
    turn_the_wheel(&mut harness);
    assert_ne!(seen(&harness), before, "the wheel did nothing");
}

#[test]
fn no_shortcut_acts_under_a_modal() {
    for (what, make) in [("the update card", with_the_card as fn(&str) -> _), ("another modal", under_another_modal)] {
        let mut harness = make("keys-modal");
        let before = seen(&harness);
        for key in SHORTCUTS {
            press(&mut harness, key, Modifiers::NONE);
            assert_eq!(seen(&harness), before, "{key:?} acted under {what}");
        }
        press(&mut harness, Key::K, Modifiers::COMMAND);
        assert_eq!(seen(&harness), before, "Ctrl+K opened the palette over {what}");
        turn_the_wheel(&mut harness);
        assert_eq!(seen(&harness), before, "the wheel acted under {what}");
    }
}

/// `Esc` answers the card, and only it: the panel behind stays open for the next one.
#[test]
fn esc_closes_the_card_and_not_what_is_behind_it() {
    let mut harness = with_the_card("esc-card");
    harness.state_mut().show_exif = true;
    harness.run_steps(2);
    press(&mut harness, Key::Escape, Modifiers::NONE);
    assert!(!harness.state().updater.prompt_open(), "the card is still there");
    assert!(harness.state().show_exif, "Esc closed the panel behind the card too");
    press(&mut harness, Key::Escape, Modifiers::NONE);
    assert!(!harness.state().show_exif);

    let mut harness = under_another_modal("esc-modal");
    harness.state_mut().show_exif = true;
    harness.run_steps(2);
    press(&mut harness, Key::Escape, Modifiers::NONE);
    assert!(harness.state().show_exif, "Esc closed the panel behind another modal");
}

/// A card that comes up over the open palette has the keyboard: `Esc` closes the card and leaves the palette.
#[test]
fn the_card_takes_the_keys_from_the_palette() {
    let mut harness = viewer("card-over-palette");
    press(&mut harness, Key::K, Modifiers::COMMAND);
    offer(&mut harness);
    press(&mut harness, Key::K, Modifiers::COMMAND);
    assert!(harness.state().palette.is_open(), "Ctrl+K closed the palette behind the card");
    press(&mut harness, Key::Escape, Modifiers::NONE);
    assert!(!harness.state().updater.prompt_open() && harness.state().palette.is_open());
}

#[test]
fn ctrl_k_does_not_open_the_palette_over_the_settings() {
    let mut harness = viewer("settings-palette");
    harness.state_mut().settings_open = true;
    harness.run_steps(2);
    press(&mut harness, Key::K, Modifiers::COMMAND);
    assert!(harness.state().settings_open && !harness.state().palette.is_open());
}

/// The EXIF panel is a window beside the image, not a modal: the arrows go on through the folder with it open.
#[test]
fn the_exif_panel_leaves_the_shortcuts_to_the_viewer() {
    let mut harness = viewer("exif-keys");
    press(&mut harness, Key::I, Modifiers::NONE);
    assert!(harness.state().show_exif);
    press(&mut harness, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(harness.state().idx, Some(2));
    press(&mut harness, Key::I, Modifiers::NONE);
    assert!(!harness.state().show_exif);
}
