//! Finds FFmpeg the way the shipping app does (`ferrous_encode::ffmpeg::locate`), but reports where
//! it looked and where it found it.
//!
//! Order: the configured path (when it exists, or is a bare name resolved on PATH), `ffmpeg` next
//! to the executable, `ffmpeg/bin/ffmpeg` next to the executable, then PATH. A configured absolute
//! path that no longer exists is skipped, not an error, exactly as the app does, so the check says
//! which FFmpeg the app would actually run.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub(crate) const EXE: &str = "ffmpeg.exe";
#[cfg(not(windows))]
pub(crate) const EXE: &str = "ffmpeg";

#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub path: PathBuf,
    /// `setting`, `exe_dir`, `exe_dir_bin` or `path`.
    pub source: &'static str,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Located {
    pub found: Option<Found>,
    /// Every place that was looked at (PATH entries capped).
    pub searched: Vec<String>,
    /// A configured path that was skipped because it does not exist.
    pub note: Option<String>,
}

pub(crate) fn is_program(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn on_path(name: &str, path_var: Option<&OsStr>, searched: &mut Vec<String>) -> Option<PathBuf> {
    let var = path_var?;
    for (i, dir) in std::env::split_paths(var).enumerate() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let cand = dir.join(name);
        if i < 32 {
            searched.push(cand.display().to_string());
        }
        if is_program(&cand) {
            return Some(cand);
        }
    }
    None
}

pub(crate) fn locate(
    configured: &str,
    exe_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Located {
    let mut out = Located::default();
    let configured = configured.trim().trim_matches('"').trim();
    if !configured.is_empty() {
        let p = Path::new(configured);
        let bare = !configured.contains(['/', '\\']);
        out.searched.push(configured.to_string());
        if !bare && p.is_file() {
            out.found = Some(Found {
                path: p.to_path_buf(),
                source: "setting",
            });
            return out;
        }
        if bare {
            if let Some(f) = on_path(configured, path_var, &mut out.searched) {
                out.found = Some(Found {
                    path: f,
                    source: "setting",
                });
                return out;
            }
        }
        out.note = Some(format!(
            "The FFmpeg path in Settings ({configured}) does not exist; Ferrous Studio ignores it and looks elsewhere."
        ));
    }
    if let Some(dir) = exe_dir {
        for (cand, source) in [
            (dir.join(EXE), "exe_dir"),
            (dir.join("ffmpeg").join("bin").join(EXE), "exe_dir_bin"),
        ] {
            out.searched.push(cand.display().to_string());
            if is_program(&cand) {
                out.found = Some(Found { path: cand, source });
                return out;
            }
        }
    }
    if let Some(f) = on_path(EXE, path_var, &mut out.searched) {
        out.found = Some(Found {
            path: f,
            source: "path",
        });
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fpf_locate_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn exe(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn order_setting_then_exe_dir_then_path() {
        let root = tmp("order");
        let (set, bindir, pdir) = (root.join("set/ff"), root.join("app"), root.join("onpath"));
        exe(&set);
        exe(&bindir.join("ffmpeg"));
        let bindir2 = root.join("app2");
        exe(&bindir2.join("ffmpeg/bin/ffmpeg"));
        exe(&pdir.join("ffmpeg"));
        let pv = std::env::join_paths([&pdir]).unwrap();
        let l = locate(set.to_str().unwrap(), Some(&bindir), Some(&pv));
        assert_eq!(l.found.as_ref().unwrap().source, "setting");
        // setting missing: skipped with a note, exe dir wins over PATH
        let l = locate("/nope/ffmpeg", Some(&bindir), Some(&pv));
        assert_eq!(l.found.as_ref().unwrap().source, "exe_dir");
        assert!(l.note.unwrap().contains("does not exist"));
        assert_eq!(
            locate("", Some(&bindir2), Some(&pv)).found.unwrap().source,
            "exe_dir_bin"
        );
        std::fs::remove_file(bindir.join("ffmpeg")).unwrap();
        let l = locate("", Some(&bindir), Some(&pv));
        assert_eq!(l.found.as_ref().unwrap().source, "path");
        assert_eq!(l.found.unwrap().path, pdir.join("ffmpeg"));
        // nothing anywhere
        let empty = std::env::join_paths([root.join("none")]).unwrap();
        let l = locate("", Some(&bindir), Some(&empty));
        assert!(l.found.is_none() && !l.searched.is_empty());
    }

    #[test]
    fn bare_names_resolve_on_path_and_non_executables_are_ignored() {
        let root = tmp("bare");
        let pdir = root.join("bin");
        exe(&pdir.join("myff"));
        std::fs::write(pdir.join("plain"), "x").unwrap();
        let pv = std::env::join_paths([&pdir]).unwrap();
        assert_eq!(
            locate("myff", None, Some(&pv)).found.unwrap().source,
            "setting"
        );
        assert!(locate("plain", None, Some(&pv)).found.is_none());
    }
}
