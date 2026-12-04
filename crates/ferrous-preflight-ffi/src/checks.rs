//! The checks. Each returns a [`Check`]; none of them changes anything on the machine except
//! creating the recording folder (safe and idempotent). The `fix` of a check is text for a button,
//! and `fix_action` says which button.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::config::{Config, CHECK_IDS};
use crate::locate;
use crate::proc::{self, RunError};

/// Hard limit for every external command.
pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Time allowed to resolve a host and connect to it.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// The whole run is bounded to this.
pub(crate) const RUN_BUDGET: Duration = Duration::from_secs(10);
/// Free space under this is a failure.
pub(crate) const MIN_FREE_BYTES: u64 = 1_000_000_000;
/// Free space for less than this much recording is a warning.
pub(crate) const MIN_RECORD_HOURS: f64 = 0.5;
/// Audio bitrate assumed when estimating recording time.
pub(crate) const AUDIO_KBPS: u32 = 160;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
    pub(crate) fn code(self) -> i32 {
        self as i32
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Check {
    pub id: &'static str,
    pub label: &'static str,
    pub status: Status,
    pub detail: String,
    pub fix: Option<String>,
    pub fix_action: Option<Value>,
    pub data: Value,
}

impl Check {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "id": self.id, "label": self.label, "status": self.status.as_str(),
            "detail": self.detail, "fix": self.fix, "fix_action": self.fix_action,
            "data": self.data,
        })
    }
}

fn label(id: &str) -> &'static str {
    match id {
        "ffmpeg" => "FFmpeg",
        "encoders" => "Video and audio encoders",
        "ingest" => "Streaming server",
        "disk" => "Recording folder",
        _ => "OBS plugin host",
    }
}

fn open_settings(tab: &str) -> Option<Value> {
    Some(json!({ "action": "open_settings", "tab": tab }))
}

/// Everything a run needs from its surroundings; tests substitute the pieces.
pub(crate) struct Ctx {
    pub cfg: Config,
    pub cancel: Arc<AtomicBool>,
    pub deadline: Instant,
    pub exe_dir: Option<PathBuf>,
    pub path_var: Option<OsString>,
    /// `FERROUS_OBS_HOST`, as `ferrous_obs::host_path` honours it.
    pub obs_host_override: Option<PathBuf>,
}

impl Ctx {
    pub(crate) fn from_env(cfg: Config, cancel: Arc<AtomicBool>) -> Self {
        Self {
            cfg,
            cancel,
            deadline: Instant::now() + RUN_BUDGET,
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(Path::to_path_buf)),
            path_var: std::env::var_os("PATH"),
            obs_host_override: std::env::var_os("FERROUS_OBS_HOST").map(PathBuf::from),
        }
    }

    fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(SeqCst)
    }

    /// Runs a command within both its own limit and what is left of the run budget.
    fn run(&self, program: &Path, args: &[&str]) -> Result<proc::Captured, RunError> {
        let t = COMMAND_TIMEOUT.min(self.remaining());
        if t.is_zero() {
            return Err(RunError::Timeout);
        }
        proc::run(program, args, t, &self.cancel)
    }
}

fn cancelled_check(id: &'static str) -> Check {
    Check {
        id,
        label: label(id),
        status: Status::Warn,
        detail: "Cancelled before this check finished.".into(),
        fix: None,
        fix_action: None,
        data: json!({ "cancelled": true }),
    }
}

fn clean_line(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    line.chars().filter(|c| !c.is_control()).take(max).collect()
}

// ---------------------------------------------------------------- ffmpeg / encoders

const FFMPEG_FIX: &str = "Install FFmpeg or set its path in Settings.";

fn ffmpeg_fix_action() -> Option<Value> {
    // The shell opens the file picker and stores the result in Settings → Advanced.
    Some(json!({ "action": "browse_file", "setting": "ffmpeg_path", "tab": "advanced" }))
}

/// `ffmpeg version 6.1.1-full_build ...` -> `6.1.1-full_build`.
pub(crate) fn parse_version(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l.trim().strip_prefix("ffmpeg version ")?;
        let v = rest.split_whitespace().next()?;
        Some(v.chars().filter(|c| !c.is_control()).take(80).collect())
    })
}

/// The encoder names in `ffmpeg -encoders` output.
pub(crate) fn parse_encoders(text: &str) -> HashSet<String> {
    let has_rule = text.lines().any(|l| l.trim_start().starts_with("---"));
    let mut seen_rule = !has_rule;
    let mut out = HashSet::new();
    for l in text.lines() {
        if !seen_rule {
            seen_rule = l.trim_start().starts_with("---");
            continue;
        }
        let mut it = l.split_whitespace();
        let (Some(flags), Some(name)) = (it.next(), it.next()) else {
            continue;
        };
        let flag_ok = flags.len() == 6 && flags.chars().all(|c| "VASFXBD.".contains(c));
        if flag_ok {
            out.insert(name.to_string());
        }
    }
    out
}

