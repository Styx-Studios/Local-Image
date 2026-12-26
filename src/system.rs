//! What the app reaches of the computer of whoever uses it: the settings folder, the updater (its network, its
//! folders and its window lock), the program that opens a page or a video, and the native folder dialog.
//!
//! The tests get `double.rs` in the place of `real.rs`: the same functions, over temporary folders and memory. The
//! real ones are not even compiled there, so no test can write the person's settings, take the real `window.lock` or
//! open a program (`system_tests.rs` refuses a way to the system anywhere else).

#[cfg(test)]
mod double;
#[cfg(not(test))]
mod real;

#[cfg(test)]
pub use double::{open, opened, pick_folder, settings_folder, updater};
#[cfg(not(test))]
pub use real::{open, pick_folder, settings_folder, updater};

#[cfg(test)]
#[path = "system_tests.rs"]
mod tests;
