use std::path::{Path, PathBuf};

/// The settings folder's name under `%APPDATA%`.
pub const APP_DIR: &str = "Ferrous Studio";

/// `%APPDATA%\Ferrous Studio` on Windows (falls back to the working directory).
/// `FERROUS_CONFIG_DIR` overrides it (a portable copy, or a test instance beside the real one).
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FERROUS_CONFIG_DIR") {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join(APP_DIR);
    if !dir.exists() {
        migrate(&base, &dir);
    }
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Writes `data` to `path` so a crash or power cut can't leave half a file: it goes to a temporary file
/// beside it, is flushed to disk, then renamed over the original. A `Some` extension also keeps the previous
/// version of the file under `path.with_extension(ext)`.
pub fn write_atomic(
    path: &Path,
    data: impl AsRef<[u8]>,
    keep_previous_as: Option<&str>,
) -> std::io::Result<()> {
    write_atomic_inner(path, data, keep_previous_as, true)
}

/// [`write_atomic`] for frequent autosaves: the temporary file is still renamed over the original
/// (so a reader never sees half a file), but it isn't flushed to disk first. A power cut can then
/// lose the newest autosave, never corrupt the file. Explicit saves and exit use [`write_atomic`].
pub fn write_atomic_unsynced(
    path: &Path,
    data: impl AsRef<[u8]>,
    keep_previous_as: Option<&str>,
) -> std::io::Result<()> {
    write_atomic_inner(path, data, keep_previous_as, false)
}

fn write_atomic_inner(
    path: &Path,
    data: impl AsRef<[u8]>,
    keep_previous_as: Option<&str>,
    sync: bool,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data.as_ref())?;
        if sync {
            f.sync_all()?;
        }
        drop(f);
        if let Some(ext) = keep_previous_as {
            if path.is_file() {
                let _ = std::fs::copy(path, path.with_extension(ext));
            }
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Carries settings over from the app's earlier names, once: Ferrous (copied, so an older build still
/// finds its own), or Ember Studio before that.
fn migrate(base: &Path, dir: &Path) {
    let ferrous = base.join("Ferrous");
    if ferrous.is_dir() {
        let tmp = base.join(format!("{APP_DIR}.migrating"));
        let _ = std::fs::remove_dir_all(&tmp);
        if copy_settings(&ferrous, &tmp).is_ok() {
            let _ = std::fs::rename(&tmp, dir);
        } else {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        return;
    }
    let ember = base.join("EmberStudio");
    if ember.is_dir() {
        let _ = std::fs::rename(&ember, dir);
    }
}

/// Copies a settings folder, leaving out what is only scratch: replay buffers, logs and builds
/// kept there by hand.
fn copy_settings(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        let n = name.to_string_lossy();
        if n.starts_with("replay-") || n == "Claude outputs" || n.ends_with(".log") {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if e.file_type()?.is_dir() {
            copy_settings(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Default folder for recordings: the user's Videos folder.
pub fn default_recording_dir() -> PathBuf {
    dirs::video_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod atomic_tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_keeps_the_previous_file() {
        let dir = std::env::temp_dir().join(format!("ferrous-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        write_atomic(&f, "one", Some("json.bak")).unwrap();
        write_atomic(&f, "two", Some("json.bak")).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
        assert_eq!(
            std::fs::read_to_string(dir.join("settings.json.bak")).unwrap(),
            "one"
        );
        assert!(!dir.join("settings.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsynced_write_still_renames_and_keeps_the_previous_file() {
        let dir =
            std::env::temp_dir().join(format!("ferrous-atomic-unsynced-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("scenes.json");
        write_atomic_unsynced(&f, "one", Some("json.bak")).unwrap();
        write_atomic_unsynced(&f, "two", Some("json.bak")).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
        assert_eq!(
            std::fs::read_to_string(dir.join("scenes.json.bak")).unwrap(),
            "one"
        );
        assert!(!dir.join("scenes.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_carry_over_from_ferrous_without_scratch() {
        let base = std::env::temp_dir().join(format!("ferrous-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old = base.join("Ferrous");
        std::fs::create_dir_all(old.join("profiles")).unwrap();
        std::fs::create_dir_all(old.join("replay-42")).unwrap();
        std::fs::write(old.join("profiles").join("Default.json"), "{}").unwrap();
        std::fs::write(old.join("scenes.json"), "[]").unwrap();
        std::fs::write(old.join("ferrous.log"), "x").unwrap();
        let dir = base.join(APP_DIR);
        migrate(&base, &dir);
        assert!(dir.join("profiles").join("Default.json").is_file());
        assert!(dir.join("scenes.json").is_file());
        assert!(!dir.join("replay-42").exists() && !dir.join("ferrous.log").exists());
        assert!(
            old.join("scenes.json").is_file(),
            "the old folder is left as it was"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
