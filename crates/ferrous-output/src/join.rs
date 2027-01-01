//! Joining recovered recording segments into one file (the M3 follow-up, `docs/PLUGIN-ISOLATION.md` §M3).
//!
//! Recovery never appends to a failed recording: it writes a new segment beside it, so a recording
//! interrupted twice leaves `name.mkv`, `name (recovered).mkv` and `name (recovered 2).mkv`. On the
//! **final** stop this module turns that set back into one file, `name (joined).mkv`, with FFmpeg's
//! concat demuxer and `-c copy` (nothing is re-encoded). The originals are never read back, renamed
//! or truncated: they stay the answer if the join cannot be made.
//!
//! The join is only allowed when every segment demuxes and has the same streams as the first one:
//! same codec, size, pixel format and video parameter sets (SPS/PPS). A segment that fails to probe,
//! has no packets, or differs in any of those refuses the whole join and reports which segment and
//! why. Nothing is dropped silently.
//!
//! One thing is let through: a sound track with nothing in it yet. A recording that dies in its first
//! seconds can have its picture on disk and its sound still in FFmpeg's buffer. The joined file is
//! silent for that piece, and in step again from the next one.
//!
//! The concat list gives every segment its measured duration (the last packet's end on any stream)
//! instead of letting the demuxer estimate it from the container. A hard-killed Matroska segment has
//! no cues and often a wrong (or missing) declared duration; without the explicit `duration` the
//! next segment would be offset by that wrong figure and leave a hole of minutes in the join.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ferrous_encode::ffmpeg;

/// The fields that decide whether `-c copy` can join a segment after the first one. The order is
/// fixed: two segments are compatible when their canonical lines are equal.
const STREAM_FIELDS: &str =
    "stream=index,codec_type,codec_name,profile,level,width,height,pix_fmt,\
color_range,color_space,color_transfer,color_primaries,field_order,sample_aspect_ratio,\
sample_rate,channels,channel_layout,bits_per_raw_sample,bits_per_sample";

/// Why a recovered recording could not be joined. Every variant names the segment (or output) that
/// stopped it; the originals are left exactly as they were.
#[derive(Debug)]
pub enum JoinError {
    /// A segment could not be demuxed: not a media file, a header-only file from a hard kill, or no
    /// pictures in it.
    Probe { segment: PathBuf, reason: String },
    /// A segment demuxes but cannot be `-c copy`-joined after the first one.
    Incompatible { segment: PathBuf, reason: String },
    /// A segment is technically fine but cannot be expressed in an FFmpeg concat list (for example a
    /// path with a single quote, which the list format cannot escape).
    Unsupported { segment: PathBuf, reason: String },
    /// FFmpeg (or ffprobe) could not be launched.
    Io { what: String, error: std::io::Error },
    /// The concat run itself failed. Any partial `… (joined)` file was removed.
    Ffmpeg { output: PathBuf, reason: String },
}

impl std::fmt::Display for JoinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Probe { segment, reason } => write!(
                f,
                "{} could not be read ({reason}); the segments were left as they are",
                segment.display()
            ),
            Self::Incompatible { segment, reason } => write!(
                f,
                "{} does not match the first segment ({reason}); the segments were left as they are",
                segment.display()
            ),
            Self::Unsupported { segment, reason } => write!(
                f,
                "{} cannot be joined ({reason}); the segments were left as they are",
                segment.display()
            ),
            Self::Io { what, error } => write!(
                f,
                "couldn't run {what}: {error}; the segments were left as they are"
            ),
            Self::Ffmpeg { output, reason } => write!(
                f,
                "FFmpeg could not write {} ({reason}); the segments were left as they are",
                output.display()
            ),
        }
    }
}

impl std::error::Error for JoinError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// A finished join.
#[derive(Clone, Debug)]
pub struct JoinOutcome {
    /// The new `… (joined).mkv`.
    pub output: PathBuf,
    /// The segments that were joined, in order (base first). All still exist, unchanged.
    pub segments: Vec<PathBuf>,
    /// Sum of the segments' measured durations, seconds.
    pub duration_secs: f64,
    /// Sum of the segments' video packets: the frame total of the joined file (a `-c copy` join
    /// keeps every packet). The per-segment views are the files in [`Self::segments`].
    pub frames: u64,
    /// Size of the joined file on disk, bytes.
    pub bytes: u64,
}

