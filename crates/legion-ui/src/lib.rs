//! Software-rendered Slint desktop control UI, view bindings, and offline UI regression tests.

#![cfg(windows)]

mod bindings;
mod editor;
mod game_scheduler_editor;
mod overlay_editor;
mod presets;
mod release_controls;
#[cfg(all(test, debug_assertions))]
mod tests;
mod window;

slint::include_modules!();

pub use window::{run, run_update_preview, run_with_settings};
