//! OBS plugin sources: the plugin runs on libobs in `ferrous-obs-host`.
//! Starting a host takes a few seconds (libobs loads every plugin), so it
//! starts in the background; the source shows nothing until it's ready.
//!
//! The host is a separate process on purpose, and this source owns its recovery
//! (`docs/PLUGIN-ISOLATION.md` M1): one worker thread starts the host, watches
//! it and restarts it with a bounded exponential backoff. While it restarts,
//! the last good picture is repeated for a few seconds and then replaced by an
//! offline slate, so the canvas (and every output built from it) keeps its
//! constant frame rate and never waits for a restart on the render thread.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ferrous_core::{SourceConfig, VideoFrame};
use ferrous_obs::{Host, ObsSource, Reason};
use parking_lot::{Condvar, Mutex};

use crate::{AudioSink, NoticeSink, Source, SourceNotice};

/// Restarts allowed in a row before the source gives up and waits for a manual retry.
const MAX_ATTEMPTS: u32 = 5;
/// The backoff before restart attempt N (1-based): 0.5, 1, 2, 4, 8 s.
const BACKOFF_MS: [u64; MAX_ATTEMPTS as usize] = [500, 1_000, 2_000, 4_000, 8_000];
/// A host up this long forgives the restart budget, so a crash much later starts at 0.5 s again.
const RESET_AFTER: Duration = Duration::from_secs(30);
/// How long the last good picture is repeated while a host restarts (then the offline slate).
const HOLD: Duration = Duration::from_secs(5);
/// How often the worker wakes to look at the host, the settings and the retry request.
const TICK: Duration = Duration::from_millis(250);
/// A running host that has sent no picture for this long is reported as silent. The host sends a
/// frame per libobs render pass, but sends none while the source has no size (a page still loading),
/// so this only ever says what is observed, never that the plugin is broken.
const SILENT_AFTER: Duration = Duration::from_secs(5);
/// A running host that has never sent a picture this long after it started is reported the same way.
const NO_PICTURE_AFTER: Duration = Duration::from_secs(15);

/// What the UI should say about a host that is alive but not delivering pictures, or `None` when
/// nothing is wrong (yet). Pure; `age` is [`ferrous_obs::Host::frame_age`], `uptime` its `uptime`.
fn silent_status(age: Option<Duration>, uptime: Duration) -> Option<String> {
    match age {
        Some(age) if age >= SILENT_AFTER => Some(format!(
            "OBS plugin host is running but has sent no picture for {} s",
            age.as_secs()
        )),
        None if uptime >= NO_PICTURE_AFTER => {
            Some("OBS plugin host is running but has not produced a picture yet".to_string())
        }
        _ => None,
    }
}

/// The wait before restart attempt `attempt` (1-based); attempts past the last share its delay.
fn backoff(attempt: u32) -> Duration {
    let i = attempt.clamp(1, MAX_ATTEMPTS) as usize - 1;
    Duration::from_millis(BACKOFF_MS[i])
}

/// True when no retry can change the outcome, so M1 must not spend its budget on it: the host refuses
/// an OBS outside 30-32 before libobs ever starts. The host's exact wording is
/// `libobs {version} isn't supported (OBS 30 to 32 are)` (`tools/obs-host/src/main.rs`), which
/// `Host::spawn` turns into `OBS plugin host: libobs {version} isn't supported (OBS 30 to 32 are)`.
///
/// The classification itself lives in [`ferrous_obs::classify`], so the type picker
/// (`unsupported_obs`) and this worker read one marker, not two copies of it. If the host's wording
/// changes, `the_hosts_unsupported_obs_text_is_the_one_we_classify` fails here.
fn permanent_start_error(error: &str) -> bool {
    ferrous_obs::classify(error, false) == Reason::UnsupportedObs
}

/// The restart budget: attempts are numbered from 1, and are only forgiven after the host has been
/// up for [`RESET_AFTER`] (a plugin that crashes twice in a minute keeps burning the same budget).
#[derive(Default)]
struct Restart {
    attempt: u32,
    healthy_since: Option<Instant>,
}

impl Restart {
    /// A start succeeded; remember when it became healthy.
    fn running(&mut self, now: Instant) {
        self.healthy_since = Some(now);
    }

