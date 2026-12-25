//! Phase 0 of `docs/archive/wip/ffmpeg-gpu/DESIGN.md` (B7, second half): *which* source configurations
//! actually take `ffsource.rs` (the CPU path) rather than `mfmedia.rs` (the GPU-resident path), and
//! why — proof before design, per the task brief.
//!
//! This file holds the part of Phase 0 that needs no hardware: a *reference table*, not a call into
//! real Media Foundation (that selection happens only inside `crate::handle::build` at runtime,
//! behind `#[cfg(windows)]`, by trying `MfMediaSource::start` and catching its error — there is no
//! static table in the source to call, and `mfmedia` is a private module, so it can't be reached
//! from an external test like this one anyway). The table is transcribed from `mfmedia.rs`'s own
//! module doc comment ("Windows' own demuxers cover MP4/MOV/M4V, WMV/ASF, AVI, MPEG-TS and common
//! audio; anything else (MKV, WebM, codecs without a Windows decoder) fails to open here") plus
//! Microsoft's own documentation of which decoders ship with Windows vs. which need a separate
//! extension:
//! - <https://learn.microsoft.com/windows/win32/medfound/supported-media-formats-in-media-foundation>
//! - <https://learn.microsoft.com/windows/win32/medfound/h-264-video-decoder> (built in)
//! - <https://learn.microsoft.com/windows/win32/medfound/h-265---hevc-video-decoder> (a built-in MFT
//!   exists, but needs the "HEVC Video Extensions"/"HEVC Video Extensions from Device Manufacturer"
//!   package on many Windows installs — not guaranteed present)
//! - <https://learn.microsoft.com/en-us/answers/a/12798237> (HEVC/VP9 Video Extension packages)
//!
//! This test cross-checks the table against this crate's own `RecordingFormat::ALL` (the app's own
//! record/replay output formats), which needs no assumption about anyone else's media library: it
//! is proof that the app's *own default output* (`RecordingFormat::Mkv`, "crash-safe", the `Default`
//! impl in `ferrous_core::settings`) is itself in the FFmpeg-only set. Playing back a clip Ferrous
//! just recorded or replayed, with default settings, never takes the GPU-resident path today.
//!
//! The real, per-machine, per-file probe (`#[ignore]`d, needs a Windows machine and
//! `FERROUS_TEST_MEDIA_DIR`) lives instead in `crates/ferrous-capture/src/mfmedia.rs`'s own test
//! module (`ffmpeg_gpu_gap_probe::probe_real_media_reports_which_path_is_chosen`), next to its other
//! hardware-only tests, because it needs direct access to `MfMediaSource`, which this module does
//! not expose outside the crate.

/// Whether Windows' own Media Foundation source reader can open a *container* with this extension
/// at all (independent of the codec inside it, which is a separate, per-machine question — see the
/// module doc comment). Every extension below is one `mfmedia.rs` names or one this app itself
/// writes, so there is no "no data" case to report honestly as such here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContainerSupport {
    /// Windows has a built-in demuxer for this container (codec support inside it still varies).
    MfCapable,
    /// No Windows demuxer for this container out of the box: `mfmedia.rs` always falls through to
    /// `ffsource.rs` for it, whatever codec is inside.
    FfmpegOnly,
}

/// The reference table: `(extension, support, why)`. Transcribed from `mfmedia.rs`'s module doc
/// comment, not measured on this machine (no Windows shell here — see `docs/archive/wip/ffmpeg-gpu/REPORT.md`
/// for what that means for this table's confidence).
const CONTAINERS: &[(&str, ContainerSupport, &str)] = &[
    ("mp4", ContainerSupport::MfCapable, "named by mfmedia.rs"),
    ("m4v", ContainerSupport::MfCapable, "named by mfmedia.rs"),
    ("mov", ContainerSupport::MfCapable, "named by mfmedia.rs"),
    ("wmv", ContainerSupport::MfCapable, "named by mfmedia.rs"),
    ("asf", ContainerSupport::MfCapable, "named by mfmedia.rs"),
    ("avi", ContainerSupport::MfCapable, "named by mfmedia.rs"),
    (
        "ts",
        ContainerSupport::MfCapable,
        "MPEG-TS, named by mfmedia.rs",
    ),
    (
        "mkv",
        ContainerSupport::FfmpegOnly,
        "named by mfmedia.rs as unsupported; also this app's own default RecordingFormat",
    ),
    (
        "webm",
        ContainerSupport::FfmpegOnly,
        "named by mfmedia.rs as unsupported; common for transparent stream overlays/alerts",
    ),
    (
        "flv",
        ContainerSupport::FfmpegOnly,
        "not in mfmedia.rs's covered list; also one of this app's own RecordingFormat options",
    ),
];

fn support_for(ext: &str) -> Option<ContainerSupport> {
    CONTAINERS
        .iter()
        .find(|(e, ..)| e.eq_ignore_ascii_case(ext))
        .map(|(_, s, _)| *s)
}

/// No hardware needed: a reference table, cross-checked against this crate's own output formats.
#[test]
fn container_dispatch_matches_documented_support() {
    use ferrous_core::settings::{RecordSettings, RecordingFormat};

    // Every format this app can itself write is in the table above, so the cross-check below is
    // complete, not partial.
    for fmt in RecordingFormat::ALL {
        let ext = fmt.extension();
        assert!(
            support_for(ext).is_some(),
            "RecordingFormat {ext} is not in the Phase 0 reference table; add it"
        );
    }

    // The app's own default output format never reaches the GPU-resident path on playback.
    let default_ext = RecordSettings::default().format.extension();
    assert_eq!(default_ext, "mkv");
    assert_eq!(support_for(default_ext), Some(ContainerSupport::FfmpegOnly));

    // Exactly two of the app's six output formats are FFmpeg-only by container (Mkv, Flv); the
    // other four (Mp4, FragmentedMp4 shares "mp4", Mov, MpegTs) are MF-capable containers, though
    // codec support inside them is a separate, per-machine fact (see `docs/archive/wip/ffmpeg-gpu/REPORT.md`).
    let ffmpeg_only_formats = RecordingFormat::ALL
        .iter()
        .filter(|f| support_for(f.extension()) == Some(ContainerSupport::FfmpegOnly))
        .count();
    assert_eq!(
        ffmpeg_only_formats, 2,
        "expected exactly Mkv and Flv to be FFmpeg-only by container"
    );
}