fn ffmpeg_failure(id: &'static str, loc: &locate::Located, detail: String) -> Check {
    Check {
        id,
        label: label(id),
        status: Status::Fail,
        detail,
        fix: Some(FFMPEG_FIX.into()),
        fix_action: ffmpeg_fix_action(),
        data: json!({ "searched": loc.searched }),
    }
}

fn run_failure(id: &'static str, loc: &locate::Located, path: &Path, e: RunError) -> Check {
    let detail = match e {
        RunError::Spawn(m) => format!("FFmpeg at {} could not be started: {m}", path.display()),
        RunError::Timeout => format!(
            "FFmpeg at {} did not answer in time and was stopped.",
            path.display()
        ),
        RunError::Cancelled => return cancelled_check(id),
    };
    ffmpeg_failure(id, loc, detail)
}

fn locate_ffmpeg(ctx: &Ctx) -> locate::Located {
    locate::locate(
        &ctx.cfg.ffmpeg_path,
        ctx.exe_dir.as_deref(),
        ctx.path_var.as_deref(),
    )
}

fn check_ffmpeg(ctx: &Ctx) -> Check {
    let id = "ffmpeg";
    let loc = locate_ffmpeg(ctx);
    let Some(found) = loc.found.clone() else {
        let mut d = "FFmpeg was not found: not in Settings, next to Ferrous Studio, or on PATH."
            .to_string();
        if let Some(n) = &loc.note {
            d = format!("{n} {d}");
        }
        return ffmpeg_failure(id, &loc, d);
    };
    let out = match ctx.run(&found.path, &["-hide_banner", "-version"]) {
        Ok(o) => o,
        Err(e) => return run_failure(id, &loc, &found.path, e),
    };
    let first = clean_line(&out.stdout, 200);
    if out.code != Some(0) {
        let why = clean_line(&out.stderr, 160);
        return ffmpeg_failure(
            id,
            &loc,
            format!(
                "FFmpeg at {} stopped with {}{}",
                found.path.display(),
                out.code
                    .map_or("a signal".to_string(), |c| format!("exit code {c}")),
                if why.is_empty() {
                    String::new()
                } else {
                    format!(": {why}")
                }
            ),
        );
    }
    let version = parse_version(&out.stdout);
    let data = json!({
        "path": found.path.display().to_string(), "source": found.source,
        "version": version, "first_line": first, "searched": loc.searched,
    });
    let (status, mut detail, fix, fix_action) = match (&version, &loc.note) {
        (None, _) => (
            Status::Warn,
            format!(
                "{} ran but did not identify itself as FFmpeg.",
                found.path.display()
            ),
            Some(FFMPEG_FIX.to_string()),
            ffmpeg_fix_action(),
        ),
        (Some(_), Some(_)) => (
            Status::Warn,
            String::new(),
            Some("Clear or correct the FFmpeg path in Settings.".to_string()),
            ffmpeg_fix_action(),
        ),
        (Some(v), None) => (
            Status::Ok,
            format!("FFmpeg {v} at {}", found.path.display()),
            None,
            None,
        ),
    };
    if let (Some(v), Some(n)) = (&version, &loc.note) {
        detail = format!("{n} Using FFmpeg {v} at {}.", found.path.display());
    }
    Check {
        id,
        label: label(id),
        status,
        detail,
        fix,
        fix_action,
        data,
    }
}

