//! The engine's own log file: bounded, rotating, and never on the render thread's critical path.
//!
//! Release shells have no console, so the engine writes `ferrous-studio.log` under
//! `%LOCALAPPDATA%\Ferrous\logs` (tests, or a portable copy, can set `FERROUS_LOG_DIR`). One file
//! is capped at 8 MiB and three rotated files are kept (`ferrous-studio.1.log` is the newest,
//! `ferrous-studio.3.log` the oldest), so the folder never holds more than 32 MiB of log.
//!
//! `log::info!` and friends format on the calling thread, then hand the finished line to a
//! dedicated writer thread through a bounded channel with `try_send`. A full queue drops the new
//! line (and counts it) instead of waiting, so the render thread never blocks on the writer, the
//! file lock or the disk. The writer flushes after each batch, which is what makes a crash report
//! useful.
//!
//! # Redaction
//!
//! [`scrub`] is a **best-effort** last line of defence for free text that still has its field
//! names: it replaces the values of `key`, `password` and `pin` fields. It cannot recognise a
//! secret without such a name, so code must not log whole settings documents, URLs or headers.
//! Log the fields that are safe, and scrub anything that came from the user.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::OnceLock;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

/// The current log file's name.
pub const LOG_FILE_NAME: &str = "ferrous-studio.log";

/// Largest a single file may grow before it is rotated.
pub const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// Rotated files kept beside the current one.
pub const ROTATED_FILES_KEPT: usize = 3;

/// Lines that may wait for the writer thread before new ones are dropped.
const QUEUE_LINES: usize = 4096;

/// One formatted line is cut here so a single record cannot flush a whole file.
const MAX_LINE_BYTES: usize = 16 * 1024;

/// What a scrubbed value is replaced with (the same marker the diagnostics bundle uses).
const REDACTED: &str = "<redacted>";

/// Fields whose values [`scrub`] removes from free text.
const SECRET_FIELDS: [&str; 3] = ["key", "password", "pin"];

/// `%LOCALAPPDATA%\Ferrous\logs` on Windows, else the settings folder's `logs` child (which keeps
/// a portable copy beside its settings). `FERROUS_LOG_DIR` overrides both, exactly like
/// `FERROUS_CONFIG_DIR` does for the settings folder; tests and portable builds use it.
pub fn log_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FERROUS_LOG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        if !base.is_empty() {
            return PathBuf::from(base).join("Ferrous").join("logs");
        }
    }
    ferrous_core::paths::config_dir().join("logs")
}

/// The active log file's full path. [`log_dir`] does not exist until the logger's first write.
pub fn log_path() -> PathBuf {
    log_dir().join(LOG_FILE_NAME)
}

/// Installs the engine's file logger once per process and returns its path, or `None` when the
/// process already has a logger (the egui app's `env_logger`) or the file cannot be opened.
///
/// Called by the C ABI when it starts the engine. A second call is cheap and returns the cached
/// answer. Failing to open the file is not an error the caller must handle: the app keeps running
/// with logging going wherever the shell's logger sends it (or nowhere).
pub fn init() -> Option<PathBuf> {
    static INIT: OnceLock<Option<PathBuf>> = OnceLock::new();
    INIT.get_or_init(install).clone()
}

fn install() -> Option<PathBuf> {
    static LOGGER: OnceLock<EngineLogger> = OnceLock::new();
    let path = log_path();
    let limits = Limits::from_env();
    let writer = match FileWriter::open(&path, limits.max_bytes, limits.keep) {
        Ok(writer) => writer,
        Err(error) => {
            // Degraded mode, never a panic and never a failed engine start.
            eprintln!(
                "ferrous-engine: log file {} unavailable: {error}",
                path.display()
            );
            return None;
        }
    };
    let (sender, receiver) = mpsc::sync_channel(QUEUE_LINES);
    let level = filter_from_env();
    let logger = LOGGER.get_or_init(|| EngineLogger {
        sender,
        max_level: level,
        dropped: AtomicU64::new(0),
    });
    // The shell may have installed its own logger before the engine started; leave it alone. The
    // receiver is dropped below, so the logger's sends fail fast and are counted, nothing runs.
    if log::set_logger(logger).is_err() {
        return None;
    }
    log::set_max_level(level);
    match thread::Builder::new()
        .name("ferrous-log".to_string())
        .spawn(move || run_writer(receiver, writer))
    {
        Ok(_) => {}
        // Logging stays installed but every line is dropped; the app keeps running.
        Err(error) => eprintln!("ferrous-engine: could not start the log writer: {error}"),
    }
    log::info!("engine: log file {}", path.display());
    Some(path)
}

