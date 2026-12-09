//! Native, on-demand terminal service for the Windows Developer Preview.

#[cfg(windows)]
mod emulator;
#[cfg(windows)]
mod service;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use service::DesktopTerminal;
