//! OBS plugin bridge (Ferrous side).
//!
//! OBS plugins are hosted by `ferrous-obs-host`, a helper process that loads
//! the real libobs from an OBS installation, initialises it without a UI,
//! loads the installed plugins and runs one plugin source on its own canvas.
//! Ferrous talks to it with JSON lines on stdin/stdout (list types, create,
//! properties, update, button clicks) and receives the source's video
//! (BGRA) and audio (48 kHz stereo float) over a loopback socket.
//!
//! A helper process keeps a crashing plugin from taking Ferrous down: the
//! source goes offline and the engine restarts it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use parking_lot::Mutex;

pub mod protocol;
pub use protocol::*;

mod settings;
pub use settings::{merge_settings, parse_settings};

mod types;
pub use types::{
    classify, normalise, refresh_source_types, scan, source_types, HostState, Reason, Scan,
    Snapshot, SourceType, TypesCache, ERROR_TTL, MAX_SOURCE_TYPES,
};

/// The helper next to Ferrous's executable.
pub fn host_path() -> PathBuf {
    if let Some(p) = std::env::var_os("FERROUS_OBS_HOST") {
        return p.into();
    }
    let name = if cfg!(windows) {
        "ferrous-obs-host.exe"
    } else {
        "ferrous-obs-host"
    };
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(name)))
        .unwrap_or_else(|| name.into())
}

/// Where OBS is installed (`FERROUS_OBS_DIR`, else the first standard location with an `obs.dll`).
///
/// An explicit `FERROUS_OBS_DIR` is returned as given (the host reports a bad one); the standard
/// locations are only accepted when `bin\64bit\obs.dll` exists. The registry is not consulted: the
/// keys the OBS installer writes were not verified.
pub fn obs_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("FERROUS_OBS_DIR") {
        return Some(d.into());
    }
    #[cfg(windows)]
    {
        find_obs_dir(&|name| std::env::var_os(name), &|p| {
            p.join("bin").join("64bit").join("obs.dll").exists()
        })
    }
    #[cfg(not(windows))]
    {
        [
            "/usr/lib/x86_64-linux-gnu/libobs.so.0",
            "/usr/lib/libobs.so.0",
            "/usr/lib64/libobs.so.0",
        ]
        .iter()
        .find(|p| Path::new(p).exists())
        .map(|_| PathBuf::from("/usr"))
    }
}

/// The places a Windows OBS install lives, in the order they are tried: the machine-wide install
/// (`%ProgramFiles%`, `%ProgramW6432%`), a per-user install (`%LOCALAPPDATA%\Programs`,
/// `%LOCALAPPDATA%`) and the default Steam library. `env` reads one environment variable.
///
/// Pure so the order is testable on any machine. Duplicates are removed, order kept.
pub fn obs_dir_candidates(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for var in ["ProgramFiles", "ProgramW6432"] {
        if let Some(v) = env(var) {
            push(PathBuf::from(v).join("obs-studio"));
        }
    }
    if let Some(v) = env("LOCALAPPDATA") {
        let v = PathBuf::from(v);
        push(v.join("Programs").join("obs-studio"));
        push(v.join("obs-studio"));
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(v) = env(var) {
            push(
                PathBuf::from(v)
                    .join("Steam")
                    .join("steamapps")
                    .join("common")
                    .join("OBS Studio"),
            );
        }
    }
    out
}

/// The first of [`obs_dir_candidates`] for which `has_obs` holds.
pub fn find_obs_dir(
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    has_obs: &dyn Fn(&std::path::Path) -> bool,
) -> Option<PathBuf> {
    obs_dir_candidates(env).into_iter().find(|d| has_obs(d))
}

/// The per-user OBS plugin folder (`%APPDATA%\obs-studio\plugins`; `~/.config/obs-studio/plugins`
/// off Windows), or `None` when the base variable is not set. The layout inside is
/// `<name>\bin\64bit\<name>.dll` with data in `<name>\data` (an OBS convention that was not
/// verified against OBS here; see `user_plugin_dirs`).
pub fn user_plugins_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    base.map(|b| b.join("obs-studio").join("plugins"))
}