fn check_encoders(ctx: &Ctx) -> Check {
    let id = "encoders";
    let loc = locate_ffmpeg(ctx);
    let Some(found) = loc.found.clone() else {
        return Check {
            id,
            label: label(id),
            status: Status::Warn,
            detail: "Encoders can't be listed until FFmpeg is found.".into(),
            fix: Some(FFMPEG_FIX.into()),
            fix_action: ffmpeg_fix_action(),
            data: json!({ "skipped": true }),
        };
    };
    let out = match ctx.run(&found.path, &["-hide_banner", "-encoders"]) {
        Ok(o) => o,
        Err(e) => return run_failure(id, &loc, &found.path, e),
    };
    if out.code != Some(0) {
        let why = clean_line(&out.stderr, 160);
        return ffmpeg_failure(
            id,
            &loc,
            format!(
                "FFmpeg could not list its encoders (exit code {}){}",
                out.code.map_or("signal".to_string(), |c| c.to_string()),
                if why.is_empty() {
                    String::new()
                } else {
                    format!(": {why}")
                }
            ),
        );
    }
    let set = parse_encoders(&out.stdout);
    let has = |n: &str| set.contains(n);
    let (x264, aac) = (has("libx264"), has("aac"));
    let nv = [has("h264_nvenc"), has("hevc_nvenc"), has("av1_nvenc")];
    let data = json!({
        "path": found.path.display().to_string(),
        "encoders": {
            "libx264": x264, "aac": aac,
            "h264_nvenc": nv[0], "hevc_nvenc": nv[1], "av1_nvenc": nv[2],
        },
        "count": set.len(),
        "video": { "width": ctx.cfg.width, "height": ctx.cfg.height, "fps": ctx.cfg.fps },
    });
    let mut missing: Vec<&str> = Vec::new();
    if !x264 {
        missing.push("libx264");
    }
    if !aac {
        missing.push("aac");
    }
    if !missing.is_empty() {
        return Check {
            id,
            label: label(id),
            status: Status::Fail,
            detail: format!(
                "This FFmpeg build has no {} encoder, which recording and streaming need.",
                missing.join(" or ")
            ),
            fix: Some(
                "Install a full FFmpeg build (with libx264 and AAC), or point Settings at one."
                    .into(),
            ),
            fix_action: ffmpeg_fix_action(),
            data,
        };
    }
    let big = ctx.cfg.width > 4096 || ctx.cfg.height > 4096;
    let mut notes: Vec<String> = Vec::new();
    let mut status = Status::Ok;
    if !nv[0] {
        status = Status::Warn;
        notes.push(
            "This FFmpeg has no h264_nvenc, so GPU (NVENC) encoding is unavailable and the CPU encoder (libx264) will be used.".into(),
        );
    } else {
        notes.push(
            "NVENC encoders are built in; whether the graphics card can use them is tested when you start.".into(),
        );
    }
    let mut extra: Vec<&str> = Vec::new();
    if !nv[1] {
        extra.push("hevc_nvenc");
    }
    if !nv[2] {
        extra.push("av1_nvenc");
    }
    if !extra.is_empty() && nv[0] {
        notes.push(format!("Not available: {}.", extra.join(", ")));
    }
    if big && nv[0] {
        status = status.max(Status::Warn);
        notes.push(format!(
            "{}x{} is beyond what H.264 hardware encoders accept (4096 pixels per side); use HEVC or reduce the size.",
            ctx.cfg.width, ctx.cfg.height
        ));
    }
    let mut detail = "libx264 and aac are available. ".to_string();
    detail.push_str(&notes.join(" "));
    let fix = (status != Status::Ok).then(|| {
        if big && nv[0] {
            "Lower the video size in Settings → Video.".to_string()
        } else {
            "For GPU encoding, use an FFmpeg build with NVENC and an NVIDIA graphics card."
                .to_string()
        }
    });
    Check {
        id,
        label: label(id),
        status,
        detail,
        fix,
        fix_action: if status == Status::Ok {
            None
        } else if big && nv[0] {
            open_settings("video")
        } else {
            ffmpeg_fix_action()
        },
        data,
    }
}

// ---------------------------------------------------------------- ingest

#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) struct Target {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

