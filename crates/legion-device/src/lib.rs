//! Machine identification and device-specific hardware routing.

#[cfg(windows)]
mod cache;
#[cfg(windows)]
mod features;
#[cfg(windows)]
mod hardware;
#[cfg(windows)]
mod quirks;

#[cfg(windows)]
pub use hardware::WindowsHardware;
#[cfg(windows)]
pub use quirks::Quirks;

#[cfg(windows)]
mod controllers;
#[cfg(windows)]
mod detection;