/// The rotation limits, read once at startup.
struct Limits {
    max_bytes: u64,
    keep: usize,
}

impl Limits {
    fn from_env() -> Self {
        let max_bytes = env_u64("FERROUS_LOG_MAX_BYTES")
            .filter(|n| *n > 0)
            .unwrap_or(MAX_LOG_BYTES);
        // Bounded so a stray environment value cannot keep hundreds of files around.
        let keep = env_u64("FERROUS_LOG_KEEP")
            .map(|n| n.min(32) as usize)
            .unwrap_or(ROTATED_FILES_KEPT);
        Self { max_bytes, keep }
    }
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var_os(name)?.to_str()?.trim().parse().ok()
}

/// The level filter: `FERROUS_LOG_LEVEL`, then a bare `RUST_LOG` level, else `info`.
///
/// Only bare level names are understood (`trace`, `debug`, `info`, `warn`, `error`, `off`). An
/// env_logger-style module filter (`ferrous_engine=debug,info`) uses its last bare level.
fn filter_from_env() -> log::LevelFilter {
    for name in ["FERROUS_LOG_LEVEL", "RUST_LOG"] {
        if let Some(value) = std::env::var_os(name) {
            if let Some(level) = parse_filter(&value.to_string_lossy()) {
                return level;
            }
        }
    }
    log::LevelFilter::Info
}

fn parse_filter(text: &str) -> Option<log::LevelFilter> {
    let mut found = None;
    for part in text.split(',').map(str::trim) {
        let value = part.rsplit('=').next().unwrap_or(part).trim();
        let level = match value.to_ascii_lowercase().as_str() {
            "off" => Some(log::LevelFilter::Off),
            "error" => Some(log::LevelFilter::Error),
            "warn" => Some(log::LevelFilter::Warn),
            "info" => Some(log::LevelFilter::Info),
            "debug" => Some(log::LevelFilter::Debug),
            "trace" => Some(log::LevelFilter::Trace),
            _ => None,
        };
        if level.is_some() {
            found = level;
        }
    }
    found
}

/// The `log` implementation: formats on the caller's thread and hands the bytes to the writer.
struct EngineLogger {
    sender: SyncSender<Vec<u8>>,
    max_level: log::LevelFilter,
    /// Lines thrown away because the writer was behind; useful when the log looks incomplete.
    dropped: AtomicU64,
}

impl EngineLogger {
    /// Lines dropped because the writer was behind. Read by tests; kept out of release builds.
    #[cfg(test)]
    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl log::Log for EngineLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= self.max_level
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format_line(record).into_bytes();
        match self.sender.try_send(line) {
            Ok(()) => {}
            // Never block: a full queue or a stopped writer loses the line, nothing more.
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The writer flushes after every batch, so there is nothing to do here.
    fn flush(&self) {}
}

fn format_line(record: &log::Record<'_>) -> String {
    let mut text = format!(
        "{} {:<5} {}: {}",
        timestamp_utc(),
        record.level(),
        record.target(),
        record.args()
    );
    if text.len() > MAX_LINE_BYTES {
        let mut end = MAX_LINE_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text.push('\n');
    text
}

/// `YYYY-MM-DDTHH:MM:SSZ` in UTC, without pulling in a date crate.
fn timestamp_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The writer thread's loop: drain what is waiting, write it, flush once.
fn run_writer(receiver: Receiver<Vec<u8>>, mut writer: FileWriter) {
    // Reported once per failure streak so a full disk cannot spam stderr every frame.
    let mut failing = false;
    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        while let Ok(next) = receiver.try_recv() {
            batch.push(next);
        }
        for line in batch {
            match writer.write(&line) {
                Ok(()) => failing = false,
                Err(error) => {
                    if !failing {
                        eprintln!("ferrous-engine: writing the log failed: {error}");
                        failing = true;
                    }
                }
            }
        }
        if let Err(error) = writer.flush() {
            if !failing {
                eprintln!("ferrous-engine: flushing the log failed: {error}");
                failing = true;
            }
        }
    }
}

/// One open log file plus its rotation policy. Owned by the writer thread only.
struct FileWriter {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl FileWriter {
    fn open(path: &Path, max_bytes: u64, keep: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let file = open_append(path)?;
        let mut writer = Self {
            path: path.to_path_buf(),
            max_bytes: max_bytes.max(1),
            keep,
            size: file.metadata().map(|m| m.len()).unwrap_or(0),
            file: Some(file),
        };
        // A previous run may have stopped right at (or past) the cap.
        if writer.size >= writer.max_bytes {
            writer.rotate()?;
        }
        Ok(writer)
    }