    /// The host died or a start failed: the number of the attempt to make next.
    fn failed(&mut self) -> u32 {
        self.attempt += 1;
        self.healthy_since = None;
        self.attempt
    }

    /// Forgets the budget once the host has been healthy long enough. True when it did.
    fn expire(&mut self, now: Instant) -> bool {
        let healthy = self
            .healthy_since
            .is_some_and(|t| now.saturating_duration_since(t) >= RESET_AFTER);
        if self.attempt > 0 && healthy {
            self.attempt = 0;
            self.healthy_since = None;
            true
        } else {
            false
        }
    }

    /// The last attempt failed too: nothing more to try until `retry`.
    fn gave_up(&self) -> bool {
        self.attempt > MAX_ATTEMPTS
    }

    fn delay(&self) -> Duration {
        backoff(self.attempt)
    }

    fn reset(&mut self) {
        self.attempt = 0;
        self.healthy_since = None;
    }
}

/// What the worker is doing with the host. Only [`State::Running`] holds one.
enum State {
    Starting,
    Running(ObsSource),
    /// Waiting out a backoff; `attempt` is the attempt it precedes.
    Backoff {
        attempt: u32,
        until: Instant,
    },
    /// Gave up after [`MAX_ATTEMPTS`]; only `retry` leaves this state.
    Failed,
    /// The source was dropped; nothing is running.
    Stopped,
}

/// The settings patch waiting to be applied, plus the stop and retry signals. Only one entry is
/// kept: patches that arrive before the worker picks one up are merged into it
/// ([`ferrous_obs::merge_settings`]), so the newest value of every key wins and no key an earlier
/// patch carried is lost.
#[derive(Default)]
struct Pending {
    latest: Option<serde_json::Value>,
    retry: bool,
    stopped: bool,
}

/// Why the worker woke up.
enum Wake {
    Settings(serde_json::Value),
    Retry,
    Timeout,
    Stop,
}

/// Bounded "latest settings" mailbox shared by `update`, `retry`, `Drop` and the worker.
#[derive(Default)]
struct Mailbox {
    pending: Mutex<Pending>,
    ready: Condvar,
}

impl Mailbox {
    /// Queues a settings patch, merged over any older one that hasn't been applied yet.
    fn post(&self, settings: serde_json::Value) {
        let mut p = self.pending.lock();
        if p.stopped {
            return;
        }
        p.latest = Some(match p.latest.take() {
            Some(older) => ferrous_obs::merge_settings(&older, &settings),
            None => settings,
        });
        self.ready.notify_one();
    }

    /// Asks the worker to try again from scratch, even after it gave up.
    fn retry(&self) {
        let mut p = self.pending.lock();
        if p.stopped {
            return;
        }
        p.retry = true;
        self.ready.notify_all();
    }

    /// Waits until there is something to do, or `timeout` passes.
    fn wait(&self, timeout: Duration) -> Wake {
        let mut p = self.pending.lock();
        let deadline = Instant::now() + timeout;
        loop {
            if p.stopped {
                return Wake::Stop;
            }
            if p.retry {
                p.retry = false;
                return Wake::Retry;
            }
            if let Some(v) = p.latest.take() {
                return Wake::Settings(v);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Wake::Timeout;
            }
            self.ready.wait_for(&mut p, left);
        }
    }

    fn stop(&self) {
        let mut p = self.pending.lock();
        p.stopped = true;
        p.latest = None;
        p.retry = false;
        self.ready.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.pending.lock().stopped
    }

    #[cfg(test)]
    fn take(&self) -> Option<serde_json::Value> {
        self.pending.lock().latest.take()
    }
}

/// The state a render thread reads (`latest_frame`, `status`) and the worker writes.
struct Inner {
    state: State,
    /// The newest picture from a live host, and when it arrived.
    held: Option<(VideoFrame, Instant)>,
    /// Built once per size: what the source shows when there is no live picture.
    placeholder: Option<VideoFrame>,
    /// What the UI shows (source_info) while the source isn't running.
    status: Option<String>,
}

impl Inner {
    fn new() -> Self {
        Self {
            state: State::Starting,
            held: None,
            placeholder: None,
            status: None,
        }
    }

