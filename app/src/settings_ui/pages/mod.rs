//! The settings pages, one module per tab. Each tab is an `impl SettingsWindow` method; this module
//! groups them and re-exports the hotkeys page.

use super::*;

mod advanced;
mod appearance;
mod audio;
mod hotkeys;
mod link;
mod record;
mod stream;
mod video;

pub(in crate::settings_ui) use hotkeys::*;
