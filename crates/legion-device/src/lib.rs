//! Machine identification and device-specific hardware routing.

#[cfg(windows)]
mod features;
#[cfg(windows)]
mod hardware;

#[cfg(windows)]
pub use hardware::WindowsHardware;