    /// The last good picture while it is still fresh, otherwise the offline slate. Never blocks.
    fn picture(&mut self) -> Option<VideoFrame> {
        let now = Instant::now();
        let (w, h) = {
            let (frame, at) = self.held.as_ref()?;
            if now.saturating_duration_since(*at) < HOLD {
                return Some(frame.clone());
            }
            (frame.width, frame.height)
        };
        let cached = self
            .placeholder
            .as_ref()
            .is_some_and(|p| p.width == w && p.height == h);
        if !cached {
            self.placeholder = Some(placeholder(w, h));
        }
        self.placeholder.clone()
    }

    /// The status line for the UI; during a backoff it also says when the next attempt is due.
    fn status(&self) -> Option<String> {
        match &self.state {
            State::Backoff { attempt, until } => {
                let left = until
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32();
                Some(match &self.status {
                    Some(s) => format!("{s}, next in {left:.1} s"),
                    None => format!(
                        "OBS plugin host restarting (attempt {attempt}/{}), next in {left:.1} s",
                        MAX_ATTEMPTS
                    ),
                })
            }
            // No restart state to report: say so when the live host has gone quiet. The last picture
            // stays on screen (it is not replaced by the offline slate), so without this line a
            // frozen plugin looks healthy.
            State::Running(source) if self.status.is_none() => {
                silent_status(source.host.frame_age(), source.host.uptime())
            }
            _ => self.status.clone(),
        }
    }
}

/// The offline slate: a dark frame with a lighter border, so "the plugin is restarting" is visibly
/// different from a plugin that renders black. Built once per size.
fn placeholder(width: u32, height: u32) -> VideoFrame {
    const BORDER: u32 = 2;
    let (w, h) = (width as usize, height as usize);
    let mut data = vec![0u8; w * h * 4];
    for px in data.as_chunks_mut::<4>().0.iter_mut() {
        *px = [0x1c, 0x1c, 0x1c, 0xff];
    }
    let b = BORDER as usize;
    for y in 0..h {
        for x in 0..w {
            if x < b || y < b || x + b >= w || y + b >= h {
                let i = (y * w + x) * 4;
                data[i..i + 4].copy_from_slice(&[0x40, 0x40, 0x40, 0xff]);
            }
        }
    }
    VideoFrame::new(width, height, data)
}

/// A source backed by an OBS plugin.
pub struct ObsPluginSource {
    inner: Arc<Mutex<Inner>>,
    pending: Arc<Mailbox>,
    worker: Option<JoinHandle<()>>,
    item_id: u64,
}

impl ObsPluginSource {
    /// Starts an OBS plugin source.
    pub fn start(
        type_id: &str,
        settings: &str,
        audio: Option<AudioSink>,
        item_id: u64,
        notice: Option<NoticeSink>,
    ) -> anyhow::Result<Self> {
        if ferrous_obs::obs_dir().is_none() {
            anyhow::bail!("OBS Studio isn't installed (OBS plugin sources run on its libobs)");
        }
        if !ferrous_obs::host_path().exists() {
            anyhow::bail!("ferrous-obs-host is missing next to Ferrous Studio");
        }
        let settings = ferrous_obs::parse_settings(settings).map_err(anyhow::Error::msg)?;
        let inner = Arc::new(Mutex::new(Inner::new()));
        let pending = Arc::new(Mailbox::default());
        let worker = {
            let w = Worker {
                type_id: type_id.to_string(),
                settings,
                audio,
                item_id,
                inner: inner.clone(),
                pending: pending.clone(),
                notice,
                has_run: false,
            };
            // One long-lived worker starts the host and keeps it alive for as long as the source
            // lives. Restarts happen inside it: the engine never sees a dead source, and no thread is
            // spawned per crash.
            std::thread::Builder::new()
                .name("obs-plugin".into())
                .spawn(move || w.run())?
        };
        Ok(Self {
            inner,
            pending,
            worker: Some(worker),
            item_id,
        })
    }

    /// The running host, for the properties panel.
    pub fn host(&self) -> Option<Arc<Host>> {
        match &self.inner.lock().state {
            State::Running(s) => Some(s.host.clone()),
            _ => None,
        }
    }
}