/// The vertical companion segments for a recording's segments: each main segment's `-vertical` twin
/// (`X.mkv` -> `X-vertical.mkv`, `X (recovered).mkv` -> `X (recovered)-vertical.mkv`, …), in the
/// same order, with the ones that exist.
///
/// This is what makes a recovered pair joinable: `recording_segments` matches the ` (recovered)`
/// suffix *before* the extension, and the vertical twin carries `-vertical` there, so the vertical
/// files must be derived from the main list rather than looked up by their own stem.
pub fn vertical_segments(main_base: &Path) -> Vec<PathBuf> {
    recording_segments(main_base)
        .into_iter()
        .map(|segment| crate::vertical_recording_path(&segment))
        .filter(|segment| segment.is_file())
        .collect()
}

/// The name for the joined vertical companion: the joined main's name with `-vertical` before the
/// extension (`X (joined)-vertical.mkv`), never an existing file.
pub fn joined_vertical_path(main_base: &Path) -> PathBuf {
    let dir = main_base.parent().unwrap_or_else(|| Path::new("."));
    let stem = main_base
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = main_base
        .extension()
        .map(|e| e.to_string_lossy().into_owned());
    let mut n = 1u32;
    loop {
        let suffix = if n == 1 {
            " (joined)".to_string()
        } else {
            format!(" (joined {n})")
        };
        let name = match &ext {
            Some(ext) => format!("{stem}{suffix}-vertical.{ext}"),
            None => format!("{stem}{suffix}-vertical"),
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

/// Joins the vertical companion's segments (see [`vertical_segments`]) into
/// `X (joined)-vertical.ext`. Same contract as [`join_recording_segments`]: fewer than two segments
/// is `Ok(None)`, the originals are never touched, and a failure produces nothing.
pub fn join_vertical_segments(
    ffmpeg_path: &Path,
    main_base: &Path,
    progress: &mut dyn FnMut(u8),
) -> Result<Option<JoinOutcome>, JoinError> {
    let segments = vertical_segments(main_base);
    if segments.len() < 2 {
        return Ok(None);
    }
    let output = joined_vertical_path(main_base);
    join_files(ffmpeg_path, &segments, &output, progress)
}

/// The segments of the recording configured as `base`: the base file itself (the original segment)
/// followed by every `… (recovered).mkv`, `… (recovered 2).mkv`, … in numeric order.
///
/// A missing base is not an error (a failure before the first file was created); a gap in the
/// recovered numbers is not either, because every file that exists is part of the recording. The
/// `… (joined)` outputs of earlier runs are not segments and are never included.
pub fn recording_segments(base: &Path) -> Vec<PathBuf> {
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    let stem = base
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = base
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    let mut segments = Vec::new();
    if base.is_file() {
        segments.push(base.to_path_buf());
    }
    let mut recovered: Vec<(u32, PathBuf)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return segments;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let same_ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            == ext;
        if !same_ext {
            continue;
        }
        let Some(name_stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let Some(rest) = name_stem.strip_prefix(&stem) else {
            continue;
        };
        let Some(inner) = rest.strip_prefix(" (recovered") else {
            continue;
        };
        let Some(tail) = inner.strip_suffix(')') else {
            continue;
        };
        let number = match tail.trim() {
            "" => 1,
            n => match n.parse::<u32>() {
                Ok(n) if n >= 2 => n,
                _ => continue,
            },
        };
        recovered.push((number, path));
    }
    recovered.sort_by_key(|(number, _)| *number);
    // A user file that happens to end in the same suffix twice: keep one of each number.
    recovered.dedup_by_key(|(number, _)| *number);
    segments.extend(recovered.into_iter().map(|(_, path)| path));
    segments
}

/// The name for the joined recording: `base` with ` (joined)` before the extension (then
/// ` (joined 2)`, … when that already exists). Never an existing file, so a previous join or a
/// user's own file is never overwritten.
pub fn joined_recording_path(base: &Path) -> PathBuf {
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    let stem = base
        .file_stem()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    let ext = base.extension().map(|e| e.to_os_string());
    let mut n = 1u32;
    loop {
        let suffix = if n == 1 {
            " (joined)".to_string()
        } else {
            format!(" (joined {n})")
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

/// Joins the segments of the recording configured as `base` into `base (joined).ext`.
///
/// * `Ok(None)`: there is one segment or none; nothing to join.
/// * `Ok(Some(outcome))`: the joined file exists and every original is untouched.
/// * `Err(..)`: nothing was produced; the reason names the offending segment. The originals are
///   left exactly as they were.
///
/// `progress` is called with the percentage of the *copy* (from the sum of the segments'
/// durations). The work runs where the caller puts it: the engine calls it on the recording's
/// finaliser thread, never the render thread.
pub fn join_recording_segments(
    ffmpeg_path: &Path,
    base: &Path,
    progress: &mut dyn FnMut(u8),
) -> Result<Option<JoinOutcome>, JoinError> {
    let segments = recording_segments(base);
    if segments.len() < 2 {
        return Ok(None);
    }
    let output = joined_recording_path(base);
    join_files(ffmpeg_path, &segments, &output, progress)
}

/// [`join_recording_segments`] over an explicit segment list and output: the shared work (probe,
/// compatibility, concat list, mux). Used by the main and the vertical companion joins.
fn join_files(
    ffmpeg_path: &Path,
    segments: &[PathBuf],
    output: &Path,
    progress: &mut dyn FnMut(u8),
) -> Result<Option<JoinOutcome>, JoinError> {
    if segments.len() < 2 {
        return Ok(None);
    }
    let ffprobe = ffprobe_beside(ffmpeg_path);
    let first = probe_segment(&ffprobe, &segments[0])?;
    let mut probes = Vec::with_capacity(segments.len());
    let mut total_secs = first.duration_secs;
    let mut total_frames = first.video_packets;
    probes.push(first);
    for segment in &segments[1..] {
        let probe = probe_segment(&ffprobe, segment)?;
        if let Some(reason) = mismatch(&probes[0], &probe) {
            return Err(JoinError::Incompatible {
                segment: segment.clone(),
                reason,
            });
        }
        total_secs += probe.duration_secs;
        total_frames += probe.video_packets;
        probes.push(probe);
    }

    let list = TempList::new(output);
    let mut text = String::from("ffconcat version 1.0\n");
    for (segment, probe) in segments.iter().zip(&probes) {
        // Forward slashes keep Windows paths out of the concat parser's escape rules. The list
        // format only quotes with `'` and has no escape for one inside a name.
        let path = segment.to_string_lossy().replace('\\', "/");
        if path.contains('\'') {
            return Err(JoinError::Unsupported {
                segment: segment.clone(),
                reason:
                    "its path contains a single quote, which an FFmpeg concat list cannot escape"
                        .into(),
            });
        }
        text.push_str(&format!(
            "file '{path}'\nduration {:.3}\n",
            probe.duration_secs
        ));
    }
    std::fs::write(&list.0, text).map_err(|error| JoinError::Io {
        what: format!("the concat list {}", list.0.display()),
        error,
    })?;

    run_concat(ffmpeg_path, &list.0, output, segments, total_secs, progress)?;
    let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    Ok(Some(JoinOutcome {
        output: output.to_path_buf(),
        segments: segments.to_vec(),
        duration_secs: total_secs,
        frames: total_frames,
        bytes,
    }))
}

/// The concat list lives in the temp folder, not beside the recording, and is removed on every
/// return path.
struct TempList(PathBuf);

impl TempList {
    fn new(base: &Path) -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let stem = base
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self(std::env::temp_dir().join(format!(
            "ferrous-join-{}-{stamp}-{stem}.txt",
            std::process::id()
        )))
    }
}

impl Drop for TempList {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run_concat(
    ffmpeg_path: &Path,
    list: &Path,
    output: &Path,
    segments: &[PathBuf],
    total_secs: f64,
    progress: &mut dyn FnMut(u8),
) -> Result<(), JoinError> {
    let mut cmd = ffmpeg::command(ffmpeg_path);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-nostats",
        // Progress on stdout; every stream is copied, so multi-track recordings keep their tracks.
        "-progress",
        "pipe:1",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ])
    .arg(list)
    .args(["-map", "0", "-c", "copy"]);
    let extension = output
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    if matches!(extension.as_deref(), Some("mp4" | "mov")) {
        cmd.args(["-movflags", "+faststart"]);
    }
    if let Some(muxer) = muxer_for(output) {
        cmd.args(["-f", muxer]);
    }
    // No `-y`: a file that appeared since the name was chosen is an error, never an overwrite.
    if output.exists() {
        return Err(JoinError::Ffmpeg {
            output: output.to_path_buf(),
            reason: "a file with that name appeared while joining; it was not overwritten".into(),
        });
    }
    cmd.arg(output);

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| JoinError::Io {
            what: format!("FFmpeg ({})", ffmpeg_path.display()),
            error,
        })?;
    let stderr = child.stderr.take().expect("stderr piped");
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_string(&mut text);
        text
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(us) = line.trim().strip_prefix("out_time_us=") {
                if let Ok(us) = us.parse::<i64>() {
                    let pct = ((us as f64 / 1_000_000.0) / total_secs.max(0.001) * 100.0)
                        .clamp(0.0, 99.0) as u8;
                    progress(pct);
                }
            } else if line.trim() == "progress=end" {
                progress(100);
            }
        }
    }
    let status = child.wait().map_err(|error| JoinError::Io {
        what: "FFmpeg".into(),
        error,
    })?;
    let stderr = errors.join().unwrap_or_default();
    let wrote_output = output.is_file();
    if !status.success() || !wrote_output {
        let _ = std::fs::remove_file(output);
        let reason = if stderr.trim().is_empty() {
            format!("FFmpeg exited with {status}")
        } else {
            stderr.trim().to_string()
        };
        // A message that names a segment is more useful than FFmpeg's generic one.
        let reason = match segments
            .iter()
            .find(|segment| reason.contains(&segment.display().to_string()))
        {
            Some(segment) => format!("{}: {reason}", segment.display()),
            None => reason,
        };
        return Err(JoinError::Ffmpeg {
            output: output.to_path_buf(),
            reason,
        });
    }
    progress(100);
    Ok(())
}

fn muxer_for(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("mkv") => Some("matroska"),
        Some("mp4") => Some("mp4"),
        Some("mov") => Some("mov"),
        Some("ts") => Some("mpegts"),
        Some("flv") => Some("flv"),
        _ => None,
    }
}

