//! Shared wire types. Enable `config` in applications that load local settings.
mod control;
pub mod input;
mod shortcut;
pub use shortcut::KeyCombo;
pub mod theme;
pub mod types;
pub mod voice;

pub use control::*;
pub use theme::{Rgba, TabPickerLayout, ThemeConfig};
pub use types::*;

#[cfg(feature = "config")]
mod asset_paths;
#[cfg(feature = "config")]
pub mod config;
#[cfg(feature = "config")]
pub mod models;
#[cfg(feature = "config")]
pub use config::{ZetaConfig, find_companion_binary};