/// Owns one source's host for its whole life: start, watch, restart, give up, retry.
struct Worker {
    type_id: String,
    settings: serde_json::Value,
    audio: Option<AudioSink>,
    item_id: u64,
    inner: Arc<Mutex<Inner>>,
    pending: Arc<Mailbox>,
    notice: Option<NoticeSink>,
    /// A host has been published at least once: a later start is a recovery, and says so.
    has_run: bool,
}

impl Worker {
    fn run(mut self) {
        let mut restart = Restart::default();
        let mut host: Option<Arc<Host>> = None;
        'source: loop {
            if self.pending.is_stopped() {
                break;
            }
            self.begin_start(restart.attempt);
            let started = match ObsSource::start(
                &self.type_id,
                &self.settings.to_string(),
                self.audio_sink(),
            ) {
                // A host that answered the creation and then exited is not a start.
                Ok(s) if s.host.is_alive() => Ok(s),
                Ok(_) => Err(anyhow::anyhow!(
                    "the OBS plugin host stopped while the source was being created"
                )),
                Err(e) => Err(e),
            };
            // A failure no retry can change: skip the backoff and the rest of the budget below.
            let mut permanent = false;
            match started {
                Ok(source) => {
                    if self.pending.is_stopped() {
                        break;
                    }
                    host = Some(source.host.clone());
                    self.publish(source, restart.attempt);
                    restart.running(Instant::now());
                    // Serve until the host dies or the source is dropped. Settings are applied live;
                    // a failed update means nothing more than a log line.
                    loop {
                        match self.pending.wait(TICK) {
                            Wake::Stop => break 'source,
                            Wake::Settings(v) => {
                                self.settings = ferrous_obs::merge_settings(&self.settings, &v);
                                if let Some(h) = &host {
                                    if let Err(e) = h.update(&self.settings) {
                                        log::warn!("OBS plugin update: {e:#}");
                                    }
                                }
                            }
                            Wake::Retry | Wake::Timeout => {}
                        }
                        if restart.expire(Instant::now()) {
                            self.set_status(None);
                        }
                        if host.as_ref().is_some_and(|h| !h.is_alive()) {
                            break;
                        }
                    }
                    // The host died: forget it so the properties panel can't reach a dead process.
                    self.drop_host(&mut host);
                    if self.pending.is_stopped() {
                        break;
                    }
                    self.note_failure(&mut restart, "the host process stopped");
                }
                Err(e) => {
                    if self.pending.is_stopped() {
                        break;
                    }
                    log::warn!("OBS plugin source {}: {e:#}", self.type_id);
                    let msg = format!("{e:#}");
                    if permanent_start_error(&msg) {
                        // The host refuses this OBS before libobs starts, so five starts a second
                        // apart would spawn five processes and spend ~15 s saying the same thing.
                        // Say it once and stay failed; `retry` starts over with a full budget (a user
                        // may install a supported OBS and press Retry).
                        self.permanent_failure(&msg);
                        permanent = true;
                    } else {
                        self.note_failure(&mut restart, &msg);
                    }
                }
            }
            if !self.pending.is_stopped() && (permanent || restart.gave_up()) {
                // Out of attempts (or out of luck): stay offline, keep the newest settings, wait for
                // a retry. The budget starts over either way, so a permanent failure's retry gets the
                // same five attempts as any other.
                restart.reset();
                loop {
                    match self.pending.wait(TICK) {
                        Wake::Stop => break 'source,
                        Wake::Retry => break,
                        Wake::Settings(v) => {
                            self.settings = ferrous_obs::merge_settings(&self.settings, &v)
                        }
                        Wake::Timeout => {}
                    }
                }
                continue;
            }
            // Backoff before the next attempt (a retry request skips the remaining wait).
            let deadline = Instant::now() + restart.delay();
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match self.pending.wait(left.min(TICK)) {
                    Wake::Stop => break 'source,
                    Wake::Retry => {
                        restart.reset();
                        break;
                    }
                    Wake::Settings(v) => {
                        self.settings = ferrous_obs::merge_settings(&self.settings, &v)
                    }
                    Wake::Timeout => {}
                }
            }
        }
        self.drop_host(&mut host);
        let mut inner = self.inner.lock();
        inner.state = State::Stopped;
        inner.status = None;
    }

    fn audio_sink(&self) -> Option<ferrous_obs::AudioSink> {
        self.audio.as_ref().map(|a| {
            let a = a.clone();
            let f: ferrous_obs::AudioSink = Arc::new(move |s: &[f32]| a(s));
            f
        })
    }

    /// Marks the state before a start, so the UI can show "starting (attempt N/5)".
    fn begin_start(&self, attempt: u32) {
        let status = if attempt > 0 {
            Some(format!(
                "OBS plugin host starting (attempt {attempt}/{})",
                MAX_ATTEMPTS
            ))
        } else if self.has_run {
            // A manual retry, or a restart after a settings change: the source is offline until the
            // host is up, so say so (a source's very first start stays quiet, like any slow source).
            Some("OBS plugin host starting".to_string())
        } else {
            None
        };
        let mut inner = self.inner.lock();
        // Taking the state also drops any host that was left over (there shouldn't be one).
        inner.state = State::Starting;
        inner.status = status;
    }

    /// Publishes a successfully started host: the registry entry the properties panel uses, the state
    /// the render thread reads, and an event when this was a restart.
    fn publish(&mut self, source: ObsSource, attempt: u32) {
        self.has_run = true;
        let host = source.host.clone();
        {
            let mut inner = self.inner.lock();
            inner.state = State::Running(source);
            inner.status = None;
        }
        if self.item_id != 0 {
            ferrous_obs::registry()
                .lock()
                .insert(self.item_id, Arc::downgrade(&host));
        }
        if attempt > 0 {
            self.notice(SourceNotice::Info(format!(
                "OBS plugin {}: host restarted (attempt {}/{})",
                self.type_id, attempt, MAX_ATTEMPTS
            )));
        }
    }

    /// A start failed (or a host died): back off, or give up once the budget is spent.
    fn note_failure(&self, restart: &mut Restart, error: &str) {
        let attempt = restart.failed();
        let message = if restart.gave_up() {
            format!(
                "OBS plugin {}: host failed {} times ({error})",
                self.type_id, MAX_ATTEMPTS
            )
        } else {
            format!(
                "OBS plugin {}: host restarting (attempt {}/{})",
                self.type_id, attempt, MAX_ATTEMPTS
            )
        };
        let status = if restart.gave_up() {
            format!("{message} — retry the source when the plugin is fixed")
        } else {
            message.clone()
        };
        {
            let mut inner = self.inner.lock();
            inner.state = if restart.gave_up() {
                State::Failed
            } else {
                State::Backoff {
                    attempt,
                    until: Instant::now() + restart.delay(),
                }
            };
            inner.status = Some(status);
        }
        log::warn!("{message}: {error}");
        self.notice(if restart.gave_up() {
            SourceNotice::Error(format!("{message}; waiting for a retry"))
        } else {
            SourceNotice::Error(format!("{message}: {error}"))
        });
    }

    /// A start failed for a reason no retry can change: report it once, stay failed, and leave the
    /// source to `retry` (which starts the budget over). The host's own text is kept — it names the
    /// libobs version and the supported range — and the "host failed" stem is kept so the UI's
    /// `failed` classification (Retry enabled) still matches.
    fn permanent_failure(&mut self, error: &str) {
        // Nothing was published, but the next start is a retry: it should say "starting", not go
        // quiet, like any other recovery.
        self.has_run = true;
        let message = format!(
            "OBS plugin {}: host failed ({error}) — install a supported OBS, then retry the source",
            self.type_id
        );
        {
            let mut inner = self.inner.lock();
            inner.state = State::Failed;
            inner.status = Some(message.clone());
        }
        log::warn!("{message}");
        self.notice(SourceNotice::Error(format!(
            "{message}; waiting for a retry"
        )));
    }

    /// Drops the host (on this thread) and its registry entry, if the entry is still ours.
    fn drop_host(&self, host: &mut Option<Arc<Host>>) {
        let Some(h) = host.take() else { return };
        if self.item_id != 0 {
            let weak = Arc::downgrade(&h);
            let mut registry = ferrous_obs::registry().lock();
            if registry.get(&self.item_id).is_some_and(|w| w.ptr_eq(&weak)) {
                registry.remove(&self.item_id);
            }
        }
        {
            let mut inner = self.inner.lock();
            // Drop the ObsSource (and with it the only other strong handle) before the host itself.
            if matches!(inner.state, State::Running(_)) {
                inner.state = State::Starting;
            }
        }
        drop(h);
    }

    fn set_status(&self, status: Option<String>) {
        self.inner.lock().status = status;
    }

    fn notice(&self, n: SourceNotice) {
        if let Some(sink) = &self.notice {
            sink(n);
        }
    }
}

