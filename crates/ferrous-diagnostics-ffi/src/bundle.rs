//! Builds the bundle in memory (so the preview and the write are the same code) and writes it.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ferrous_config_ffi::redact::{is_secret_name, redact};
use serde_json::{json, Value};

use crate::clock::Utc;
use crate::config::{Config, SettingsSource, MAX_SETTINGS_BYTES};
use crate::error::*;
use crate::scrub::{collect_secrets, contains_secret, scrub_text, MIN_SECRET_LEN};

/// `manifest.json` `schema`.
pub(crate) const BUNDLE_SCHEMA: u32 = 1;
/// The most a bundle may hold (uncompressed) and the most the .zip may be.
pub(crate) const MAX_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_ENV: [&str; 4] = [
    "FERROUS_PERF_LOG",
    "FERROUS_GPU_STATS",
    "FERROUS_CAPTURE_STATS",
    "FERROUS_STARTUP_LOG",
];
const ISSUES_URL: &str = "https://github.com/KelboLive/FerrousStudio/issues";

#[derive(Debug)]
pub(crate) struct Fail {
    pub code: FerrousDiagnosticsCode,
    pub msg: String,
}

impl Fail {
    fn new(code: FerrousDiagnosticsCode, msg: impl Into<String>) -> Fail {
        Fail {
            code,
            msg: msg.into(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Member {
    pub path: String,
    pub kind: &'static str,
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct Built {
    pub members: Vec<Member>,
    pub redacted_fields: Vec<String>,
    pub warnings: Vec<String>,
    pub file_name: String,
    pub output_path: PathBuf,
}

impl Built {
    pub fn total_bytes(&self) -> u64 {
        self.members.iter().map(|m| m.data.len() as u64).sum()
    }

    pub fn preview_json(&self) -> Value {
        json!({
            "files": self.members.iter().map(|m| json!({
                "path": m.path, "bytes": m.data.len(), "kind": m.kind,
            })).collect::<Vec<_>>(),
            "redacted_fields": self.redacted_fields,
            "total_bytes": self.total_bytes(),
            "warnings": self.warnings,
            "output_path": self.output_path.to_string_lossy(),
            "max_archive_bytes": MAX_ARCHIVE_BYTES,
        })
    }
}

fn pretty(v: &Value) -> Vec<u8> {
    let mut b = serde_json::to_vec_pretty(v).unwrap_or_default();
    b.push(b'\n');
    b
}

fn leaf(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".into(), |n| n.to_string_lossy().into_owned())
}

fn load_settings(src: &SettingsSource) -> Result<Option<Value>, Fail> {
    match src {
        SettingsSource::None => Ok(None),
        SettingsSource::Inline(v) => Ok(Some(v.clone())),
        SettingsSource::Path(p) => {
            let name = leaf(p);
            let meta = fs::metadata(p).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Fail::new(
                    FERROUS_DIAGNOSTICS_E_NOT_FOUND,
                    format!("settings file {name} does not exist"),
                ),
                k => Fail::new(
                    FERROUS_DIAGNOSTICS_E_IO,
                    format!("settings file {name} is unreadable ({k})"),
                ),
            })?;
            if !meta.is_file() {
                return Err(Fail::new(
                    FERROUS_DIAGNOSTICS_E_IO,
                    format!("settings path {name} is not a file"),
                ));
            }
            if meta.len() > MAX_SETTINGS_BYTES {
                return Err(Fail::new(
                    FERROUS_DIAGNOSTICS_E_TOO_LARGE,
                    format!("settings file {name} is larger than 4 MiB"),
                ));
            }
            let bytes = fs::read(p).map_err(|e| {
                Fail::new(
                    FERROUS_DIAGNOSTICS_E_IO,
                    format!("settings file {name} could not be read ({})", e.kind()),
                )
            })?;
            let v: Value = serde_json::from_slice(&bytes).map_err(|e| {
                Fail::new(
                    FERROUS_DIAGNOSTICS_E_FORMAT,
                    format!(
                        "settings file {name} is not valid JSON (line {}, column {})",
                        e.line(),
                        e.column()
                    ),
                )
            })?;
            if !v.is_object() {
                return Err(Fail::new(
                    FERROUS_DIAGNOSTICS_E_FORMAT,
                    format!("settings file {name} is not a JSON object"),
                ));
            }
            Ok(Some(v))
        }
    }
}

/// Result of reading one log tail.
struct Tail {
    body: String,
    original_len: u64,
    from: u64,
    to: u64,
    truncated: bool,
}

/// Reads the last `max` bytes of `path`, cut at a line boundary (the first, partial line is
/// dropped). Offsets are into the original file.
fn read_tail(path: &Path, max: u64) -> std::io::Result<Tail> {
    let mut f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len <= max {
        let mut buf = Vec::with_capacity(len as usize);
        f.take(max).read_to_end(&mut buf)?;
        let to = buf.len() as u64;
        return Ok(Tail {
            body: String::from_utf8_lossy(&buf).into_owned(),
            original_len: len,
            from: 0,
            to,
            truncated: false,
        });
    }
    // Start one byte early so we can tell whether the cut already sits on a line start.
    let start = len - max;
    f.seek(SeekFrom::Start(start - 1))?;
    let mut buf = Vec::with_capacity(max as usize + 1);
    f.take(max + 1).read_to_end(&mut buf)?;
    let (skip, from) = if buf.first() == Some(&b'\n') {
        (1, start)
    } else {
        match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, start - 1 + i as u64 + 1),
            None => (buf.len(), len),
        }
    };
    let body = String::from_utf8_lossy(&buf[skip..]).into_owned();
    Ok(Tail {
        body,
        original_len: len,
        from,
        to: len,
        truncated: true,
    })
}

fn safe_member_name(p: &Path) -> String {
    let n: String = leaf(p)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let n = n.trim_matches('.').to_string();
    if n.is_empty() {
        "log".into()
    } else {
        n.chars().take(80).collect()
    }
}

fn os_json() -> Value {
    json!({ "family": std::env::consts::FAMILY, "os": std::env::consts::OS, "arch": std::env::consts::ARCH })
}

fn env_json(cfg: &Config, secrets: &[String]) -> Value {
    let mut names: BTreeSet<&str> = DEFAULT_ENV.iter().copied().collect();
    names.extend(cfg.env_allow.iter().map(String::as_str));
    let mut vars = serde_json::Map::new();
    for n in names {
        if let Ok(v) = std::env::var(n) {
            let shown = if is_secret_name(n) {
                crate::scrub::MASK.to_string()
            } else {
                scrub_text(&v.chars().take(256).collect::<String>(), secrets).0
            };
            vars.insert(n.to_string(), Value::String(shown));
        }
    }
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    json!({
        "os": os_json(),
        "exe": exe,
        "working_directory": cwd,
        "allowed_variables": vars,
        "note": "Only FERROUS_* names on the allow-list are read. Nothing else from the environment is included.",
    })
}

fn readme(redacted: &[String], log_count: usize, has_notes: bool) -> String {
    let mut s = String::new();
    s.push_str("Ferrous Studio diagnostics bundle\r\n");
    s.push_str("=================================\r\n\r\n");
    s.push_str(
        "This file was written on your computer when you chose Help > Save diagnostics.\r\n",
    );
    s.push_str(
        "Ferrous Studio did NOT upload it and never will. Nothing leaves your computer unless\r\n",
    );
    s.push_str("you attach this .zip to a message yourself.\r\n\r\n");
    s.push_str("What is inside\r\n--------------\r\n");
    s.push_str(
        "  manifest.json            what this bundle is: versions, OS, the list of files\r\n",
    );
    s.push_str(
        "  settings.redacted.json   your settings with every secret replaced by \"<redacted>\"\r\n",
    );
    s.push_str(
        "  state.redacted.json      app state the shell passed in (monitors, encoders), if any\r\n",
    );
    s.push_str(
        "  env.json                 OS, architecture, program and working folder, and the\r\n",
    );
    s.push_str("                           FERROUS_* evidence switches that are set\r\n");
    s.push_str(&format!("  logs/*.tail.txt          the last part of {log_count} log file(s), cut at a line start\r\n"));
    if has_notes {
        s.push_str("  notes.txt                the description you typed, word for word\r\n");
    }
    s.push_str("\r\nWhat was removed\r\n----------------\r\n");
    s.push_str(&format!(
        "  {} settings field(s) were replaced by \"<redacted>\" because their name marks them\r\n",
        redacted.len()
    ));
    s.push_str("  as secret (key, pin, password, token, secret, passphrase), and passwords and queries\r\n");
    s.push_str("  were stripped from server addresses. Any secret value that appears in a log, in your\r\n");
    s.push_str(
        "  notes or in a version text was replaced as well, and stream addresses in logs keep\r\n",
    );
    s.push_str("  only their host and first path part.\r\n\r\n");
    s.push_str("What is never included\r\n----------------------\r\n");
    s.push_str(
        "  Recordings, screenshots, captured video or audio, the stream, and any file that was\r\n",
    );
    s.push_str("  not listed in manifest.json. Ferrous Studio does not read your devices to make this.\r\n\r\n");
    s.push_str("Please check before you share\r\n-----------------------------\r\n");
    s.push_str("  File and folder paths, device names and log lines can contain your Windows\r\n");
    s.push_str(
        "  user name or other personal text. Open the .zip and look at it; delete anything\r\n",
    );
    s.push_str("  you do not want to share. The notes are exactly what you wrote.\r\n\r\n");
    s.push_str(&format!(
        "To report a problem, open an issue at {ISSUES_URL} and attach this .zip.\r\n"
    ));
    s
}

/// Builds the whole bundle in memory. Reads files; writes nothing.
pub(crate) fn build(cfg: &Config, now: Utc) -> Result<Built, Fail> {
    // Always first: the one thing redaction cannot do.
    let mut warnings: Vec<String> = vec![
        "paths, device names and log lines can contain your Windows user name; open the .zip and check it before you share it".into(),
    ];
    let mut redacted_fields: Vec<String> = Vec::new();
    let mut members: Vec<Member> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();

    // Settings.
    let settings = load_settings(&cfg.settings)?;
    let mut settings_bytes = None;
    if let Some(original) = &settings {
        collect_secrets(original, &mut secrets);
        let mut v = original.clone();
        redacted_fields.extend(redact(&mut v).into_iter().map(|p| format!("settings.{p}")));
        settings_bytes = Some(pretty(&v));
    } else {
        warnings
            .push("no settings were given, so settings.redacted.json is not in this bundle".into());
    }
    // App state.
    let mut state_bytes = None;
    if let Some(original) = &cfg.app_state {
        collect_secrets(original, &mut secrets);
        let mut v = original.clone();
        redacted_fields.extend(redact(&mut v).into_iter().map(|p| format!("state.{p}")));
        state_bytes = Some(pretty(&v));
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup();

    // Logs.
    let mut log_members: Vec<Member> = Vec::new();
    let mut used = BTreeSet::new();
    let mut paths: Vec<&PathBuf> = Vec::new();
    match &cfg.log_path {
        Some(p) => paths.push(p),
        None => {
            warnings.push("no log file was given, so there is no log tail in this bundle".into())
        }
    }
    paths.extend(cfg.extra_logs.iter());
    for p in paths {
        let name = leaf(p);
        let tail = match read_tail(p, cfg.max_log_bytes) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                warnings.push(format!("log file {name} was not found"));
                continue;
            }
            Err(e) => {
                warnings.push(format!("log file {name} could not be read ({})", e.kind()));
                continue;
            }
        };
        let mut member = format!("logs/{}.tail.txt", safe_member_name(p));
        let mut n = 2;
        while !used.insert(member.clone()) {
            member = format!("logs/{}-{n}.tail.txt", safe_member_name(p));
            n += 1;
        }
        let (body, hits) = scrub_text(&tail.body, &secrets);
        if hits > 0 {
            redacted_fields.push(format!("{member}: {hits} value(s)"));
        }
        let header = if tail.truncated {
            format!(
                "# Ferrous Studio diagnostics: log tail\n# source: {name}\n# original size: {} bytes\n# TRUNCATED: bytes {}..{} of the original are below (the last {} bytes, cut at a line start)\n# bytes 0..{} were left out\n---\n",
                tail.original_len, tail.from, tail.to, cfg.max_log_bytes, tail.from
            )
        } else {
            format!(
                "# Ferrous Studio diagnostics: log tail\n# source: {name}\n# original size: {} bytes\n# whole file: bytes 0..{} are below\n---\n",
                tail.original_len, tail.to
            )
        };
        if tail.truncated && tail.body.is_empty() {
            warnings.push(format!(
                "log file {name} has no line break in its last {} bytes, so none of it was kept",
                cfg.max_log_bytes
            ));
        }
        log_members.push(Member {
            path: member,
            kind: "log",
            data: format!("{header}{body}").into_bytes(),
        });
    }

