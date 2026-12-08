//! Restart policy helpers for outputs (M3, `docs/PLUGIN-ISOLATION.md`).
//!
//! The engine owns *when* to retry (bounded 1/2/4/8 s backoff, see
//! [`crate::RECOVERY_DELAYS_SECS`]); this module owns the two things that must not drift from it:
//!
//! * **Naming.** A recovered recording is a new segment next to the failed one, never an append
//!   and never an overwrite: `… (recovered).mkv`, then `… (recovered 2).mkv`. The failed file is
//!   never touched.
//! * **Recoverability.** [`FailureClass`] says what failed, not whether retrying can help. A lost
//!   device is worth another attempt; a bad path, a full disk or an unsupported codec is not, and
//!   retrying it forever would only fill the event log.
//!
//! The classification itself is the existing taxonomy in [`crate::stats`]; nothing here invents a
//! new error string.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::stats::{FailureClass, OutputFailure};

/// The backoff before recovery attempts 1..=5. Bounded: the last delay repeats for the last
/// attempt, and the engine gives up after [`crate::MAX_OUTPUT_RECOVERIES`].
pub const RECOVERY_DELAYS_SECS: [u64; 4] = [1, 2, 4, 8];

/// How many restarts one record/replay failure may make before it stops for good.
pub const MAX_OUTPUT_RECOVERIES: u32 = 5;

/// Delay before recovery attempt `attempt` (1-based): 1, 2, 4, 8, 8 s.
pub fn recovery_delay(attempt: u32) -> std::time::Duration {
    let index = attempt.saturating_sub(1) as usize;
    let secs = RECOVERY_DELAYS_SECS[index.min(RECOVERY_DELAYS_SECS.len() - 1)];
    std::time::Duration::from_secs(secs)
}