    fn write(&mut self, line: &[u8]) -> io::Result<()> {
        let len = line.len() as u64;
        // Rotate before crossing the cap, but always make progress: a line larger than the whole
        // file still gets written into an empty file.
        if self.size > 0 && self.size.saturating_add(len) > self.max_bytes {
            self.rotate()?;
        }
        let file = self.ensure_open()?;
        file.write_all(line)?;
        self.size = self.size.saturating_add(len);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }

    fn ensure_open(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            self.file = Some(open_append(&self.path)?);
        }
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("the log file is closed"))
    }

    /// `ferrous-studio.1.log` for `ferrous-studio.log`, keeping the extension so editors open it.
    fn rotated(&self, index: usize) -> PathBuf {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| LOG_FILE_NAME.to_string());
        match self.path.extension().and_then(|e| e.to_str()) {
            Some(ext) if !ext.is_empty() => {
                let stem = name.strip_suffix(&format!(".{ext}")).unwrap_or(&name);
                self.path.with_file_name(format!("{stem}.{index}.{ext}"))
            }
            _ => self.path.with_file_name(format!("{name}.{index}")),
        }
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Close first: renaming an open file is not portable.
        drop(self.file.take());
        if self.keep > 0 {
            // Oldest first, so nothing is overwritten before it has been shifted.
            let _ = fs::remove_file(self.rotated(self.keep));
            for index in (1..self.keep).rev() {
                let from = self.rotated(index);
                if from.exists() {
                    let _ = fs::rename(&from, self.rotated(index + 1));
                }
            }
            match fs::rename(&self.path, self.rotated(1)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                // Truncate rather than grow without bound if the rename is refused.
                Err(_) => {
                    let _ = fs::remove_file(&self.path);
                }
            }
        } else {
            let _ = fs::remove_file(&self.path);
        }
        self.file = Some(open_append(&self.path)?);
        self.size = 0;
        Ok(())
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Best-effort removal of secret values from free text.
///
/// Handles the field names in [`SECRET_FIELDS`] when they appear as JSON
/// (`"key": "value"`), as `key=value`, or as `key: value`, including a `vault_key` style suffix.
/// The value is replaced with `<redacted>` and everything else is left alone.
///
/// This is a safety net, **not** a guarantee: a value with no field name in front of it, an
/// unknown field name, or a value split across lines is not found. Code must not log a whole
/// settings document (or a URL, or request headers); this only softens a mistake.
pub fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    while i < text.len() {
        if let Some((start, end)) = secret_value_at(text, i) {
            out.push_str(&text[copied..start]);
            out.push_str(REDACTED);
            copied = end;
            i = end;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&text[copied..]);
    out
}

/// If a secret field name starts at `i`, returns the byte range of its value.
fn secret_value_at(text: &str, i: usize) -> Option<(usize, usize)> {
    let rest = text.get(i..)?;
    let field = SECRET_FIELDS
        .iter()
        .find(|f| rest.starts_with(*f))
        .copied()?;
    // Not part of a longer word: `monkey` and `keyboard` are ordinary text, `stream_key` is not.
    if let Some(previous) = text[..i].chars().next_back() {
        if previous.is_alphanumeric() {
            return None;
        }
    }
    let bytes = text.as_bytes();
    let mut j = i + field.len();
    if let Some(next) = text[j..].chars().next() {
        if next.is_alphanumeric() || next == '_' {
            return None;
        }
    }
    // `"key"` closes the name's quote before the separator.
    if matches!(bytes.get(j).copied(), Some(b'"' | b'\'')) {
        j += 1;
    }
    j = skip_spaces(bytes, j);
    if !matches!(bytes.get(j).copied(), Some(b':' | b'=')) {
        return None;
    }
    j = skip_spaces(bytes, j + 1);
    match bytes.get(j).copied() {
        Some(b'"' | b'\'') => {
            let end = quoted_end(bytes, j).unwrap_or_else(|| line_end(bytes, j + 1));
            let start = j + 1;
            (end > start).then_some((start, end))
        }
        Some(_) => {
            let end = bare_end(bytes, j);
            (end > j).then_some((j, end))
        }
        None => None,
    }
}

fn skip_spaces(bytes: &[u8], mut i: usize) -> usize {
    while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        i += 1;
    }
    i
}

