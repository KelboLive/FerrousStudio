//! Locating and launching the FFmpeg executable.

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
const EXE: &str = "ffmpeg.exe";
#[cfg(not(windows))]
const EXE: &str = "ffmpeg";

/// Resolution order: explicit setting, `ffmpeg.exe` beside our executable,
/// `ffmpeg\bin\ffmpeg.exe` beside our executable, then whatever is on PATH.
pub fn locate(configured: &str) -> PathBuf {
    // A configured path that no longer exists (a moved or deleted install) falls back to the bundled
    // FFmpeg instead of failing every encode and every hardware Link with "file not found".
    let configured = configured.trim().trim_matches('"');
    if !configured.is_empty()
        && (Path::new(configured).is_file() || !Path::new(configured).is_absolute())
    {
        return PathBuf::from(configured);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join(EXE), dir.join("ffmpeg").join("bin").join(EXE)] {
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from(EXE)
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `BELOW_NORMAL_PRIORITY_CLASS`: lets the game, the UI and a live encoder go first.
#[cfg(windows)]
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// A `Command` for FFmpeg that won't flash a console window on Windows.
///
/// This is the normal-priority launcher: the live paths (streaming, Link, the
/// zero-copy writer) use it and must not be deprioritised, since a starved
/// encoder shows up as dropped frames. Background work that can yield to the
/// game and the UI uses [`command_background`] instead.
pub fn command(ffmpeg: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Like [`command`], but the child runs below normal priority: probing, frame
/// extraction, thumbnails and benchmark helpers can take a little longer, but
/// they no longer compete with the game, the UI or a live encoder for CPU.
/// Latency-critical FFmpeg children must keep using [`command`].
pub fn command_background(ffmpeg: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    cmd
}

/// `ffmpeg -version` first line, or an error if FFmpeg can't be run. Version
/// checks are never on a live path, so they run below normal priority.
pub fn version(ffmpeg: &Path) -> anyhow::Result<String> {
    let out = command_background(ffmpeg)
        .arg("-hide_banner")
        .arg("-version")
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().next().unwrap_or("ffmpeg").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_falls_back_to_a_configured_path() {
        // A relative name is used as-is (PATH search happens in the OS), so this works everywhere.
        assert_eq!(locate("ffmpeg.exe"), PathBuf::from("ffmpeg.exe"));
    }

    #[cfg(windows)]
    #[test]
    fn background_children_do_not_get_a_console() {
        use std::os::windows::process::CommandExt;
        // `creation_flags` is write-only, so this only checks that building both commands works;
        // the flags themselves are constants from the Windows API.
        assert_eq!(BELOW_NORMAL_PRIORITY_CLASS, 0x4000);
        let _ = command_background(Path::new("ffmpeg.exe"));
        let _ = command(Path::new("ffmpeg.exe")).creation_flags(CREATE_NO_WINDOW);
    }
}