/// Parses the server URL for scheme, host and port only. The path, query and credentials, where a
/// stream key lives, are dropped here and never leave this function. Errors are fixed texts that
/// do not repeat the input.
pub(crate) fn parse_server(url: &str) -> Result<Target, &'static str> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or("The server address needs a scheme such as rtmp://.")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "rtmp" => 1935,
        "rtmps" => 443,
        "srt" => 9000,
        "http" => 80,
        "https" => 443,
        _ => return Err(
            "The server address must start with rtmp://, rtmps://, srt://, http:// or https://.",
        ),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(r) = hostport.strip_prefix('[') {
        let (h, after) = r
            .split_once(']')
            .ok_or("The server address has an unclosed [ ].")?;
        let port = match after {
            "" => None,
            a => Some(
                a.strip_prefix(':')
                    .ok_or("The server address has text after the ] .")?,
            ),
        };
        (h, port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    let port = match port {
        None => default_port,
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or("The server port must be a number from 1 to 65535.")?,
    };
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_' | ':' | '%'));
    if !host_ok {
        return Err("The server address has no valid host name.");
    }
    Ok(Target {
        scheme,
        host: host.to_string(),
        port,
    })
}

#[derive(Debug)]
enum Probe {
    Connected { ms: u128, resolved: Vec<String> },
    Dns(String),
    Refused { resolved: Vec<String> },
    Timeout { phase: &'static str },
    Other { kind: String, resolved: Vec<String> },
    Cancelled,
}

const PHASE_DNS: u8 = 0;
const PHASE_CONNECT: u8 = 1;

/// Resolves and connects on a helper thread so the caller can enforce its own deadline and honour
/// cancel. A resolver that never answers leaves the helper behind until the OS gives up; it holds
/// nothing the run needs.
fn probe(host: &str, port: u16, resolve_only: bool, limit: Duration, cancel: &AtomicBool) -> Probe {
    let (tx, rx) = mpsc::channel::<Probe>();
    let phase = Arc::new(AtomicU8::new(PHASE_DNS));
    let (h, ph) = (host.to_string(), phase.clone());
    let start = Instant::now();
    std::thread::spawn(move || {
        let addrs: Vec<SocketAddr> = match (h.as_str(), port).to_socket_addrs() {
            Ok(a) => a.take(4).collect(),
            Err(e) => {
                let _ = tx.send(Probe::Dns(e.kind().to_string()));
                return;
            }
        };
        if addrs.is_empty() {
            let _ = tx.send(Probe::Dns("no addresses".into()));
            return;
        }
        let resolved: Vec<String> = addrs.iter().map(|a| a.ip().to_string()).collect();
        if resolve_only {
            let _ = tx.send(Probe::Connected { ms: 0, resolved });
            return;
        }
        ph.store(PHASE_CONNECT, SeqCst);
        let mut last: Option<std::io::Error> = None;
        for a in addrs {
            let left = limit.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            let t = Instant::now();
            match TcpStream::connect_timeout(&a, left) {
                Ok(s) => {
                    // Connected: close without sending anything.
                    drop(s);
                    let _ = tx.send(Probe::Connected {
                        ms: t.elapsed().as_millis(),
                        resolved,
                    });
                    return;
                }
                Err(e) => last = Some(e),
            }
        }
        let r = match last {
            Some(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                Probe::Refused { resolved }
            }
            Some(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                Probe::Timeout { phase: "connect" }
            }
            Some(e) => Probe::Other {
                kind: format!("{:?}", e.kind()),
                resolved,
            },
            None => Probe::Timeout { phase: "connect" },
        };
        let _ = tx.send(r);
    });
    loop {
        if cancel.load(SeqCst) {
            return Probe::Cancelled;
        }
        let left = limit.saturating_sub(start.elapsed());
        if left.is_zero() {
            let p = if phase.load(SeqCst) == PHASE_DNS {
                "dns"
            } else {
                "connect"
            };
            return Probe::Timeout { phase: p };
        }
        match rx.recv_timeout(left.min(Duration::from_millis(25))) {
            Ok(p) => return p,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Probe::Other {
                    kind: "worker ended".into(),
                    resolved: vec![],
                }
            }
        }
    }
}

fn check_ingest(ctx: &Ctx) -> Check {
    let id = "ingest";
    let fix_text = "Check the server address and your internet connection in Settings → Stream.";
    let bad = |detail: String, data: Value, fix: &str| Check {
        id,
        label: label(id),
        status: Status::Fail,
        detail,
        fix: Some(fix.into()),
        fix_action: open_settings("stream"),
        data,
    };
    let target = match parse_server(&ctx.cfg.server) {
        Ok(t) => t,
        Err(m) => {
            return bad(
                m.to_string(),
                json!({ "reason": "bad_url" }),
                "Fix the server address in Settings → Stream.",
            )
        }
    };
    let limit = CONNECT_TIMEOUT.min(ctx.remaining());
    // SRT runs over UDP: a TCP connection to its port proves nothing, so only the name is resolved.
    let udp = target.scheme == "srt";
    let base = json!({
        "scheme": target.scheme, "host": target.host, "port": target.port,
        "protocol": if udp { "udp" } else { "tcp" },
    });
    let with = |extra: Value| {
        let mut m = base.as_object().cloned().unwrap_or_default();
        if let Some(e) = extra.as_object() {
            m.extend(e.clone());
        }
        Value::Object(m)
    };
    let where_ = format!("{}:{}", target.host, target.port);
    match probe(&target.host, target.port, udp, limit, &ctx.cancel) {
        Probe::Cancelled => cancelled_check(id),
        Probe::Connected { resolved, ms, .. } if udp => Check {
            id,
            label: label(id),
            status: Status::Ok,
            detail: format!(
                "{} resolves. SRT uses UDP, so the connection itself can only be tested when you go live.",
                target.host
            ),
            fix: None,
            fix_action: None,
            data: with(json!({ "reason": "ok", "verified": "dns_only", "resolved": resolved, "connect_ms": ms })),
        },
        Probe::Connected { resolved, ms, .. } => Check {
            id,
            label: label(id),
            status: Status::Ok,
            detail: format!("Connected to {where_} in {ms} ms."),
            fix: None,
            fix_action: None,
            data: with(json!({ "reason": "ok", "verified": "tcp", "resolved": resolved, "connect_ms": ms })),
        },
        Probe::Dns(kind) => bad(
            format!("The name {} could not be found. Check the spelling and your internet connection.", target.host),
            with(json!({ "reason": "dns", "error": kind })),
            fix_text,
        ),
        Probe::Refused { resolved } => bad(
            format!("{where_} refused the connection: nothing is listening on that port."),
            with(json!({ "reason": "refused", "resolved": resolved })),
            "Check the server address and port in Settings → Stream.",
        ),
        Probe::Timeout { phase } => bad(
            if phase == "dns" {
                format!("Looking up {} took more than {} seconds.", target.host, limit.as_secs())
            } else {
                format!("{where_} did not answer within {} seconds. A firewall or a wrong address can cause this.", limit.as_secs())
            },
            with(json!({ "reason": "timeout", "phase": phase })),
            fix_text,
        ),
        Probe::Other { kind, resolved } => bad(
            format!("Could not reach {where_} ({kind})."),
            with(json!({ "reason": "unreachable", "error": kind, "resolved": resolved })),
            fix_text,
        ),
    }
}

// ---------------------------------------------------------------- disk

/// Free bytes from `df -Pk` output (the 4th column of the second line).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn parse_df(text: &str) -> Option<u64> {
    let kb: u64 = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()?;
    kb.checked_mul(1024)
}