/// The index of the closing `quote` for the value opened at `open`, honouring `\` escapes.
fn quoted_end(bytes: &[u8], open: usize) -> Option<usize> {
    let quote = bytes[open];
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            byte if byte == quote => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// An unquoted value ends at whitespace or a delimiter a log line would use.
fn bare_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b';' | b'&' | b'}' | b']'
            | b'#' | b'/' => break,
            _ => i += 1,
        }
    }
    i
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from.min(bytes.len())..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |offset| from + offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::Mutex;

    /// `set_var` changes the whole process, so tests that touch it take turns.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ferrous-log-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_rotates_at_the_size_boundary() {
        let dir = temp_dir("boundary");
        let path = dir.join(LOG_FILE_NAME);
        let mut writer = FileWriter::open(&path, 64, 3).unwrap();
        writer.write(&[b'x'; 64]).unwrap();
        assert!(
            !writer.rotated(1).exists(),
            "exactly at the cap there is nothing to rotate yet"
        );
        writer.write(b"y").unwrap();
        assert!(writer.rotated(1).is_file(), "the crossing write rotates");
        assert_eq!(fs::read(&path).unwrap(), b"y");
        assert_eq!(fs::read(writer.rotated(1)).unwrap().len(), 64);
        drop(writer);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn three_rotated_files_are_kept_and_each_stays_under_the_cap() {
        let dir = temp_dir("retention");
        let path = dir.join(LOG_FILE_NAME);
        let mut writer = FileWriter::open(&path, 96, ROTATED_FILES_KEPT).unwrap();
        for i in 0..200 {
            writer
                .write(format!("line {i:03} ................\n").as_bytes())
                .unwrap();
        }
        writer.flush().unwrap();
        let mut files = vec![path.clone()];
        files.push(writer.rotated(1));
        files.push(writer.rotated(2));
        files.push(writer.rotated(3));
        for file in &files {
            let size = fs::metadata(file).unwrap().len();
            assert!(size <= 96, "{} grew to {size}", file.display());
        }
        assert!(
            !writer.rotated(4).exists(),
            "a fourth rotated file must never exist"
        );
        let all: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).collect();
        assert_eq!(all.len(), 4, "current file plus three rotated files");
        assert!(
            fs::read_to_string(&path).unwrap().contains("line 199"),
            "the current file has the latest lines"
        );
        assert!(
            fs::read_to_string(writer.rotated(1))
                .unwrap()
                .contains("line 197"),
            "the newest rotated file has the lines before that"
        );
        drop(writer);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_restart_appends_to_the_same_file() {
        let dir = temp_dir("append");
        let path = dir.join(LOG_FILE_NAME);
        {
            let mut writer = FileWriter::open(&path, MAX_LOG_BYTES, 3).unwrap();
            writer.write(b"first run\n").unwrap();
            writer.flush().unwrap();
        }
        {
            let mut writer = FileWriter::open(&path, MAX_LOG_BYTES, 3).unwrap();
            writer.write(b"second run\n").unwrap();
            writer.flush().unwrap();
        }
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "first run\nsecond run\n",
            "a second start must not truncate the log"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_path_honours_ferrous_log_dir() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = temp_dir("path");
        let previous = std::env::var_os("FERROUS_LOG_DIR");
        std::env::set_var("FERROUS_LOG_DIR", &dir);
        assert_eq!(log_dir(), dir);
        assert_eq!(log_path(), dir.join(LOG_FILE_NAME));
        match previous {
            Some(value) => std::env::set_var("FERROUS_LOG_DIR", value),
            None => std::env::remove_var("FERROUS_LOG_DIR"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn limits_can_be_lowered_for_tests() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let (old_max, old_keep) = (
            std::env::var_os("FERROUS_LOG_MAX_BYTES"),
            std::env::var_os("FERROUS_LOG_KEEP"),
        );
        std::env::set_var("FERROUS_LOG_MAX_BYTES", "4096");
        std::env::set_var("FERROUS_LOG_KEEP", "2");
        let limits = Limits::from_env();
        assert_eq!(limits.max_bytes, 4096);
        assert_eq!(limits.keep, 2);
        restore("FERROUS_LOG_MAX_BYTES", old_max);
        restore("FERROUS_LOG_KEEP", old_keep);
    }

    fn restore(name: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn scrub_removes_the_fixture_key_password_and_pin() {
        let document = r#"{"stream":{"key":"live_51_do_not_leak"},"remote":{"password":"hunter2"},"link":{"pin":"9876"}}"#;
        let scrubbed = scrub(document);
        assert!(!scrubbed.contains("live_51_do_not_leak"), "{scrubbed}");
        assert!(!scrubbed.contains("hunter2"), "{scrubbed}");
        assert!(!scrubbed.contains("9876"), "{scrubbed}");
        assert_eq!(scrubbed.matches(REDACTED).count(), 3, "{scrubbed}");
        assert!(scrubbed.contains(r#""key":"<redacted>""#), "{scrubbed}");
    }

    #[test]
    fn scrub_handles_form_and_suffixed_fields() {
        for text in [
            "stream key=abcd1234&quality=high",
            "password = 'hunter2';",
            "pin: 9876",
            "vault_key: \"secret-value\"",
        ] {
            let scrubbed = scrub(text);
            assert!(scrubbed.contains(REDACTED), "{text} -> {scrubbed}");
            for leaked in ["abcd1234", "hunter2", "9876", "secret-value"] {
                assert!(!scrubbed.contains(leaked), "{text} -> {scrubbed}");
            }
        }
    }

    #[test]
    fn scrub_leaves_ordinary_words_alone() {
        for text in [
            "keyboard shortcut ignored",
            "the monkey and the keyring",
            "only a key with no value:",
            "https://example.com/path",
        ] {
            assert_eq!(scrub(text), text);
        }
    }

    #[test]
    fn a_logged_line_reaches_the_file_through_the_writer_thread() {
        let dir = temp_dir("through");
        let path = dir.join(LOG_FILE_NAME);
        let writer = FileWriter::open(&path, MAX_LOG_BYTES, 3).unwrap();
        let (sender, receiver) = mpsc::sync_channel(4);
        let writer_thread = thread::spawn(move || run_writer(receiver, writer));
        let logger = EngineLogger {
            sender,
            max_level: log::LevelFilter::Info,
            dropped: AtomicU64::new(0),
        };
        log::Log::log(
            &logger,
            &log::Record::builder()
                .args(format_args!("hello from the engine"))
                .level(log::Level::Info)
                .target("ferrous_engine")
                .build(),
        );
        drop(logger); // closes the queue so the writer thread drains and exits
        writer_thread.join().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("INFO  ferrous_engine: hello from the engine"),
            "{text}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dead_writer_is_ignored_not_panicked() {
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(receiver); // the writer thread is gone
        let logger = EngineLogger {
            sender,
            max_level: log::LevelFilter::Info,
            dropped: AtomicU64::new(0),
        };
        log::Log::log(
            &logger,
            &log::Record::builder()
                .args(format_args!("still alive"))
                .level(log::Level::Info)
                .target("test")
                .build(),
        );
        assert_eq!(logger.dropped(), 1);
    }

    #[test]
    fn an_unwritable_location_is_an_error_not_a_panic() {
        let dir = temp_dir("unwritable");
        let blocker = dir.join("blocked");
        fs::write(&blocker, "not a folder").unwrap();
        let result = FileWriter::open(&blocker.join(LOG_FILE_NAME), 1024, 3);
        assert!(result.is_err(), "a file in the way must be reported");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lines_carry_a_timestamp_and_level() {
        let line = format_line(
            &log::Record::builder()
                .args(format_args!("hello"))
                .level(log::Level::Warn)
                .target("ferrous_engine")
                .build(),
        );
        assert!(line.ends_with(" WARN  ferrous_engine: hello\n"), "{line}");
        assert!(line.len() > 20 && line.as_bytes()[4] == b'-', "{line}");
    }
}