/// The ffprobe next to the configured FFmpeg (a bundled install has both), else the one on `PATH`.
fn ffprobe_beside(ffmpeg_path: &Path) -> PathBuf {
    let name = if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    };
    let mut probe = ffmpeg_path.to_path_buf();
    probe.set_file_name(name);
    probe
}

/// What one segment says about itself: whether `-c copy` can append it, and how long it really is.
struct SegmentProbe {
    /// One canonical line per stream (the [`STREAM_FIELDS`], in order).
    streams: Vec<String>,
    /// The first video stream's codec private data (SPS/PPS for H.264/H.265), with `-show_data`.
    /// Two files with the same fields but different parameter sets cannot share a copied stream.
    video_extradata: Option<String>,
    /// The end of the last packet on any stream, seconds. The container's declared duration is not
    /// trusted: a hard-killed Matroska file can declare minutes that were never written.
    duration_secs: f64,
    /// Packets of the video stream. A `-c copy` join keeps every one, so their sum is the joined
    /// file's frame total (E12).
    video_packets: u64,
    /// Sound tracks (by index) that hold nothing yet.
    silent: Vec<usize>,
}

fn probe_segment(ffprobe: &Path, segment: &Path) -> Result<SegmentProbe, JoinError> {
    let meta = ffmpeg::command(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            STREAM_FIELDS,
            "-of",
            "compact=p=0:nk=0",
        ])
        .arg(segment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| JoinError::Io {
            what: format!("ffprobe ({})", ffprobe.display()),
            error,
        })?;
    if !meta.status.success() {
        return Err(JoinError::Probe {
            segment: segment.to_path_buf(),
            reason: first_line(&meta.stderr),
        });
    }
    let streams: Vec<String> = String::from_utf8_lossy(&meta.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    if !streams.iter().any(|l| l.contains("codec_type=video")) {
        return Err(JoinError::Probe {
            segment: segment.to_path_buf(),
            reason: "it has no video stream".into(),
        });
    }
    let video_index = streams.iter().find_map(|line| {
        (field(line, "codec_type") == Some("video"))
            .then(|| field(line, "index").and_then(|i| i.parse::<usize>().ok()))
            .flatten()
    });

    let extradata = ffmpeg::command(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=extradata",
            "-show_data",
            "-of",
            "compact=p=0:nk=0",
        ])
        .arg(segment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let video_extradata = extradata.ok().and_then(|out| {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !text.is_empty()).then_some(text)
    });

    let packets = ffmpeg::command(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "packet=stream_index,pts_time,duration_time",
            "-of",
            "csv=p=0",
        ])
        .arg(segment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| JoinError::Io {
            what: format!("ffprobe ({})", ffprobe.display()),
            error,
        })?;
    if !packets.status.success() {
        return Err(JoinError::Probe {
            segment: segment.to_path_buf(),
            reason: first_line(&packets.stderr),
        });
    }
    let mut seen: Vec<usize> = Vec::new();
    let mut end = 0.0f64;
    let mut packets_seen = 0usize;
    let mut video_packets = 0u64;
    for line in String::from_utf8_lossy(&packets.stdout).lines() {
        let mut fields = line.split(',');
        let (Some(index), Some(pts)) = (fields.next(), fields.next()) else {
            continue;
        };
        let Ok(index) = index.trim().parse::<usize>() else {
            continue;
        };
        let Ok(pts) = pts.trim().parse::<f64>() else {
            continue;
        };
        let duration = fields
            .next()
            .and_then(|d| d.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        packets_seen += 1;
        if Some(index) == video_index {
            video_packets += 1;
        }
        end = end.max(pts + duration);
        if !seen.contains(&index) {
            seen.push(index);
        }
    }
    if packets_seen == 0 {
        return Err(JoinError::Probe {
            segment: segment.to_path_buf(),
            reason: "it has no media packets (a failed start or a header-only file)".into(),
        });
    }
    let mut silent = Vec::new();
    for line in &streams {
        let kind = field(line, "codec_type").unwrap_or_default();
        if kind != "video" && kind != "audio" {
            continue;
        }
        let index = field(line, "index").and_then(|i| i.parse::<usize>().ok());
        if index.is_some_and(|i| !seen.contains(&i)) {
            if kind == "audio" {
                silent.extend(index);
                continue;
            }
            return Err(JoinError::Probe {
                segment: segment.to_path_buf(),
                reason: format!(
                    "stream {} ({kind}) has no packets",
                    index.unwrap_or_default()
                ),
            });
        }
    }
    if end <= 0.0 {
        return Err(JoinError::Probe {
            segment: segment.to_path_buf(),
            reason: "its packets carry no duration".into(),
        });
    }
    Ok(SegmentProbe {
        streams,
        video_extradata,
        duration_secs: end,
        video_packets,
        silent,
    })
}