/// One per-user plugin: where its binaries and its data live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPluginDirs {
    pub name: String,
    /// `<root>/<name>/bin/64bit`, the folder the host loads modules from.
    pub bin: PathBuf,
    /// `<root>/<name>/data`, what the plugin's `obs_module_file` resolves against.
    pub data: PathBuf,
}

/// The plugins installed under `root`, sorted by folder name. A folder without `bin/64bit` is not a
/// plugin and is skipped; a missing `root` is an empty list (most machines have no per-user plugins).
pub fn user_plugin_dirs(root: &std::path::Path) -> Vec<UserPluginDirs> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut plugins: Vec<UserPluginDirs> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let bin = e.path().join("bin").join("64bit");
            bin.is_dir().then(|| UserPluginDirs {
                data: e.path().join("data"),
                bin,
                name,
            })
        })
        .collect();
    plugins.sort_by(|a, b| a.name.cmp(&b.name));
    plugins
}

/// How long a command waits for its reply.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The host did not answer in time (or its reply channel closed: it exited).
///
/// The text is unchanged from the plain `anyhow!` it replaces, so every existing message stays
/// the same; the type exists so a caller can tell "the host is not answering" from "the host said
/// no" without matching on words: `err.downcast_ref::<RequestTimeout>().is_some()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestTimeout;

impl std::fmt::Display for RequestTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the OBS plugin host didn't answer")
    }
}

impl std::error::Error for RequestTimeout {}

/// How long the host may take to say `Ready` (libobs plus every plugin load).
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// The OBS source name used when a caller doesn't give one.
///
/// [`ObsSource::start`] can't know an item's name; [`ObsSource::start_named`] is the entry point that
/// carries one. Kept here so the fallback is one constant, not a string at the call site.
pub const DEFAULT_SOURCE_NAME: &str = "Ferrous Studio";

/// State of the one request/reply exchange in flight.
///
/// The host answers commands in order, one at a time, on one reply channel, so holding this across the
/// whole write+wait is what makes a pair atomic: another caller can neither write in between nor take
/// the reply. Correlation ids would need a protocol change on both sides and would buy nothing, since
/// the host cannot process two commands at once (`tools/obs-host/src/main.rs`'s command loop).
#[derive(Default)]
struct Exchange {
    /// Replies still owed by earlier requests that timed out. They arrive before this request's own
    /// reply (the host is in-order), so they are discarded rather than handed to this caller.
    stale: usize,
}

/// When the host's last video frame arrived, readable without a lock.
///
/// `last_ms` is milliseconds since `started`, plus one so that 0 means "no frame yet".
struct FrameClock {
    started: Instant,
    last_ms: AtomicU64,
}

impl FrameClock {
    fn new() -> FrameClock {
        FrameClock {
            started: Instant::now(),
            last_ms: AtomicU64::new(0),
        }
    }

    fn mark(&self) {
        let ms = self.started.elapsed().as_millis() as u64 + 1;
        self.last_ms.store(ms, Ordering::Relaxed);
    }

    /// Time since the last frame at `now`; `None` before the first one.
    fn age(&self, now: Instant) -> Option<Duration> {
        match self.last_ms.load(Ordering::Relaxed) {
            0 => None,
            ms => Some(now.saturating_duration_since(self.started + Duration::from_millis(ms - 1))),
        }
    }
}

