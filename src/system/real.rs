//! The system itself. Not compiled in the tests (see `system.rs`).

use std::path::PathBuf;

use craft_update::updater::Updater;

/// The app's settings folder: `%APPDATA%\local-image` on Windows, `$XDG_CONFIG_HOME/local-image` or
/// `~/.config/local-image` elsewhere.
pub fn settings_folder() -> PathBuf {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    folder("APPDATA")
        .or_else(|| folder("XDG_CONFIG_HOME"))
        .unwrap_or_else(|| folder("HOME").unwrap_or_else(|| ".".into()).join(".config"))
        .join(crate::APP_ID)
}

/// The updater of the app: GitHub, and the person's folder of downloads with its `window.lock`.
pub fn updater() -> Updater {
    Updater::new(&craft_update::suite::LOCALIMAGE, crate::CURRENT_VERSION)
}

/// Shows the native folder dialog, starting at `start`, and waits for its answer (in the thread of `pickers.rs`);
/// `None` when it was cancelled.
pub fn pick_folder(start: Option<String>) -> Option<PathBuf> {
    let mut dialog = rfd::AsyncFileDialog::new();
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    pollster::block_on(dialog.pick_folder()).map(|folder| folder.path().to_path_buf())
}

/// Opens `target`, an address or a path, in the system's program for it: the browser (a release's page) or the
/// player (a video).
#[cfg(windows)]
pub fn open(target: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR};
    let verb = HSTRING::from("open");
    let file = HSTRING::from(target);
    // ShellExecuteW passes this process's environment on: `main` took the control token out of it. Above 32 means
    // that it started.
    let res = unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(file.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    if res.0 as usize <= 32 {
        return Err(format!("ShellExecute ao abrir {target}: código {}", res.0 as usize));
    }
    Ok(())
}

/// Opens `target`, an address or a path, in the system's program for it: the browser (a release's page) or the
/// player (a video).
#[cfg(not(windows))]
pub fn open(target: &str) -> Result<(), String> {
    // The control token never goes to the opener (`main` already took it out of the environment).
    std::process::Command::new("xdg-open")
        .arg(target)
        .env_remove("LOCALIMAGE_CONTROL_TOKEN")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("xdg-open {target}: {e}"))
}