/// Free bytes from `dir /-c` output: the last whole number on the last non-empty line, whatever
/// language the words around it are in.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_dir_free(text: &str) -> Option<u64> {
    let last = text.lines().rev().find(|l| !l.trim().is_empty())?;
    last.split_whitespace()
        .rev()
        .find(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))?
        .parse()
        .ok()
}

fn free_bytes(ctx: &Ctx, dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        let cmd =
            std::env::var_os("ComSpec").map_or_else(|| PathBuf::from("cmd.exe"), PathBuf::from);
        let d = dir.to_string_lossy().into_owned();
        let out = ctx
            .run(&cmd, &["/d", "/c", "dir", "/-c", d.as_str()])
            .ok()?;
        parse_dir_free(&out.stdout)
    }
    #[cfg(not(windows))]
    {
        let d = dir.to_string_lossy().into_owned();
        let out = ctx.run(Path::new("df"), &["-Pk", d.as_str()]).ok()?;
        parse_df(&out.stdout)
    }
}

fn probe_writable(dir: &Path) -> std::io::Result<()> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let p = dir.join(format!(
        ".ferrous-preflight-{}-{nanos}.tmp",
        std::process::id()
    ));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&p)?;
    let w = f.write_all(b"ferrous preflight").and_then(|()| f.flush());
    drop(f);
    let _ = std::fs::remove_file(&p);
    w
}

pub(crate) fn recording_hours(free: u64, bitrate_kbps: u32) -> f64 {
    let per_hour = f64::from(bitrate_kbps + AUDIO_KBPS) * 1000.0 / 8.0 * 3600.0;
    free as f64 / per_hour
}

/// Under 1 GB free is a failure; room for less than 30 minutes of recording is a warning.
pub(crate) fn classify_free(free: u64, bitrate_kbps: u32) -> Status {
    if free < MIN_FREE_BYTES {
        Status::Fail
    } else if recording_hours(free, bitrate_kbps) < MIN_RECORD_HOURS {
        Status::Warn
    } else {
        Status::Ok
    }
}