/// A running host process.
pub struct Host {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    replies: Mutex<std::sync::mpsc::Receiver<Reply>>,
    /// Held for one whole request/reply pair; see [`Exchange`].
    exchange: Mutex<Exchange>,
    alive: Arc<AtomicBool>,
    pub latest: Arc<Mutex<Option<VideoFrame>>>,
    /// When the last frame arrived; see [`Host::frame_age`].
    clock: Arc<FrameClock>,
    /// libobs's version string from the host's `Ready`; empty until then.
    version: Mutex<String>,
    /// Identifies this host process among every host Ferrous has started (see [`Reply::Created`]'s
    /// `source_id`). Never reused, so a reply that carries an older epoch cannot be mistaken for this
    /// host's.
    epoch: u64,
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Hands out a fresh [`Host::epoch`] per spawned host.
static HOST_EPOCH: AtomicU64 = AtomicU64::new(0);

pub type AudioSink = Arc<dyn Fn(&[f32]) + Send + Sync>;

impl Host {
    /// Starts a host (with a media connection if `audio`/video are wanted).
    pub fn spawn(audio: Option<AudioSink>) -> anyhow::Result<Arc<Host>> {
        let exe = host_path();
        let obs = obs_dir()
            .ok_or_else(|| anyhow!("OBS Studio isn't installed (or set FERROUS_OBS_DIR)"))?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let mut command = Command::new(&exe);
        // The host is a console program and the app has no console to share with it: without this
        // Windows opens a blank one, which flashed up the first time Add Source was opened.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        let mut child = command
            .arg("--obs-dir")
            .arg(&obs)
            .arg("--media-port")
            .arg(port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // libobs logs a lot; keep it out of Ferrous's console but on disk for support.
            .stderr(
                std::fs::File::create(std::env::temp_dir().join("ferrous-obs-host.log"))
                    .map(Stdio::from)
                    .unwrap_or(Stdio::null()),
            )
            .spawn()
            .with_context(|| format!("starting {}", exe.display()))?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let alive = Arc::new(AtomicBool::new(true));
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let alive = alive.clone();
            std::thread::Builder::new()
                .name("obs-host-control".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        match serde_json::from_str::<Reply>(&line) {
                            Ok(r) => {
                                if tx.send(r).is_err() {
                                    break;
                                }
                            }
                            Err(_) => log::info!("obs-host: {line}"),
                        }
                    }
                    alive.store(false, Ordering::Relaxed);
                })?;
        }
        let latest = Arc::new(Mutex::new(None));
        let clock = Arc::new(FrameClock::new());
        {
            let (latest, alive, clock) = (latest.clone(), alive.clone(), clock.clone());
            // Non-blocking accept: a host that dies before connecting must not leave this thread
            // blocked in `accept` for the rest of the process (five restarts would leak five).
            listener.set_nonblocking(true)?;
            std::thread::Builder::new()
                .name("obs-host-media".into())
                .spawn(move || {
                    let sock = loop {
                        match listener.accept() {
                            Ok((s, _)) => break s,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                if !alive.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(_) => return,
                        }
                    };
                    let _ = sock.set_nonblocking(false);
                    media_loop(sock, latest, audio, clock);
                    alive.store(false, Ordering::Relaxed);
                })?;
        }
        let host = Arc::new(Host {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            replies: Mutex::new(rx),
            exchange: Mutex::new(Exchange::default()),
            alive,
            latest,
            clock,
            version: Mutex::new(String::new()),
            epoch: HOST_EPOCH.fetch_add(1, Ordering::Relaxed) + 1,
        });
        // The host says hello once libobs is up (loading plugins takes a moment).
        match host.wait_reply(READY_TIMEOUT)? {
            Reply::Ready { version } => {
                log::info!("OBS plugin host ready (libobs {version})");
                *host.version.lock() = version;
            }
            Reply::Error { message } => bail!("OBS plugin host: {message}"),
            other => bail!("unexpected reply {other:?}"),
        }
        Ok(host)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed) && matches!(self.child.lock().try_wait(), Ok(None))
    }

    pub fn pid(&self) -> u32 {
        self.child.lock().id()
    }

    /// This host's start epoch (see [`Reply::Created`]'s `source_id`).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// libobs's version string as the host reported it at `Ready` (for example `30.2.3`).
    pub fn version(&self) -> String {
        self.version.lock().clone()
    }

    /// Time since this host last delivered a video frame; `None` if it never has. Never blocks. A host
    /// that is alive but not producing pictures shows up here as an age that keeps growing.
    pub fn frame_age(&self) -> Option<Duration> {
        self.clock.age(Instant::now())
    }

    /// Time since this host was started (the clock `frame_age` counts from).
    pub fn uptime(&self) -> Duration {
        self.clock.started.elapsed()
    }

    fn wait_reply(&self, timeout: Duration) -> anyhow::Result<Reply> {
        self.replies
            .lock()
            .recv_timeout(timeout)
            .map_err(|_| anyhow::Error::new(RequestTimeout))
    }

    /// Sends a command and waits for its reply.
    ///
    /// One request/reply pair at a time: the caller holds [`Host::exchange`] across the write and the
    /// wait, so two threads can never interleave a pair (the shared reply channel would otherwise let
    /// one take the other's reply, or the engine worker's settings update take a properties reply).
    /// The exchange lock is held for at most [`REQUEST_TIMEOUT`] and never while blocking on anything
    /// else, so it cannot join a lock cycle with the worker.
    pub fn request(&self, cmd: &Command_) -> anyhow::Result<Reply> {
        let mut exchange = self.exchange.lock();
        let line = serde_json::to_string(cmd)? + "\n";
        // The stdin lock is released before waiting: `Drop` sends `quit` from another thread and must
        // not be stuck behind a request that is waiting for its reply (it kills after 2 s anyway).
        self.stdin
            .lock()
            .write_all(line.as_bytes())
            .context("the OBS plugin host has stopped")?;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.wait_reply(left) {
                // Owed to an earlier request that timed out. The host answers in order, so this
                // cannot be this caller's reply; drop it and keep waiting for the real one.
                Ok(_) if exchange.stale > 0 => exchange.stale -= 1,
                Ok(Reply::Error { message }) => return Err(anyhow!(message)),
                Ok(r) => return Ok(r),
                Err(e) => {
                    // The reply may still arrive after the timeout. Count it so the next request
                    // discards it instead of taking a stale reply; only one request can be in flight
                    // (we hold `exchange`), so exactly one reply is owed per timeout.
                    exchange.stale += 1;
                    return Err(e);
                }
            }
        }
    }

    pub fn list(&self) -> anyhow::Result<(Vec<TypeInfo>, Vec<TypeInfo>)> {
        match self.request(&Command_::List)? {
            Reply::Types { inputs, filters } => Ok((inputs, filters)),
            r => Err(anyhow!("unexpected reply {r:?}")),
        }
    }

    pub fn properties(&self) -> anyhow::Result<(Vec<Property>, serde_json::Value)> {
        match self.request(&Command_::Properties)? {
            Reply::Properties {
                properties,
                settings,
            } => Ok((properties, settings)),
            r => Err(anyhow!("unexpected reply {r:?}")),
        }
    }

    pub fn update(&self, settings: &serde_json::Value) -> anyhow::Result<()> {
        self.request(&Command_::Update {
            settings: settings.clone(),
        })
        .map(|_| ())
    }

    pub fn click(&self, property: &str) -> anyhow::Result<()> {
        self.request(&Command_::Click {
            property: property.into(),
        })
        .map(|_| ())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Stops the media thread's accept loop if it never connected; a connected one ends at EOF.
        self.alive.store(false, Ordering::Relaxed);
        let _ = self.stdin.lock().write_all(b"{\"cmd\":\"quit\"}\n");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut c = self.child.lock();
        while Instant::now() < deadline {
            if let Ok(Some(_)) = c.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn media_loop(
    mut sock: TcpStream,
    latest: Arc<Mutex<Option<VideoFrame>>>,
    audio: Option<AudioSink>,
    clock: Arc<FrameClock>,
) {
    let _ = sock.set_nodelay(true);
    let mut head = [0u8; MEDIA_HEADER];
    // One picture buffer, reused: a fresh `vec![0u8; n]` every frame zeroes 8.29 MB at 1080p only
    // to overwrite it with the socket read. The pool hands the last frame back once the engine has
    // let go of it, and allocates when a consumer still holds one (`AUDIT-CPU` #16).
    let mut pool = ferrous_core::FramePool::default();
    loop {
        if sock.read_exact(&mut head).is_err() {
            return;
        }
        let Some(h) = MediaHeader::parse(&head) else {
            return;
        };
        let (mut buf, _) = pool.take(h.len as usize);
        if sock.read_exact(&mut buf).is_err() {
            return;
        }
        match h.kind {
            KIND_VIDEO if buf.len() == (h.width * h.height * 4) as usize => {
                let frame = VideoFrame::new(h.width, h.height, buf);
                pool.track(&frame);
                *latest.lock() = Some(frame);
                clock.mark();
            }
            KIND_AUDIO => {
                if let Some(a) = &audio {
                    let s: Vec<f32> = buf
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        .collect();
                    a(&s);
                }
            }
            _ => {}
        }
    }
}

/// Lists installed OBS plugin source and filter types (starts a host briefly).
pub fn list_types() -> anyhow::Result<(Vec<TypeInfo>, Vec<TypeInfo>)> {
    Host::spawn(None)?.list()
}

/// [`list_types`] plus the libobs version the host reported.
pub fn list_types_with_version() -> anyhow::Result<(Vec<TypeInfo>, Vec<TypeInfo>, String)> {
    let host = Host::spawn(None)?;
    let (inputs, filters) = host.list()?;
    Ok((inputs, filters, host.version()))
}

/// An OBS plugin source running in its own host.
pub struct ObsSource {
    pub host: Arc<Host>,
    /// The start this source belongs to: the host's [`Host::epoch`], as echoed by `Reply::Created`.
    source_id: u64,
}

impl ObsSource {
    /// Starts a source under the host's default name ([`DEFAULT_SOURCE_NAME`]).
    pub fn start(
        type_id: &str,
        settings: &str,
        audio: Option<AudioSink>,
    ) -> anyhow::Result<ObsSource> {
        Self::start_named(type_id, DEFAULT_SOURCE_NAME, settings, audio)
    }

    /// Starts a source named `name`: plugins that display or behave by source name see it, and two
    /// instances of one type stay distinguishable to the plugin.
    pub fn start_named(
        type_id: &str,
        name: &str,
        settings: &str,
        audio: Option<AudioSink>,
    ) -> anyhow::Result<ObsSource> {
        let host = Host::spawn(audio)?;
        let settings: serde_json::Value = if settings.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(settings)?
        };
        let epoch = host.epoch();
        let source_id = match host.request(&Command_::Create {
            id: type_id.into(),
            name: name.into(),
            settings,
            epoch,
        })? {
            Reply::Created { source_id, .. } => source_id,
            r => bail!("unexpected reply {r:?}"),
        };
        // A reply that carries a different epoch belongs to another start (an older host, or one that
        // is no longer this source's); a late reply must not be taken for this host's creation.
        if source_id != 0 && source_id != epoch {
            bail!(
                "the OBS plugin host answered for start {source_id}, not {epoch} (a late reply was ignored)"
            );
        }
        // The host can answer and exit in the same breath (a plugin that crashes on load, or a host
        // killed at that moment): that is not a start, and the caller must restart instead of
        // publishing a dead host.
        if !host.is_alive() {
            bail!("the OBS plugin host stopped while creating the source");
        }
        Ok(ObsSource { host, source_id })
    }

    /// The start epoch this source was created under (0 for a host that doesn't report one).
    pub fn source_id(&self) -> u64 {
        self.source_id
    }

    pub fn latest_frame(&self) -> Option<VideoFrame> {
        self.host.latest.lock().clone()
    }
}

/// The running host for a scene item, or `None` when the item has none (not an OBS source, not
/// started yet, restarting, gave up, or removed). Never blocks beyond the registry lock.
///
/// A host that has died but not yet been dropped is also `None`: the source's worker removes its
/// entry when it notices, and a caller must not send a request to a process that cannot answer.
pub fn live_host(item_id: u64) -> Option<Arc<Host>> {
    let host = registry().lock().get(&item_id).and_then(|w| w.upgrade())?;
    host.is_alive().then_some(host)
}

/// Live hosts by scene item, so the properties panel can talk to the running plugin.
pub fn registry() -> &'static Mutex<std::collections::HashMap<u64, std::sync::Weak<Host>>> {
    static R: std::sync::LazyLock<Mutex<std::collections::HashMap<u64, std::sync::Weak<Host>>>> =
        std::sync::LazyLock::new(Default::default);
    &R
}