/// Why `other` cannot be copied after `first`, or `None` when they match.
fn mismatch(first: &SegmentProbe, other: &SegmentProbe) -> Option<String> {
    for (a, b) in first.streams.iter().zip(&other.streams) {
        // Without a packet ffprobe may not know the finer points of a sound track.
        let index = field(a, "index").and_then(|i| i.parse::<usize>().ok());
        let silent = index.is_some_and(|i| first.silent.contains(&i) || other.silent.contains(&i));
        let same = if silent {
            [
                "index",
                "codec_type",
                "codec_name",
                "sample_rate",
                "channels",
            ]
            .iter()
            .all(|key| field(a, key) == field(b, key))
        } else {
            a == b
        };
        if !same {
            return Some(format!("streams differ: expected `{a}`, found `{b}`"));
        }
    }
    if first.streams.len() != other.streams.len() {
        return Some(format!(
            "stream count differs: {} in the first segment, {} here",
            first.streams.len(),
            other.streams.len()
        ));
    }
    if first.video_extradata != other.video_extradata {
        return Some(
            "the video parameter sets (SPS/PPS) differ from the first segment".to_string(),
        );
    }
    None
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split('|')
        .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
}

fn first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(str::trim)
        .unwrap_or("ffprobe could not read the file")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn have_ffmpeg() -> bool {
        // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
        // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
        // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(have_ffmpeg_uncached)
    }

    fn have_ffmpeg_uncached() -> bool {
        Command::new("ffmpeg").arg("-version").output().is_ok()
            && Command::new("ffprobe").arg("-version").output().is_ok()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrous-join-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// One segment with the same settings a recording uses (H.264 + AAC in Matroska).
    fn segment(path: &Path, seconds: f32, codec: &str) {
        let ok = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine",
                "-t",
                &seconds.to_string(),
                "-c:v",
                codec,
                "-preset",
                "veryfast",
                "-c:a",
                "aac",
            ])
            .arg(path)
            .status()
            .unwrap()
            .success();
        assert!(ok, "could not create {}", path.display());
    }

    fn probe_frames(path: &Path) -> u64 {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_frames",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success(), "ffprobe failed: {:?}", out);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("nb_read_frames="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    fn probe_duration(path: &Path) -> f64 {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success(), "ffprobe failed: {:?}", out);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("duration="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0)
    }

    #[test]
    fn segments_are_the_base_then_the_recovered_files_in_order() {
        let dir = temp_dir("segments");
        let base = dir.join("2026-12-04 10-00-00.mkv");
        for name in [
            "2026-12-04 10-00-00.mkv",
            "2026-12-04 10-00-00 (recovered).mkv",
            "2026-12-04 10-00-00 (recovered 2).mkv",
            "2026-12-04 10-00-00 (recovered 10).mkv",
            "2026-12-04 10-00-00 (joined).mkv",
            "2026-12-04 11-00-00.mkv",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let names: Vec<String> = recording_segments(&base)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "2026-12-04 10-00-00.mkv",
                "2026-12-04 10-00-00 (recovered).mkv",
                "2026-12-04 10-00-00 (recovered 2).mkv",
                "2026-12-04 10-00-00 (recovered 10).mkv",
            ]
        );
        // The joined name never overwrites a file, including a previous join.
        assert_eq!(
            joined_recording_path(&base).file_name().unwrap(),
            "2026-12-04 10-00-00 (joined 2).mkv"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_segment_has_nothing_to_join() {
        let dir = temp_dir("one");
        let base = dir.join("rec.mkv");
        std::fs::write(&base, b"x").unwrap();
        let mut called = false;
        let joined = join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| called = true);
        assert!(matches!(joined, Ok(None)));
        assert!(!called);
        assert!(!joined_recording_path(&base).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The M3 end state: base + two recovered segments become one playable file, frame for frame.
    /// The originals are byte-identical afterwards.
    #[test]
    fn three_segments_join_into_one_file_with_the_same_frames_and_duration() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = temp_dir("three");
        let base = dir.join("rec.mkv");
        let recovered = dir.join("rec (recovered).mkv");
        let recovered2 = dir.join("rec (recovered 2).mkv");
        segment(&base, 1.5, "libx264");
        segment(&recovered, 1.5, "libx264");
        segment(&recovered2, 1.5, "libx264");
        let originals: Vec<Vec<u8>> = [&base, &recovered, &recovered2]
            .iter()
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        let frames: u64 = [&base, &recovered, &recovered2]
            .iter()
            .map(|p| probe_frames(p))
            .sum();
        let durations: f64 = [&base, &recovered, &recovered2]
            .iter()
            .map(|p| probe_duration(p))
            .sum();

        let mut last = 0u8;
        let outcome = join_recording_segments(Path::new("ffmpeg"), &base, &mut |pct| {
            assert!(pct >= last, "progress went backwards: {last} -> {pct}");
            last = pct;
        })
        .expect("join succeeds")
        .expect("three segments join");
        assert_eq!(outcome.output, dir.join("rec (joined).mkv"));
        assert_eq!(outcome.segments.len(), 3);
        assert_eq!(last, 100, "progress must finish at 100%");
        // E12: the outcome carries what the joined file is, so a stop report can describe it.
        assert_eq!(
            outcome.frames, frames,
            "the outcome counts every video packet"
        );
        assert_eq!(
            outcome.bytes,
            std::fs::metadata(&outcome.output).unwrap().len(),
            "the outcome's bytes are the joined file's size"
        );

        assert_eq!(probe_frames(&outcome.output), frames, "every frame is kept");
        let joined_duration = probe_duration(&outcome.output);
        let frame = 1.0 / 30.0;
        assert!(
            (joined_duration - durations).abs() <= frame + 0.001,
            "joined {joined_duration:.3} s vs segments {durations:.3} s"
        );
        for (path, before) in [(&base, 0), (&recovered, 1), (&recovered2, 2)] {
            assert_eq!(
                std::fs::read(path).unwrap(),
                originals[before],
                "{} was modified by the join",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A segment with another codec refuses the join, and the message names that segment. Nothing
    /// is written, so the originals stay the answer.
    /// A recording that died in its first seconds: its pictures are on disk, its sound was still on
    /// the way. Seen on CI on 2026-12-31, where it refused the whole join.
    #[test]
    fn a_piece_without_sound_yet_is_joined_and_stays_in_step() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = temp_dir("silent");
        let (whole, base) = (dir.join("whole.mkv"), dir.join("rec.mkv"));
        let recovered = dir.join("rec (recovered).mkv");
        segment(&whole, 1.5, "libx264");
        segment(&recovered, 1.5, "libx264");
        let drop_sound = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&whole)
            .args(["-map", "0", "-c", "copy", "-bsf:a", "noise=drop=1"])
            .arg(&base)
            .status()
            .unwrap();
        assert!(drop_sound.success());
        let first = probe_segment(Path::new("ffprobe"), &base).expect("a silent piece is fine");
        assert_eq!(first.silent.len(), 1, "its sound track is there, and empty");

        let joined = join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| {})
            .expect("the join")
            .expect("two pieces");
        assert_eq!(
            probe_frames(&joined.output),
            probe_frames(&base) + probe_frames(&recovered),
            "every picture is kept"
        );
        let sound = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "a", "-show_entries"])
            .args(["packet=pts_time", "-of", "csv=p=0"])
            .arg(&joined.output)
            .output()
            .unwrap();
        let sound = String::from_utf8_lossy(&sound.stdout).into_owned();
        let starts: f64 = sound
            .lines()
            .next()
            .and_then(|l| l.trim_end_matches(',').trim().parse().ok())
            .expect("the second piece's sound");
        assert!(
            (starts - first.duration_secs).abs() < 0.1,
            "sound starts at {starts}, the second piece at {}",
            first.duration_secs
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mismatched_codec_refuses_and_names_the_segment() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = temp_dir("mismatch");
        let base = dir.join("rec.mkv");
        let recovered = dir.join("rec (recovered).mkv");
        segment(&base, 1.0, "libx264");
        segment(&recovered, 1.0, "libx265");
        let error = join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| {})
            .expect_err("a codec change must refuse");
        let message = error.to_string();
        assert!(
            message.contains(&recovered.display().to_string()),
            "the message must name the segment: {message}"
        );
        assert!(
            message.contains("codec_name") || message.contains("parameter sets"),
            "the message must say why: {message}"
        );
        assert!(!dir.join("rec (joined).mkv").exists());
        assert!(base.is_file() && recovered.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A corrupt (here: not a media file) segment refuses the join; the originals survive and the
    /// error names the file and the probe reason.
    #[test]
    fn a_corrupt_segment_refuses_and_leaves_the_originals() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = temp_dir("corrupt");
        let base = dir.join("rec.mkv");
        let recovered = dir.join("rec (recovered).mkv");
        segment(&base, 1.0, "libx264");
        std::fs::write(&recovered, b"this is not a video").unwrap();
        let before = std::fs::read(&base).unwrap();
        let error = join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| {})
            .expect_err("a corrupt segment must refuse");
        let message = error.to_string();
        assert!(
            message.contains(&recovered.display().to_string()),
            "the message must name the corrupt segment: {message}"
        );
        assert_eq!(std::fs::read(&base).unwrap(), before);
        assert_eq!(std::fs::read(&recovered).unwrap(), b"this is not a video");
        assert!(!dir.join("rec (joined).mkv").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A hard-killed segment (no finalise) still joins when it has packets; its wrong declared
    /// duration is replaced by the measured packet end, so the next segment follows immediately.
    #[cfg(windows)]
    #[test]
    fn a_killed_segment_joins_without_a_gap() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = temp_dir("killed");
        let base = dir.join("rec.mkv");
        let recovered = dir.join("rec (recovered).mkv");
        segment(&base, 1.0, "libx264");
        // A real-time encode, killed mid-write: Matroska has no cues and a bogus declared duration,
        // exactly like the failed segment M3 leaves behind. Seven seconds guarantee a flushed
        // cluster (the first one is written at ~5 s).
        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine",
                "-t",
                "600",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-flush_packets",
                "1",
                "-c:a",
                "aac",
            ])
            .arg(&recovered)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(7));
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/F"])
            .output();
        let _ = child.wait();
        assert!(
            probe_frames(&recovered) > 0,
            "the killed segment must have flushed media"
        );
        // Sanity: the declared container duration is not the real one (that is why the list carries
        // an explicit duration).
        let declared = probe_duration(&recovered);
        let outcome = join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| {})
            .expect("a readable killed segment joins")
            .expect("two segments join");
        let joined = probe_duration(&outcome.output);
        assert!(
            joined < 20.0,
            "the killed segment's declared duration ({declared:.1} s) leaked into the join \
             ({joined:.3} s)"
        );
        assert_eq!(
            probe_frames(&outcome.output),
            probe_frames(&base) + probe_frames(&recovered)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
