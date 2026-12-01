//! Finding out which encoders actually work on this PC.
//!
//! FFmpeg builds list NVENC/QSV/AMF even when the hardware is absent, so
//! every listed encoder gets a tiny real test encode before it's offered.
//! That is around twenty short FFmpeg processes, so the result is cached in
//! the config folder and reused until FFmpeg or the graphics card changes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;

use crate::catalog::{EncoderInfo, ENCODERS};
use crate::ffmpeg;

#[derive(Clone, Debug)]
pub struct ProbeResult {
    pub ffmpeg_version: String,
    /// Encoders that passed a test encode, in catalog order.
    pub working: Vec<&'static EncoderInfo>,
    /// Encoders FFmpeg lists but which failed the test (e.g. no GPU), with reason.
    pub failed: Vec<(&'static EncoderInfo, String)>,
    pub audio: AudioSupport,
}

#[derive(Clone, Debug, Default)]
pub struct AudioSupport {
    pub opus: bool,
    pub flac: bool,
}

/// Parses `ffmpeg -encoders` output into a set of encoder names.
pub fn parse_encoder_list(text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut in_table = false;
    for line in text.lines() {
        if line.trim_start().starts_with("------") {
            in_table = true;
            continue;
        }
        if !in_table {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(flags), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if flags.len() == 6 {
            names.insert(name.to_string());
        }
    }
    names
}

fn test_encode(ffmpeg_path: &Path, enc: &EncoderInfo) -> Result<(), String> {
    let pix_fmt = if enc.vendor.is_hardware() {
        "nv12"
    } else {
        "yuv420p"
    };
    let mut cmd = ffmpeg::command_background(ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    let hw = crate::args::hw_upload(enc.name);
    if let Some((global, _)) = &hw {
        cmd.args(global);
    }
    cmd.args(["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=0.2"]);
    match &hw {
        Some((_, upload)) => cmd.args(["-vf", &format!("format={pix_fmt},{upload}")]),
        None => cmd.args(["-pix_fmt", pix_fmt]),
    };
    let out = cmd
        .args(["-c:v", enc.name, "-frames:v", "5", "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err
            .lines()
            .last()
            .unwrap_or("encoder failed")
            .trim()
            .to_string())
    }
}

/// Lists and test-encodes everything in the catalog. Takes a second or two;
/// run it off the UI thread. This always probes; [`probe_cached`] is the
/// version the app uses.
pub fn probe(ffmpeg_path: &Path) -> anyhow::Result<ProbeResult> {
    let ffmpeg_version = ffmpeg::version(ffmpeg_path)?;
    let out = ffmpeg::command_background(ffmpeg_path)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()?;
    let listed = parse_encoder_list(&String::from_utf8_lossy(&out.stdout));

    let candidates: Vec<&'static EncoderInfo> = ENCODERS
        .iter()
        .filter(|e| listed.contains(e.name))
        .collect();

    // Hardware sessions are limited on consumer GPUs, so run tests per vendor
    // in parallel but encoders of the same vendor sequentially.
    let mut by_vendor: Vec<Vec<&'static EncoderInfo>> = Vec::new();
    for enc in &candidates {
        match by_vendor.iter_mut().find(|g| g[0].vendor == enc.vendor) {
            Some(g) => g.push(enc),
            None => by_vendor.push(vec![enc]),
        }
    }
    let results: Vec<(&'static EncoderInfo, Result<(), String>)> = thread::scope(|s| {
        let handles: Vec<_> = by_vendor
            .into_iter()
            .map(|group| {
                s.spawn(move || {
                    group
                        .into_iter()
                        .map(|e| (e, test_encode(ffmpeg_path, e)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    let mut working = Vec::new();
    let mut failed = Vec::new();
    for enc in ENCODERS {
        if let Some((_, r)) = results.iter().find(|(e, _)| e.name == enc.name) {
            match r {
                Ok(()) => working.push(enc),
                Err(why) => failed.push((enc, why.clone())),
            }
        }
    }

    Ok(ProbeResult {
        ffmpeg_version,
        working,
        failed,
        audio: AudioSupport {
            opus: listed.contains("libopus"),
            flac: listed.contains("flac"),
        },
    })
}

/// [`probe`], with the result cached in the config folder.
///
/// A cache hit needs no FFmpeg process at all. The key covers the FFmpeg
/// executable (resolved path, size and modification time) and the graphics
/// adapters' names, so a new FFmpeg build, a replaced binary or a different
/// GPU re-probes automatically. `force` is for the Re-scan button in Settings,
/// which must ignore a valid cache.
pub fn probe_cached(ffmpeg_path: &Path, force: bool) -> anyhow::Result<ProbeResult> {
    let key = CacheKey::new(ffmpeg_path);
    if !force {
        if let Some(cached) = load_cached(&key) {
            return Ok(cached);
        }
    }
    let result = probe(ffmpeg_path)?;
    // A read-only or missing config folder must never break recording.
    let _ = save_cached(&key, &result);
    Ok(result)
}

/// The schema version of `encoder-probe.cache`. Bump it whenever the format
/// changes; an old file is then treated as a miss instead of misread.
pub const CACHE_SCHEMA: u32 = 1;
const CACHE_FILE: &str = "encoder-probe.cache";

/// What a cached probe is valid for: this FFmpeg binary and this graphics
/// hardware. `size` and `mtime_ns` are 0 when the path cannot be resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheKey {
    pub schema: u32,
    pub ffmpeg: String,
    pub size: u64,
    pub mtime_ns: u128,
    pub gpu: String,
}

impl CacheKey {
    /// Builds the key for `ffmpeg_path` on the current PC. Resolves a bare
    /// `ffmpeg.exe` through `PATH` first, so its real mtime is used and a PATH
    /// FFmpeg upgrade invalidates the cache too.
    pub fn new(ffmpeg_path: &Path) -> Self {
        let resolved = resolve(ffmpeg_path);
        let meta = std::fs::metadata(&resolved).ok();
        Self {
            schema: CACHE_SCHEMA,
            ffmpeg: resolved.display().to_string(),
            size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
            mtime_ns: meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            gpu: gpu_name(),
        }
    }
}

fn resolve(path: &Path) -> PathBuf {
    if path.is_file() || path.components().count() != 1 {
        return path.to_path_buf();
    }
    if let Some(dirs) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&dirs) {
            let candidate = dir.join(path);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    path.to_path_buf()
}

fn cache_file() -> PathBuf {
    ferrous_core::paths::config_dir().join(CACHE_FILE)
}

fn load_cached(expected: &CacheKey) -> Option<ProbeResult> {
    let text = std::fs::read_to_string(cache_file()).ok()?;
    let (key, result) = decode_cache(&text)?;
    (key == *expected).then_some(result)
}

fn save_cached(key: &CacheKey, result: &ProbeResult) -> std::io::Result<()> {
    let text = encode_cache(key, result);
    ferrous_core::paths::write_atomic(&cache_file(), text, None)
}

/// Serializes a key and probe result. The format is a versioned, tab-separated
/// text file rather than JSON because this crate has no serialization
/// dependency; only FFmpeg and Ferrous read it, and decoding is strict: an
/// unknown tag or encoder name is a cache miss, never a wrong result.
fn encode_cache(key: &CacheKey, result: &ProbeResult) -> String {
    let mut out = String::new();
    out.push_str(&format!("ferrous-encoder-probe\t{}\n", key.schema));
    out.push_str(&format!("ffmpeg\t{}\n", escape(&key.ffmpeg)));
    out.push_str(&format!("size\t{}\n", key.size));
    out.push_str(&format!("mtime\t{}\n", key.mtime_ns));
    out.push_str(&format!("gpu\t{}\n", escape(&key.gpu)));
    out.push_str(&format!("version\t{}\n", escape(&result.ffmpeg_version)));
    out.push_str(&format!(
        "audio\t{}\t{}\n",
        u8::from(result.audio.opus),
        u8::from(result.audio.flac)
    ));
    for enc in &result.working {
        out.push_str(&format!("ok\t{}\n", enc.name));
    }
    for (enc, why) in &result.failed {
        out.push_str(&format!("fail\t{}\t{}\n", enc.name, escape(why)));
    }
    out
}

fn decode_cache(text: &str) -> Option<(CacheKey, ProbeResult)> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next()?.split('\t').collect();
    if header.len() != 2
        || header[0] != "ferrous-encoder-probe"
        || header[1].parse::<u32>().ok() != Some(CACHE_SCHEMA)
    {
        return None;
    }
    let ffmpeg = unescape(field(lines.next()?, "ffmpeg")?);
    let size = field(lines.next()?, "size")?.parse().ok()?;
    let mtime_ns = field(lines.next()?, "mtime")?.parse().ok()?;
    let gpu = unescape(field(lines.next()?, "gpu")?);
    let key = CacheKey {
        schema: CACHE_SCHEMA,
        ffmpeg,
        size,
        mtime_ns,
        gpu,
    };

    let ffmpeg_version = unescape(field(lines.next()?, "version")?);
    let audio: Vec<&str> = lines.next()?.split('\t').collect();
    if audio.first() != Some(&"audio") || audio.len() != 3 {
        return None;
    }
    let audio = AudioSupport {
        opus: audio[1] == "1",
        flac: audio[2] == "1",
    };

    let mut working = Vec::new();
    let mut failed = Vec::new();
    for line in lines {
        if let Some(name) = line.strip_prefix("ok\t") {
            working.push(crate::catalog::find(name)?);
        } else if let Some(rest) = line.strip_prefix("fail\t") {
            let (name, why) = rest.split_once('\t')?;
            failed.push((crate::catalog::find(name)?, unescape(why)));
        } else {
            // A partial or newer file: probe again rather than trust it.
            return None;
        }
    }
    Some((
        key,
        ProbeResult {
            ffmpeg_version,
            working,
            failed,
            audio,
        },
    ))
}

fn field<'a>(line: &'a str, tag: &str) -> Option<&'a str> {
    line.strip_prefix(tag)?.strip_prefix('\t')
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The display adapters' names from the display class registry key, e.g.
/// `NVIDIA GeForce RTX 4090; Intel(R) UHD Graphics 770`. Encoders belong to a
/// GPU, so a cache filled on one card must not be reused after a swap.
/// Failures return a stable placeholder and simply mean the key is less precise.
#[cfg(windows)]
fn gpu_name() -> String {
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;

    let mut names: Vec<String> = Vec::new();
    for index in 0..16 {
        let subkey = format!(
            "SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{index:04}"
        );
        let subkey: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let value: Vec<u16> = "DriverDesc\0".encode_utf16().collect();
        let mut buf = [0u16; 512];
        let mut bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
        // SAFETY: both strings are NUL-terminated and the output buffer and its
        // byte count describe the same allocation. The call only writes into
        // `buf` up to `bytes`.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != 0 {
            continue;
        }
        let len = (bytes as usize / std::mem::size_of::<u16>())
            .saturating_sub(1)
            .min(buf.len());
        let name = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
    names.sort();
    if names.is_empty() {
        "unknown-gpu".to_string()
    } else {
        names.join("; ")
    }
}

#[cfg(not(windows))]
fn gpu_name() -> String {
    "unknown-gpu".to_string()
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn RegGetValueW(
        hkey: isize,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        ty: *mut u32,
        data: *mut u8,
        data_size: *mut u32,
    ) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_result() -> ProbeResult {
        ProbeResult {
            ffmpeg_version: "ffmpeg version 7.1-full_build".to_string(),
            working: vec![
                crate::catalog::find("h264_nvenc").unwrap(),
                crate::catalog::find("libx264").unwrap(),
            ],
            failed: vec![(
                crate::catalog::find("h264_amf").unwrap(),
                "Cannot load amfrt64.dll\n\tmissing".to_string(),
            )],
            audio: AudioSupport {
                opus: true,
                flac: false,
            },
        }
    }

    #[test]
    fn parses_encoder_table() {
        let text = "Encoders:\n V..... = Video\n ------\n V....D libx264              libx264 H.264\n V....D h264_nvenc           NVIDIA NVENC\n A....D aac                  AAC\n";
        let set = parse_encoder_list(text);
        assert!(set.contains("libx264"));
        assert!(set.contains("h264_nvenc"));
        assert!(set.contains("aac"));
        assert!(!set.contains("V....."));
    }

    #[test]
    fn cache_key_round_trips_through_the_file_format() {
        let key = CacheKey {
            schema: CACHE_SCHEMA,
            ffmpeg: "C:\\Program Files\\Ferrous\\ffmpeg.exe".to_string(),
            size: 78_123_456,
            mtime_ns: 1_767_225_600_123_456_789,
            gpu: "NVIDIA GeForce RTX 4090; Intel(R) UHD Graphics 770".to_string(),
        };
        let result = demo_result();
        let text = encode_cache(&key, &result);
        let (decoded_key, decoded) = decode_cache(&text).expect("cache file must decode");
        assert_eq!(key, decoded_key);
        assert_eq!(
            decoded.ffmpeg_version,
            "ffmpeg version 7.1-full_build".to_string()
        );
        let working: Vec<_> = decoded.working.iter().map(|e| e.name).collect();
        assert_eq!(working, ["h264_nvenc", "libx264"]);
        assert_eq!(decoded.failed.len(), 1);
        assert_eq!(decoded.failed[0].0.name, "h264_amf");
        assert_eq!(decoded.failed[0].1, "Cannot load amfrt64.dll\n\tmissing");
        assert!(decoded.audio.opus && !decoded.audio.flac);
    }

    #[test]
    fn a_different_ffmpeg_mtime_is_a_cache_miss() {
        let key = CacheKey {
            schema: CACHE_SCHEMA,
            ffmpeg: "ffmpeg.exe".to_string(),
            size: 1,
            mtime_ns: 10,
            gpu: "GPU A".to_string(),
        };
        let text = encode_cache(&key, &demo_result());
        let (decoded, _) = decode_cache(&text).unwrap();
        assert_eq!(key, decoded);

        let after_upgrade = CacheKey {
            mtime_ns: 11,
            ..key.clone()
        };
        assert_ne!(after_upgrade, decoded);
        let other_gpu = CacheKey {
            gpu: "GPU B".to_string(),
            ..key
        };
        assert_ne!(other_gpu, decoded);
    }

    #[test]
    fn an_old_schema_or_unknown_encoder_is_rejected() {
        let key = CacheKey {
            schema: CACHE_SCHEMA,
            ffmpeg: "ffmpeg.exe".to_string(),
            size: 1,
            mtime_ns: 1,
            gpu: "GPU".to_string(),
        };
        let text = encode_cache(&key, &demo_result());

        let old = text.replacen("ferrous-encoder-probe\t1", "ferrous-encoder-probe\t0", 1);
        assert!(decode_cache(&old).is_none(), "a newer schema must miss");

        let renamed = text.replace("ok\tlibx264", "ok\tremoved_encoder");
        assert!(decode_cache(&renamed).is_none(), "unknown names must miss");

        let truncated = text.lines().take(5).collect::<Vec<_>>().join("\n");
        assert!(
            decode_cache(&truncated).is_none(),
            "partial files must miss"
        );
    }

    #[test]
    fn escaping_keeps_reasons_on_one_line() {
        let s = "a\\b\nc\rd\te";
        let escaped = escape(s);
        assert!(!escaped.contains('\n') && !escaped.contains('\r') && !escaped.contains('\t'));
        assert_eq!(unescape(&escaped), s);
    }
}
