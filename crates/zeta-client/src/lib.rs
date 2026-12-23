//! Narrow clients over the stable v1 protocol. Desktop applications select
//! only the APIs they use. The shared editor rules never depend on this crate.
#[cfg(any(feature = "input", feature = "tray"))]
mod channel;
#[cfg(feature = "control")]
pub mod control;
#[cfg(feature = "input")]
pub mod input;
#[cfg(feature = "tray")]
pub mod tray;
pub use zeta_types::config::load_socket_path;