fn check_disk(ctx: &Ctx) -> Check {
    let id = "disk";
    let fix = "Choose a recording folder in Settings → Recording.";
    let Some(folder) = ctx.cfg.record_folder.clone() else {
        return Check {
            id,
            label: label(id),
            status: Status::Warn,
            detail: "No recording folder was given, so the folder and free space were not checked."
                .into(),
            fix: Some(fix.into()),
            fix_action: open_settings("recording"),
            data: json!({ "skipped": true }),
        };
    };
    let fail = |detail: String, extra: Value| {
        let mut data = json!({ "folder": folder.display().to_string() });
        if let (Some(d), Some(e)) = (data.as_object_mut(), extra.as_object()) {
            d.extend(e.clone());
        }
        Check {
            id,
            label: label(id),
            status: Status::Fail,
            detail,
            fix: Some(fix.into()),
            fix_action: json!({ "action": "open_settings", "tab": "recording" }).into(),
            data,
        }
    };
    let mut created = false;
    match std::fs::metadata(&folder) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return fail(
                format!("{} is a file, not a folder.", folder.display()),
                json!({ "reason": "not_a_folder" }),
            )
        }
        Err(_) => {
            // Missing (or a parent that is not a folder): the one thing a check may change is to
            // create the recording folder. It is idempotent and creates nothing else.
            if let Err(e) = std::fs::create_dir_all(&folder) {
                return fail(
                    format!(
                        "The folder {} does not exist and could not be created: {e}",
                        folder.display()
                    ),
                    json!({ "reason": "create_failed" }),
                );
            }
            created = true;
        }
    }
    if let Err(e) = probe_writable(&folder) {
        return fail(
            format!("Ferrous Studio can't write to {}: {e}", folder.display()),
            json!({ "reason": "not_writable", "created": created }),
        );
    }
    if ctx.cancelled() {
        return cancelled_check(id);
    }
    let free = free_bytes(ctx, &folder);
    let mut data = json!({
        "folder": folder.display().to_string(), "created": created, "writable": true,
        "bitrate_kbps": ctx.cfg.bitrate_kbps, "audio_kbps": AUDIO_KBPS,
        "thresholds": { "fail_below_bytes": MIN_FREE_BYTES, "warn_below_hours": MIN_RECORD_HOURS },
    });
    let made = if created {
        " The folder was created."
    } else {
        ""
    };
    let (status, detail, fx) = match free {
        None => (
            Status::Warn,
            format!(
                "{} is writable, but the free space could not be read.{made}",
                folder.display()
            ),
            true,
        ),
        Some(b) => {
            let hours = recording_hours(b, ctx.cfg.bitrate_kbps);
            let gb = b as f64 / 1e9;
            if let Some(d) = data.as_object_mut() {
                d.insert("free_bytes".into(), json!(b));
                d.insert("free_gb".into(), json!((gb * 10.0).round() / 10.0));
                d.insert("hours".into(), json!((hours * 10.0).round() / 10.0));
            }
            match classify_free(b, ctx.cfg.bitrate_kbps) {
                Status::Fail => {
                    return Check {
                        status: Status::Fail,
                        detail: format!("Only {gb:.1} GB is free where recordings are saved."),
                        ..disk_base(id, data, fix)
                    }
                }
                Status::Warn => (
                    Status::Warn,
                    format!(
                        "{gb:.0} GB free is about {:.0} minutes of recording at {} kbps.{made}",
                        hours * 60.0,
                        ctx.cfg.bitrate_kbps
                    ),
                    true,
                ),
                Status::Ok => (
                    Status::Ok,
                    format!(
                        "{gb:.0} GB free, about {hours:.1} hours at {} kbps.{made}",
                        ctx.cfg.bitrate_kbps
                    ),
                    false,
                ),
            }
        }
    };
    Check {
        status,
        detail,
        fix: fx.then(|| fix.to_string()),
        fix_action: fx.then(|| json!({ "action": "open_settings", "tab": "recording" })),
        ..disk_base(id, data, fix)
    }
}

fn disk_base(id: &'static str, data: Value, _fix: &str) -> Check {
    Check {
        id,
        label: label(id),
        status: Status::Ok,
        detail: String::new(),
        fix: Some("Free up space, or choose another drive in Settings → Recording.".into()),
        fix_action: Some(json!({ "action": "open_settings", "tab": "recording" })),
        data,
    }
}

// ---------------------------------------------------------------- obs host

fn check_obs_host(ctx: &Ctx) -> Check {
    let id = "obs_host";
    let name = if cfg!(windows) {
        "ferrous-obs-host.exe"
    } else {
        "ferrous-obs-host"
    };
    let path = ctx
        .obs_host_override
        .clone()
        .or_else(|| ctx.exe_dir.as_ref().map(|d| d.join(name)))
        .unwrap_or_else(|| PathBuf::from(name));
    let present = path.is_file();
    Check {
        id,
        label: label(id),
        status: if present { Status::Ok } else { Status::Warn },
        detail: if present {
            format!("OBS plugin host found at {}.", path.display())
        } else {
            "ferrous-obs-host is not next to Ferrous Studio. It is only needed for OBS plugin sources imported from OBS; everything else works without it.".into()
        },
        fix: (!present).then(|| {
            "Reinstall Ferrous Studio if you use OBS plugin sources; otherwise ignore this.".into()
        }),
        fix_action: None,
        data: json!({ "path": path.display().to_string(), "present": present, "optional": true }),
    }
}

