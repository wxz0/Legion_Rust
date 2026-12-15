#![cfg(windows)]

mod window;

slint::include_modules!();

pub use window::run;
