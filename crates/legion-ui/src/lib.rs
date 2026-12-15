#![cfg(windows)]

mod bindings;
mod window;

slint::include_modules!();

pub use window::run;