/// The name for a recovered recording: `base` with ` (recovered)`, ` (recovered 2)`, … inserted
/// before the extension.
///
/// Returns the first free name, so it is safe to call before every attempt: an earlier failed
/// start that left a (partial) file is never overwritten either. The failed file is not read,
/// renamed or truncated.
pub fn recovered_recording_path(base: &Path) -> PathBuf {
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    let stem = base
        .file_stem()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    let ext = base.extension().map(|e| e.to_os_string());
    let mut n = 1u32;
    loop {
        let suffix = if n == 1 {
            " (recovered)".to_string()
        } else {
            format!(" (recovered {n})")
        };
        let mut name = OsString::from(&stem);
        name.push(suffix);
        if let Some(ext) = &ext {
            name.push(".");
            name.push(ext);
        }
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

/// Whether a failed record/replay output is worth restarting.
///
/// * Device loss/reset, network drops, transient I/O errors, encoder re-initialisation failures and
///   unexplained exits are retryable (the engine bounds the attempts).
/// * A missing/permission-denied path, a full disk, an unsupported codec, an encoder that does not
///   exist, and the GPU's concurrent-session limit is a configuration/state problem: retrying
///   cannot fix it (and for the session limit it can only make it worse), so it stops once.
///
/// The decision is made from the existing [`FailureClass`] plus the message that produced it, so
/// it agrees with the class reported in the event.
pub fn is_recoverable(failure: &OutputFailure) -> bool {
    // The GPU's concurrent-session limit is not a fault: restarting would hit the same limit and
    // count down the bounded retries for nothing. The fix is to run fewer outputs, which the hint
    // in the stop report says.
    if failure.class == FailureClass::SessionLimit {
        return false;
    }
    // Messages that mean "this configuration can never work", matched case-insensitively in the
    // same spirit as `stats::classify_failure`. The class alone cannot separate a full disk
    // (permanent) from an input/output error (transient), or an unsupported codec from an encoder
    // that failed to re-initialise on a busy GPU.
    const PERMANENT: &[&str] = &[
        // disk: configuration or no space
        "no space left",
        "not enough space",
        "disk full",
        "disk quota",
        "quota exceeded",
        "permission denied",
        "access is denied",
        "read-only file system",
        "read only file system",
        "no such file or directory",
        "system cannot find the path",
        "system cannot find the file",
        "filename too long",
        "could not open file",
        "error opening output file",
        "failed to open output",
        "cannot open output",
        "error opening output",
        "invalid output file",
        "not a directory",
        "is a directory",
        // encoder/codec: configuration
        "unknown encoder",
        "encoder not found",
        "could not find encoder",
        "unsupported codec",
        "codec not supported",
        "encoder not supported",
        "unsupported encoder",
        "invalid encoder",
        "conversion failed",
        "error initializing output stream",
        "incorrect parameters",
        "invalid argument",
    ];
    let message = failure.message.to_ascii_lowercase();
    if PERMANENT.iter().any(|needle| message.contains(needle)) {
        return false;
    }
    matches!(
        failure.class,
        FailureClass::Device
            | FailureClass::Network
            | FailureClass::Disk
            | FailureClass::Encoder
            | FailureClass::Unknown
    )
}

/// The directory for replay ring generation `generation` (1 = the directory the buffer started
/// with). A restart gets a fresh directory, so the failed generation's last segment is neither
/// appended to nor overwritten: the new ring simply starts empty.
pub fn replay_generation_dir(base: &Path, generation: u32) -> PathBuf {
    if generation <= 1 {
        return base.to_path_buf();
    }
    let mut s = base.as_os_str().to_os_string();
    s.push(format!("-r{generation}"));
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{classify_failure, OutputFailure};

    fn failure(class: FailureClass, message: &str) -> OutputFailure {
        OutputFailure {
            class,
            message: message.to_string(),
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrous-recovery-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn recovered_names_are_predictable_and_never_overwrite() {
        let dir = temp_dir("names");
        let base = dir.join("2026-12-04 10-00-00.mkv");
        assert_eq!(
            recovered_recording_path(&base).file_name().unwrap(),
            "2026-12-04 10-00-00 (recovered).mkv"
        );
        // A recovered name already on disk (an earlier attempt, or the user's own file) is skipped.
        std::fs::write(dir.join("2026-12-04 10-00-00 (recovered).mkv"), b"x").unwrap();
        assert_eq!(
            recovered_recording_path(&base).file_name().unwrap(),
            "2026-12-04 10-00-00 (recovered 2).mkv"
        );
        std::fs::write(dir.join("2026-12-04 10-00-00 (recovered 2).mkv"), b"x").unwrap();
        assert_eq!(
            recovered_recording_path(&base).file_name().unwrap(),
            "2026-12-04 10-00-00 (recovered 3).mkv"
        );
        // The failed file is left alone.
        std::fs::write(&base, b"failed segment").unwrap();
        let recovered = recovered_recording_path(&base);
        assert_ne!(recovered, base);
        assert_eq!(std::fs::read(&base).unwrap(), b"failed segment");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recovered_name_keeps_a_missing_extension_and_folder() {
        let dir = temp_dir("ext");
        let base = dir.join("clip");
        assert_eq!(
            recovered_recording_path(&base).file_name().unwrap(),
            "clip (recovered)"
        );
        assert_eq!(recovered_recording_path(&base).parent().unwrap(), dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recoverable_failures_match_the_existing_classes() {
        // Transient: retry.
        for (message, class) in [
            ("NVENC: DEVICE_NOT_EXIST", FailureClass::Device),
            (
                "dxgi_error_device_removed: device lost during present",
                FailureClass::Device,
            ),
            (
                "Connection reset by peer while writing to rtmp://host/app",
                FailureClass::Network,
            ),
            (
                "Input/output error while writing frame 120",
                FailureClass::Disk,
            ),
            (
                "Error while opening encoder for output stream #0:0",
                FailureClass::Encoder,
            ),
            ("FFmpeg exited with exit status: 1", FailureClass::Unknown),
        ] {
            let f = failure(class, message);
            assert_eq!(f.class, classify_failure(message), "{message}");
            assert!(is_recoverable(&f), "{message} should be retried");
        }

        // Permanent: stop once.
        for (message, class) in [
            ("No space left on device", FailureClass::Disk),
            (
                "Error opening output file C:\\rec\\a.mkv: Permission denied",
                FailureClass::Disk,
            ),
            (
                "Error opening output file D:\\gone\\a.mkv: No such file or directory",
                FailureClass::Disk,
            ),
            ("Unknown encoder 'h264_nvenc'", FailureClass::Encoder),
            (
                "Error initializing output stream 0:0 -- Conversion failed!",
                FailureClass::Encoder,
            ),
            (
                "Could not find encoder for codec id 1234",
                FailureClass::Encoder,
            ),
        ] {
            let f = failure(class, message);
            assert!(!is_recoverable(&f), "{message} must not be retried");
        }
    }

    #[test]
    fn a_session_limit_is_never_retried() {
        // The limit is still there on the next attempt: retrying would burn the bounded attempts
        // and delay the only fix (run fewer outputs).
        let limit = failure(
            FailureClass::SessionLimit,
            ferrous_nvenc::SESSION_LIMIT_MARKER,
        );
        assert_eq!(
            classify_failure(&limit.message),
            FailureClass::SessionLimit,
            "the class the classifier gives the marker"
        );
        assert!(!is_recoverable(&limit));
        // The device family is still retryable, which is what made the old classification wrong.
        let device = failure(FailureClass::Device, "dxgi_error_device_removed");
        assert!(is_recoverable(&device));
    }

    #[test]
    fn delays_are_one_two_four_eight_and_bounded() {
        let secs: Vec<u64> = (1..=MAX_OUTPUT_RECOVERIES)
            .map(|a| recovery_delay(a).as_secs())
            .collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 8]);
    }

    #[test]
    fn replay_restarts_get_a_new_generation_directory() {
        let base = Path::new("C:/config/replay-1234");
        assert_eq!(replay_generation_dir(base, 1), base);
        assert_eq!(
            replay_generation_dir(base, 2),
            Path::new("C:/config/replay-1234-r2")
        );
        assert_eq!(
            replay_generation_dir(&base.with_extension("vertical"), 3),
            Path::new("C:/config/replay-1234.vertical-r3")
        );
    }
}