    // Free text from the shell.
    let clean = |label: &str, s: &str, fields: &mut Vec<String>| -> String {
        let (t, n) = scrub_text(s, &secrets);
        if n > 0 {
            fields.push(format!("{label}: {n} value(s)"));
        }
        t
    };
    let gpu = cfg
        .gpu
        .as_deref()
        .map(|g| clean("gpu", g, &mut redacted_fields));
    let versions: serde_json::Map<String, Value> = cfg
        .versions
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                Value::String(clean(&format!("versions.{k}"), v, &mut redacted_fields)),
            )
        })
        .collect();
    let notes = cfg
        .notes
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .map(|n| clean("notes", n, &mut redacted_fields));

    // Members in a fixed order: manifest, README, then the data.
    let env = pretty(&env_json(cfg, &secrets));
    let readme_text = readme(&redacted_fields, log_members.len(), notes.is_some());

    let mut rest: Vec<Member> = Vec::new();
    if let Some(b) = settings_bytes {
        rest.push(Member {
            path: "settings.redacted.json".into(),
            kind: "settings",
            data: b,
        });
    }
    if let Some(b) = state_bytes {
        rest.push(Member {
            path: "state.redacted.json".into(),
            kind: "state",
            data: b,
        });
    }
    if let Some(n) = notes {
        rest.push(Member {
            path: "notes.txt".into(),
            kind: "notes",
            data: n.into_bytes(),
        });
    }
    rest.push(Member {
        path: "env.json".into(),
        kind: "env",
        data: env,
    });
    rest.extend(log_members);

    let file_name = format!("diagnostics-{}.zip", now.stamp());
    let output_dir = cfg
        .output_dir
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("ferrous-diagnostics"));
    let output_path = output_dir.join(&file_name);

    let mut listing: Vec<Value> =
        vec![json!({"path": "README.txt", "bytes": readme_text.len(), "kind": "readme"})];
    listing.extend(
        rest.iter()
            .map(|m| json!({"path": m.path, "bytes": m.data.len(), "kind": m.kind})),
    );
    let manifest = pretty(&json!({
        "schema": BUNDLE_SCHEMA,
        "created_utc": now.iso(),
        "app_version": cfg.versions.get("app"),
        "diagnostics_abi": FERROUS_DIAGNOSTICS_ABI_VERSION,
        "diagnostics_crate": env!("CARGO_PKG_VERSION"),
        "versions": versions,
        "os": os_json(),
        "engine_running": cfg.engine_running,
        "gpu": gpu,
        "files": listing,
        "files_note": "manifest.json is not in its own list (its size depends on the list).",
        "redacted_fields": redacted_fields,
        "warnings": warnings,
        "limits": { "max_log_bytes": cfg.max_log_bytes, "max_archive_bytes": MAX_ARCHIVE_BYTES },
    }));
    members.push(Member {
        path: "manifest.json".into(),
        kind: "manifest",
        data: manifest,
    });
    members.push(Member {
        path: "README.txt".into(),
        kind: "readme",
        data: readme_text.into_bytes(),
    });
    members.extend(rest);

    // Final check: no secret may survive anywhere.
    for m in &members {
        if contains_secret(&m.data, &secrets) {
            return Err(Fail::new(
                FERROUS_DIAGNOSTICS_E_UNSAFE,
                format!(
                    "a secret value was still present in {} after redaction; nothing was written",
                    m.path
                ),
            ));
        }
    }
    let built = Built {
        members,
        redacted_fields,
        warnings,
        file_name,
        output_path,
    };
    if built.total_bytes() > MAX_ARCHIVE_BYTES {
        return Err(Fail::new(
            FERROUS_DIAGNOSTICS_E_TOO_LARGE,
            format!(
                "the bundle would hold {} bytes, over the {} byte limit; lower max_log_bytes or give fewer logs",
                built.total_bytes(),
                MAX_ARCHIVE_BYTES
            ),
        ));
    }
    debug_assert!(secrets.iter().all(|s| s.chars().count() >= MIN_SECRET_LEN));
    Ok(built)
}