impl Drop for ObsPluginSource {
    fn drop(&mut self) {
        // Stop first: the common case is a worker waiting for settings, which
        // wakes at once, so this is a real join and nothing is left behind.
        self.pending.stop();
        if let Some(t) = self.worker.take() {
            // A worker still inside `ObsSource::start` is blocked in libobs
            // for up to a few seconds and can't be interrupted. Wait briefly
            // rather than stalling the engine's source loop, then let it
            // finish on its own: it checks `stopped` before registering the
            // host and drops whatever it started.
            let deadline = Instant::now() + Duration::from_millis(250);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
        if self.item_id != 0 {
            ferrous_obs::registry().lock().remove(&self.item_id);
        }
    }
}

impl Source for ObsPluginSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        let mut inner = self.inner.lock();
        let host = match &inner.state {
            State::Running(s) => Some(s.host.clone()),
            _ => None,
        };
        if let Some(host) = host {
            // Cloning a `VideoFrame` is an `Arc` bump, so holding it costs nothing.
            if let Some(frame) = host.latest.lock().clone() {
                inner.held = Some((frame.clone(), Instant::now()));
                return Some(frame);
            }
        }
        inner.picture()
    }

    /// Always true: a host crash is this source's own business now. Reporting the source dead would
    /// make the engine recreate it on a 2 s timer, which is exactly the unbounded restart M1 removes
    /// (and it would throw away the picture being held). `status` says what is happening instead.
    fn is_alive(&self) -> bool {
        true
    }

    fn status(&self) -> Option<String> {
        self.inner.lock().status()
    }

    fn pids(&self) -> Vec<u32> {
        self.host().map(|h| vec![h.pid()]).unwrap_or_default()
    }

    fn retry(&mut self) -> bool {
        self.pending.retry();
        true
    }

    fn update(&mut self, config: &SourceConfig) -> bool {
        let SourceConfig::ObsPlugin { settings, .. } = config else {
            return false;
        };
        // Settings that are not a JSON object cannot be applied. Answering `true` here would make the
        // engine record them as applied while the source kept running on the old ones: the saved
        // collection and the running source would disagree with no message anywhere. `false` makes the
        // engine recreate the source from the new config instead, where the same text fails `start`
        // with the parse error as the source's status, which is where the user can see it.
        // (`ferrous_source_update_json` refuses such text before it is stored, so this is the net
        // under a hand-edited collection file, not the normal path.)
        let Ok(v) = ferrous_obs::parse_settings(settings) else {
            log::warn!("OBS plugin update: settings are not a JSON object; recreating the source");
            return false;
        };
        // A patch onto the settings the source already has: applied live while the host runs, and kept
        // for the next start otherwise (a settings change during a restart isn't lost, and doesn't
        // make the engine recreate the source). Keys the patch doesn't carry keep their values, so a
        // caller that sends only the fields its form shows cannot wipe the hidden ones.
        self.pending.post(v);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_half_a_second_then_doubles_and_stays_at_eight() {
        let ms: Vec<u64> = (1..=MAX_ATTEMPTS)
            .map(|a| backoff(a).as_millis() as u64)
            .collect();
        assert_eq!(ms, vec![500, 1_000, 2_000, 4_000, 8_000]);
        // Out-of-range attempts share the last step (they never happen; this keeps it total).
        assert_eq!(backoff(0), Duration::from_millis(500));
        assert_eq!(backoff(9), Duration::from_millis(8_000));
    }

    #[test]
    fn the_hosts_unsupported_obs_text_is_the_one_we_classify() {
        // `permanent_start_error` keys off `ferrous_obs::classify`'s marker, and the marker is only
        // right while the host says the same words. The host's own line is pinned here, so changing
        // either side fails this test instead of quietly costing five host starts again.
        let host = include_str!("../../../tools/obs-host/src/main.rs");
        assert!(
            host.contains("isn't supported (OBS 30 to 32 are)"),
            "the host's unsupported-OBS wording changed; keep `permanent_start_error` in step"
        );
        // What `Host::spawn` reports after the host's `bail!` (the prefix is `Host::spawn`'s).
        assert!(permanent_start_error(
            "OBS plugin host: libobs 33.0.0 isn't supported (OBS 30 to 32 are)"
        ));
        assert!(permanent_start_error(
            "OBS plugin host: libobs 29.1 isn't supported (OBS 30 to 32 are)"
        ));
    }

    #[test]
    fn every_other_start_failure_still_takes_the_retry_path() {
        // The M1 path is unchanged for these: a crash, a timeout, a missing plugin, a silent host and
        // a missing OBS must all still be retried (progress is possible for each of them).
        for text in [
            "the OBS plugin host stopped while the source was being created",
            "the host process stopped",
            "the OBS plugin host didn't answer",
            "OBS plugin host: obs_startup failed",
            "the OBS plugin host has stopped",
            "OBS plugin host: unknown source type 'nope'",
        ] {
            assert!(!permanent_start_error(text), "{text}");
        }
    }

    #[test]
    fn five_failed_starts_exhaust_the_budget() {
        let mut r = Restart::default();
        for attempt in 1..=MAX_ATTEMPTS {
            assert_eq!(r.failed(), attempt);
            assert!(!r.gave_up(), "attempt {attempt} still has the next one");
        }
        assert_eq!(r.failed(), MAX_ATTEMPTS + 1);
        assert!(r.gave_up());
        // A retry starts the budget over.
        r.reset();
        assert!(!r.gave_up());
        assert_eq!(r.failed(), 1);
    }

    #[test]
    fn a_healthy_run_forgives_the_budget_after_thirty_seconds() {
        let mut r = Restart::default();
        r.failed();
        r.failed();
        assert_eq!(r.attempt, 2);
        let now = Instant::now();
        r.running(now);
        assert!(!r.expire(now + Duration::from_secs(29)), "not yet healthy");
        assert_eq!(r.attempt, 2, "the budget is kept during the grace");
        assert!(r.expire(now + Duration::from_secs(31)));
        assert_eq!(r.attempt, 0);
        assert_eq!(r.delay(), Duration::from_millis(500));
    }

    #[test]
    fn a_second_crash_after_recovery_continues_the_budget() {
        let mut r = Restart::default();
        assert_eq!(r.failed(), 1);
        r.running(Instant::now());
        // Up for a second, then dead again: the next attempt is 2, so the delay is 1 s.
        assert_eq!(r.failed(), 2);
        assert_eq!(r.delay(), Duration::from_secs(1));
    }

    fn inner_with_held(at: Instant) -> Inner {
        let frame = VideoFrame::new(8, 6, vec![7u8; 8 * 6 * 4]);
        Inner {
            state: State::Starting,
            held: Some((frame, at)),
            placeholder: None,
            status: None,
        }
    }

    #[test]
    fn the_last_picture_is_repeated_while_the_host_restarts() {
        let now = Instant::now();
        let mut inner = inner_with_held(now);
        let f = inner.picture().expect("the held picture");
        assert_eq!((f.width, f.height), (8, 6));
        assert_eq!(f.data[0], 7);
    }

    #[test]
    fn the_picture_becomes_the_offline_slate_after_five_seconds() {
        let now = Instant::now();
        let mut inner = inner_with_held(now - HOLD - Duration::from_millis(1));
        let f = inner.picture().expect("the slate");
        assert_eq!((f.width, f.height), (8, 6), "same size as the last picture");
        assert_ne!(f.data[0], 7, "not the held picture");
        // The corner pixel is the lighter border; the middle is the dark slate.
        assert_eq!(&f.data[0..4], &[0x40, 0x40, 0x40, 0xff]);
        let i = (3 * 8 + 4) * 4;
        assert_eq!(&f.data[i..i + 4], &[0x1c, 0x1c, 0x1c, 0xff]);
        // Built once: repeated reads reuse the same frame.
        let again = inner.picture().unwrap();
        assert!(Arc::ptr_eq(&f.data, &again.data));
    }

    #[test]
    fn nothing_is_shown_before_the_first_picture() {
        let mut inner = Inner::new();
        assert!(inner.picture().is_none());
    }

    #[test]
    fn newer_settings_replace_queued_ones() {
        let mb = Mailbox::default();
        mb.post(serde_json::json!({"v": 1}));
        mb.post(serde_json::json!({"v": 2}));
        mb.post(serde_json::json!({"v": 3}));
        assert_eq!(mb.take(), Some(serde_json::json!({"v": 3})));
        assert_eq!(mb.take(), None);
    }

    #[test]
    fn queued_patches_merge_so_no_key_is_lost() {
        let mb = Mailbox::default();
        mb.post(serde_json::json!({"a": 1, "shared": 1}));
        mb.post(serde_json::json!({"b": 2, "shared": 2}));
        assert_eq!(
            mb.take(),
            Some(serde_json::json!({"a": 1, "b": 2, "shared": 2}))
        );
    }

    #[test]
    fn a_patch_after_a_pickup_starts_a_new_queue() {
        let mb = Mailbox::default();
        mb.post(serde_json::json!({"a": 1}));
        assert!(mb.take().is_some());
        mb.post(serde_json::json!({"b": 2}));
        assert_eq!(mb.take(), Some(serde_json::json!({"b": 2})));
    }

    #[test]
    fn the_workers_settings_keep_hidden_keys_across_a_patch() {
        // The worker's rule, as the pure function it applies: what the form shows is a patch.
        let held = serde_json::json!({"color": 1, "hidden_by_visibility": "x", "width": 10});
        let patch = serde_json::json!({"color": 5});
        let next = ferrous_obs::merge_settings(&held, &patch);
        assert_eq!(next["hidden_by_visibility"], "x");
        assert_eq!(next["color"], 5);
        assert_eq!(next["width"], 10);
    }

    #[test]
    fn the_worker_wakes_for_settings() {
        let mb = Arc::new(Mailbox::default());
        mb.post(serde_json::json!({"v": 2}));
        match mb.wait(Duration::from_secs(1)) {
            Wake::Settings(v) => assert_eq!(v, serde_json::json!({"v": 2})),
            _ => panic!("expected settings"),
        }
        assert!(matches!(mb.wait(Duration::from_millis(10)), Wake::Timeout));
    }

    #[test]
    fn a_retry_wakes_the_worker_and_is_taken_once() {
        let mb = Mailbox::default();
        mb.retry();
        assert!(matches!(mb.wait(Duration::from_secs(1)), Wake::Retry));
        assert!(matches!(mb.wait(Duration::from_millis(10)), Wake::Timeout));
    }

    #[test]
    fn stop_wakes_a_waiting_worker() {
        let mb = Arc::new(Mailbox::default());
        let w = mb.clone();
        let worker =
            std::thread::spawn(move || matches!(w.wait(Duration::from_secs(30)), Wake::Stop));
        std::thread::sleep(Duration::from_millis(20));
        mb.stop();
        assert!(worker.join().unwrap());
        // Settings and retries posted after the stop are ignored.
        mb.post(serde_json::json!({"late": true}));
        mb.retry();
        assert_eq!(mb.take(), None);
        assert!(matches!(mb.wait(Duration::from_millis(10)), Wake::Stop));
    }
}

#[cfg(test)]
mod silent_status_tests {
    //! Unverified here: written without a compiler.
    use super::*;

    #[test]
    fn a_fresh_picture_says_nothing() {
        assert_eq!(
            silent_status(Some(Duration::from_secs(1)), Duration::from_secs(60)),
            None
        );
    }

    #[test]
    fn a_stalled_host_reports_how_long() {
        let text = silent_status(Some(Duration::from_secs(12)), Duration::from_secs(60)).unwrap();
        assert!(text.contains("no picture for 12 s"), "{text}");
    }

    #[test]
    fn a_host_that_never_drew_is_reported_only_after_a_grace() {
        assert_eq!(silent_status(None, Duration::from_secs(3)), None);
        assert!(silent_status(None, Duration::from_secs(20))
            .unwrap()
            .contains("not produced a picture"));
    }

    #[test]
    fn the_threshold_is_inclusive() {
        assert!(silent_status(Some(SILENT_AFTER), Duration::from_secs(60)).is_some());
        assert!(silent_status(
            Some(SILENT_AFTER - Duration::from_millis(1)),
            Duration::from_secs(60)
        )
        .is_none());
    }
}
