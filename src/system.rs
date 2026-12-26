//! What the app reaches of the computer of whoever uses it: the settings folder, the updater (its network, its
//! folders and its window lock), the program that opens a page or a video, and the native folder dialog.
//!
//! The tests get `double.rs` in the place of `real.rs`: the same functions, over temporary folders and memory. The
//! real ones are not even compiled there, so no test can write the person's settings, take the real `window.lock` or
//! open a program (`system_tests.rs` refuses a way to the system anywhere else).

use std::ffi::OsString;
use std::path::PathBuf;

#[cfg(test)]
mod double;
#[cfg(not(test))]
mod real;

#[cfg(test)]
pub use double::{open, opened, pick_folder, settings_folder, updater};
#[cfg(not(test))]
pub use real::{open, pick_folder, settings_folder, updater};

/// The settings folder, from the values of `APPDATA`, `XDG_CONFIG_HOME` and `HOME`: `%APPDATA%\local-image` on
/// Windows, `$XDG_CONFIG_HOME/local-image` or `~/.config/local-image` elsewhere.
fn settings_under(appdata: Option<OsString>, xdg_config: Option<OsString>, home: Option<OsString>) -> PathBuf {
    appdata
        .or(xdg_config)
        .map(PathBuf::from)
        .unwrap_or_else(|| home.map_or_else(|| PathBuf::from("."), PathBuf::from).join(".config"))
        .join(crate::APP_ID)
}

#[cfg(test)]
#[path = "system_tests.rs"]
mod tests;
