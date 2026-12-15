#![cfg(windows)]

mod bindings;
mod editor;
#[cfg(all(test, debug_assertions))]
mod tests;
mod window;

slint::include_modules!();

pub use window::run;