/// Writes `built` to `built.output_path`. Never overwrites: the file is claimed with `create_new`
/// first. On any failure the claimed file is removed again.
pub(crate) fn write_archive(
    built: &Built,
    method: zip::CompressionMethod,
) -> Result<PathBuf, Fail> {
    let path = &built.output_path;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| {
            Fail::new(
                FERROUS_DIAGNOSTICS_E_IO,
                format!("the output folder could not be created ({})", e.kind()),
            )
        })?;
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => Fail::new(
                FERROUS_DIAGNOSTICS_E_EXISTS,
                format!(
                    "{} already exists and was not overwritten; try again in a second",
                    built.file_name
                ),
            ),
            k => Fail::new(
                FERROUS_DIAGNOSTICS_E_IO,
                format!("the bundle file could not be created ({k})"),
            ),
        })?;
    let result = (|| -> Result<(), String> {
        let mut zw = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default().compression_method(method);
        for m in &built.members {
            zw.start_file(m.path.as_str(), opts)
                .map_err(|e| e.to_string())?;
            zw.write_all(&m.data).map_err(|e| e.to_string())?;
        }
        let mut f = zw.finish().map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();
    let outcome = match result {
        Err(e) => Err(Fail::new(
            FERROUS_DIAGNOSTICS_E_IO,
            format!("writing the bundle failed ({e})"),
        )),
        Ok(()) => match fs::metadata(path) {
            Ok(m) if m.len() > MAX_ARCHIVE_BYTES => Err(Fail::new(
                FERROUS_DIAGNOSTICS_E_TOO_LARGE,
                "the finished archive is over the 16 MiB limit",
            )),
            Ok(_) => Ok(()),
            Err(e) => Err(Fail::new(
                FERROUS_DIAGNOSTICS_E_IO,
                format!("the bundle could not be checked ({})", e.kind()),
            )),
        },
    };
    match outcome {
        Ok(()) => Ok(std::path::absolute(path).unwrap_or_else(|_| path.clone())),
        Err(f) => {
            let _ = fs::remove_file(path);
            Err(f)
        }
    }
}
