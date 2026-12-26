//! What the tests get in the place of the system (see `system.rs`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use craft_update::Paths;
use craft_update::updater::Updater;

use crate::scratch;

thread_local! {
    static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn settings_folder() -> PathBuf {
    scratch::folder("settings")
}

/// An updater with folders of its own, and no network: a check fails.
pub fn updater() -> Updater {
    Updater::new(&craft_update::suite::LOCALIMAGE, crate::CURRENT_VERSION)
        .with_paths(Paths::under(&scratch::folder("updater")))
        .with_source(Arc::new(|| Err("a test has no network".into())))
}

/// A dialog that is cancelled at once.
pub fn pick_folder(_start: Option<String>) -> Option<PathBuf> {
    None
}

pub fn open(target: &str) -> Result<(), String> {
    OPENED.with_borrow_mut(|opened| opened.push(target.to_owned()));
    Ok(())
}

/// What this test asked the system to open.
pub fn opened() -> Vec<String> {
    OPENED.with_borrow(Clone::clone)
}