// ---------------------------------------------------------------- the run

pub(crate) fn run_one(id: &'static str, ctx: &Ctx) -> Check {
    if ctx.cancelled() {
        return cancelled_check(id);
    }
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match id {
        "ffmpeg" => check_ffmpeg(ctx),
        "encoders" => check_encoders(ctx),
        "ingest" => check_ingest(ctx),
        "disk" => check_disk(ctx),
        _ => check_obs_host(ctx),
    }));
    r.unwrap_or_else(|_| Check {
        id,
        label: label(id),
        status: Status::Fail,
        detail: "This check hit an internal error.".into(),
        fix: None,
        fix_action: None,
        data: json!({ "internal_error": true }),
    })
}

/// Which checks a config runs: the requested ones, with `ingest` only when a server is set.
pub(crate) fn selected(cfg: &Config) -> Vec<&'static str> {
    CHECK_IDS
        .iter()
        .copied()
        .filter(|id| cfg.wants(id))
        .filter(|id| *id != "ingest" || !cfg.server.is_empty())
        .collect()
}

/// Runs the selected checks in parallel; `on_check` is called as each one finishes. Results come
/// back in canonical order.
pub(crate) fn run_all(ctx: &Ctx, on_check: &(dyn Fn(&Check) + Sync)) -> Vec<Check> {
    let ids = selected(&ctx.cfg);
    let done: Mutex<Vec<(usize, Check)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for (i, id) in ids.iter().enumerate() {
            let (done, id) = (&done, *id);
            s.spawn(move || {
                let c = run_one(id, ctx);
                on_check(&c);
                done.lock().unwrap_or_else(|e| e.into_inner()).push((i, c));
            });
        }
    });
    let mut v = done.into_inner().unwrap_or_else(|e| e.into_inner());
    v.sort_by_key(|(i, _)| *i);
    v.into_iter().map(|(_, c)| c).collect()
}

pub(crate) const SCHEMA: &str = "ferrous.preflight/1";

