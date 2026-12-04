// Cargo's unused dependency lint can miss a dependency used only by an example.
#[cfg(feature = "gpui-kit")]
use gpui_kit as _;

pub mod application;
pub mod config;
pub mod domain;
pub mod i18n;
pub mod infrastructure;
pub mod ui;
