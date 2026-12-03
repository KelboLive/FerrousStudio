//! Where the config folder is, resolved without touching the disk.
//!
//! `ferrous_core::paths::config_dir()` creates the folder and may run a one-time migration from
//! the older app names. The read paths here (list, load, cleanup manifest) must not have side
//! effects, so they use this mirror of its rules instead; a test pins the two to each other.

use std::path::PathBuf;

pub fn config_dir_readonly() -> PathBuf {
    if let Some(dir) = std::env::var_os("FERROUS_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(ferrous_core::paths::APP_DIR)
}