pub(crate) fn result_json(checks: &[Check], elapsed: Duration) -> Value {
    let count = |s: Status| checks.iter().filter(|c| c.status == s).count();
    let worst = checks.iter().map(|c| c.status).max().unwrap_or(Status::Ok);
    json!({
        "schema": SCHEMA,
        "ok": worst != Status::Fail,
        "worst": worst.as_str(),
        "summary": { "ok": count(Status::Ok), "warn": count(Status::Warn), "fail": count(Status::Fail) },
        "elapsed_ms": elapsed.as_millis() as u64,
        "checks": checks.iter().map(Check::to_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_encoder_parsing() {
        assert_eq!(
            parse_version("ffmpeg version 6.1.1-full_build-www.gyan.dev Copyright (c) 2000-2023\nbuilt with gcc").as_deref(),
            Some("6.1.1-full_build-www.gyan.dev")
        );
        assert_eq!(
            parse_version("ffmpeg version N-12345-gabcdef\n").as_deref(),
            Some("N-12345-gabcdef")
        );
        assert_eq!(parse_version("hello"), None);
        let text = "Encoders:\n V..... = Video\n A..... = Audio\n ------\n V....D libx264              libx264 H.264\n V....D h264_nvenc           NVIDIA NVENC\n A....D aac                  AAC (Advanced Audio Coding)\n";
        let set = parse_encoders(text);
        assert!(set.contains("libx264") && set.contains("h264_nvenc") && set.contains("aac"));
        assert!(!set.contains("=") && !set.contains("Encoders:"));
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn server_urls_keep_only_scheme_host_and_port() {
        let t = |u: &str| parse_server(u).unwrap();
        assert_eq!(t("rtmp://live.example.com/app/KEY").port, 1935);
        assert_eq!(t("RTMPS://live.example.com/app/KEY").scheme, "rtmps");
        assert_eq!(t("rtmps://live.example.com/app/KEY").port, 443);
        assert_eq!(t("srt://ingest.example.com?streamid=KEY").port, 9000);
        assert_eq!(t("https://x.example.com:8443/whip?token=KEY").port, 8443);
        assert_eq!(t("http://x.example.com/a").port, 80);
        assert_eq!(
            t("rtmp://user:pw@host.example:1936/app/KEY").host,
            "host.example"
        );
        assert_eq!(
            t("rtmp://[::1]:1935/app/KEY"),
            Target {
                scheme: "rtmp".into(),
                host: "::1".into(),
                port: 1935
            }
        );
        assert_eq!(t("rtmp://[::1]/app").port, 1935);
        for bad in [
            "live.example.com",
            "ftp://h/a",
            "rtmp:///app/KEY",
            "rtmp://h:0/a",
            "rtmp://h:99999/a",
            "rtmp://h:abc/a",
            "rtmp://[::1/a",
            "rtmp://ho st/a",
            "://h",
            "rtmp://@/a",
        ] {
            assert!(parse_server(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn free_space_parsers() {
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000 40000 60000 40% /\n";
        assert_eq!(parse_df(df), Some(60000 * 1024));
        assert_eq!(parse_df("nonsense"), None);
        let en = " Volume in drive D is Data\n Directory of D:\\Rec\n\n12/03/2026  06:00 PM    <DIR>          .\n               0 File(s)              0 bytes\n               2 Dir(s)  123456789012 bytes free\n";
        assert_eq!(parse_dir_free(en), Some(123456789012));
        let de = "               2 Verzeichnis(se), 98765432100 Bytes frei\n";
        assert_eq!(parse_dir_free(de), Some(98765432100));
        assert_eq!(parse_dir_free(""), None);
    }

    #[test]
    fn recording_hours_estimate() {
        // 6000 + 160 kbps = 2.772 GB per hour
        let h = recording_hours(27_720_000_000, 6000);
        assert!((h - 10.0).abs() < 1e-9, "{h}");
    }

    fn bare_ctx(cfg: Config) -> Ctx {
        Ctx {
            cfg,
            cancel: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + RUN_BUDGET,
            exe_dir: None,
            path_var: Some(OsString::new()),
            obs_host_override: None,
        }
    }

    #[test]
    fn a_missing_ffmpeg_fails_with_a_fix_and_skips_encoders() {
        let ctx = bare_ctx(Config {
            ffmpeg_path: "/definitely/not/here/ffmpeg".into(),
            ..Config::default()
        });
        let f = check_ffmpeg(&ctx);
        assert_eq!(f.status, Status::Fail);
        assert_eq!(
            f.fix.as_deref(),
            Some("Install FFmpeg or set its path in Settings.")
        );
        assert_eq!(f.fix_action.as_ref().unwrap()["action"], "browse_file");
        assert!(
            f.detail.contains("does not exist") && f.detail.contains("was not found"),
            "{}",
            f.detail
        );
        let e = check_encoders(&ctx);
        assert_eq!(e.status, Status::Warn);
        assert_eq!(e.data["skipped"], true);
    }

    #[test]
    fn obs_host_follows_the_override_and_the_exe_dir() {
        let dir = std::env::temp_dir().join(format!("fpf_obshost_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = if cfg!(windows) {
            "ferrous-obs-host.exe"
        } else {
            "ferrous-obs-host"
        };
        let mut ctx = bare_ctx(Config::default());
        ctx.exe_dir = Some(dir.clone());
        assert_eq!(check_obs_host(&ctx).status, Status::Warn);
        std::fs::write(dir.join(name), "x").unwrap();
        assert_eq!(check_obs_host(&ctx).status, Status::Ok);
        ctx.obs_host_override = Some(dir.join("elsewhere"));
        assert_eq!(
            check_obs_host(&ctx).status,
            Status::Warn,
            "the override wins, as in ferrous_obs::host_path"
        );
    }

    #[test]
    fn the_run_budget_caps_commands() {
        let mut ctx = bare_ctx(Config::default());
        ctx.deadline = Instant::now();
        assert!(matches!(
            ctx.run(Path::new("anything"), &[]),
            Err(RunError::Timeout)
        ));
    }

    #[test]
    fn free_space_thresholds() {
        assert_eq!(classify_free(999_999_999, 100), Status::Fail);
        // 1 GB is under 30 minutes at 6000 kbps (about 1.4 GB per half hour): warn
        assert_eq!(classify_free(1_000_000_000, 6000), Status::Warn);
        // ... but plenty at a low bitrate
        assert_eq!(classify_free(1_000_000_000, 500), Status::Ok);
        assert_eq!(classify_free(1_386_000_000, 6000), Status::Ok); // exactly 30 minutes
        assert_eq!(classify_free(1_385_999_999, 6000), Status::Warn);
        assert_eq!(classify_free(500_000_000_000, 50_000), Status::Ok);
    }

    #[test]
    fn ingest_is_only_selected_with_a_server() {
        let mut c = Config::default();
        assert!(!selected(&c).contains(&"ingest"));
        c.server = "rtmp://h/a".into();
        assert!(selected(&c).contains(&"ingest"));
        c.checks = vec!["disk"];
        assert_eq!(selected(&c), ["disk"]);
    }
}