#[cfg(test)]
mod tests {
    //! Unverified here: written without a compiler.
    use super::*;
    use std::ffi::OsString;

    fn env_of(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(&'static str, &'static str)> = pairs.to_vec();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(*v))
        }
    }

    #[test]
    fn the_machine_wide_install_is_tried_before_a_per_user_one() {
        let env = env_of(&[("ProgramFiles", "P"), ("LOCALAPPDATA", "L")]);
        let c = obs_dir_candidates(&env);
        assert_eq!(c[0], PathBuf::from("P").join("obs-studio"));
        assert!(c.contains(&PathBuf::from("L").join("Programs").join("obs-studio")));
        assert!(c.contains(&PathBuf::from("L").join("obs-studio")));
    }

    #[test]
    fn the_same_folder_from_two_variables_is_listed_once() {
        let env = env_of(&[("ProgramFiles", "P"), ("ProgramW6432", "P")]);
        let c = obs_dir_candidates(&env);
        assert_eq!(
            c.iter()
                .filter(|p| **p == PathBuf::from("P").join("obs-studio"))
                .count(),
            1
        );
    }

    #[test]
    fn no_variables_means_no_candidates() {
        assert!(obs_dir_candidates(&env_of(&[])).is_empty());
    }

    #[test]
    fn a_per_user_install_is_found_when_the_machine_wide_one_is_absent() {
        let env = env_of(&[("ProgramFiles", "P"), ("LOCALAPPDATA", "L")]);
        let per_user = PathBuf::from("L").join("Programs").join("obs-studio");
        let found = find_obs_dir(&env, &|p| p == per_user.as_path());
        assert_eq!(found, Some(per_user));
        assert_eq!(find_obs_dir(&env, &|_| false), None);
    }

    #[test]
    fn per_user_plugins_are_the_folders_that_have_a_64bit_bin() {
        let root =
            std::env::temp_dir().join(format!("ferrous-obs-user-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["zeta", "alpha"] {
            std::fs::create_dir_all(root.join(name).join("bin").join("64bit")).unwrap();
        }
        // Not a plugin: no bin/64bit. And a stray file at the top level.
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("readme.txt"), b"x").unwrap();
        let found = user_plugin_dirs(&root);
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
        assert_eq!(found[0].bin, root.join("alpha").join("bin").join("64bit"));
        assert_eq!(found[0].data, root.join("alpha").join("data"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_user_plugin_root_is_an_empty_list() {
        let nowhere = std::env::temp_dir().join("ferrous-obs-no-such-plugins-dir");
        assert!(user_plugin_dirs(&nowhere).is_empty());
    }

    #[test]
    fn the_frame_clock_has_no_age_until_a_frame_arrives() {
        let clock = FrameClock::new();
        assert_eq!(clock.age(Instant::now()), None);
        clock.mark();
        let age = clock.age(Instant::now() + Duration::from_secs(7)).unwrap();
        assert!(
            age >= Duration::from_secs(6) && age <= Duration::from_secs(8),
            "{age:?}"
        );
    }
}
