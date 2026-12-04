//! Background plugin discovery (startup S6).
//!
//! The engine starts with an empty registry and kicks exactly one worker here. The worker walks
//! the plugin folders, publishes each library's plugins into the process registry as it goes, and
//! finishes with one evidence line:
//!
//! ```text
//! [startup] plugins: 3 found (3 cached) in 0.4 ms
//! ```
//!
//! Nothing on the launch path waits for it. A consumer that genuinely needs a plugin (a source
//! being created, a filter chain) waits at most [`WAIT_BOUND`] for the scan to finish; an item in
//! a scene is left pending for a frame instead, so the render thread never pays for a slow disk.
//!
//! On a warm start the cache ([`crate::cache`]) makes the worker publish the entries without
//! loading any DLL, so the scan is a folder listing plus one small file read.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::cache::{Cache, CachedPlugin, Stamp};

/// How long a caller that needs a plugin waits for the background scan to publish it.
///
/// The scan is a single worker over the user's plugin folders and normally finishes in a few
/// milliseconds (a warm start in well under one). This bound is the promise that a slow, hung or
/// network folder can never hold a source, a scene switch or a start command forever: past it the
/// caller reports the plugin as not installed, and the next attempt (sources retry every 2 s)
/// picks it up once the scan does publish it.
///
/// Only a *miss* while the scan is running waits. A launch with no plugin folder, or a folder the
/// cache knows, never gets here, and neither does a scene item (the engine leaves it pending for a
/// frame instead of calling this). The remaining callers are a source being created on its own
/// helper thread and a first filter chain, both of which would otherwise fail permanently for the
/// session over a scan that is about to publish.
pub const WAIT_BOUND: Duration = Duration::from_millis(1500);

/// Where a scan's load failures go: the engine turns them into `EngineEvent::Error` events, which
/// the app shows as toasts, exactly as the old synchronous load did.
pub type ProblemSink = Arc<dyn Fn(String) + Send + Sync + 'static>;

/// What one scan did. The evidence line is built from this; tests assert on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Library files found in the folders (whatever happened to them).
    pub files: usize,
    /// Plugins found, cached ones included (a library that re-registers an id replaces the
    /// earlier entry, so this counts what the folders hold, not `list().len()`).
    pub found: usize,
    /// Of `found`, the plugins whose library was not loaded because the cache knew it.
    pub cached: usize,
    /// Of `found`, the plugins read out of a library on this run.
    pub loaded: usize,
    /// Libraries that did not load; their message went to the sink.
    pub failed: usize,
    /// The messages themselves, for tests and diagnostics.
    pub problems: Vec<String>,
    pub elapsed: Duration,
}

impl Report {
    /// The one line this task is measured by.
    pub fn evidence_line(&self) -> String {
        format!(
            "[startup] plugins: {} found ({} cached) in {:.1} ms",
            self.found,
            self.cached,
            self.elapsed.as_secs_f64() * 1000.0
        )
    }
}

#[derive(Default)]
struct State {
    started: bool,
    running: bool,
    report: Option<Report>,
}

/// One scan of a set of plugin folders: the state machine plus the cache file it writes.
pub struct Discovery {
    dirs: Vec<PathBuf>,
    cache_path: PathBuf,
    state: Mutex<State>,
    finished: Condvar,
}

impl Discovery {
    /// A scan of `dirs` that caches to `cache_path`.
    pub fn new(dirs: Vec<PathBuf>, cache_path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            dirs,
            cache_path,
            state: Mutex::new(State::default()),
            finished: Condvar::new(),
        })
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    /// Starts the one worker. Returns immediately; a second call does nothing. `on_problem`
    /// receives every load failure (once), so the caller can surface it.
    pub fn start(self: &Arc<Self>, on_problem: ProblemSink) {
        {
            let mut st = self.state.lock();
            if st.started {
                return;
            }
            st.started = true;
            st.running = true;
        }
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("plugin-scan".into())
            .spawn(move || {
                this.run(&on_problem);
            });
        if let Err(e) = spawned {
            // No thread: report it like a scan that found nothing rather than leaving callers
            // waiting for a publish that will never come.
            log::warn!("plugin scan: couldn't start a worker: {e}");
            let mut st = self.state.lock();
            st.running = false;
            st.report = Some(Report::default());
            drop(st);
            self.finished.notify_all();
        }
    }

    /// Runs the scan on the calling thread. The worker calls this; tests call it to be
    /// deterministic.
    pub fn run(&self, on_problem: &ProblemSink) -> Report {
        {
            let mut st = self.state.lock();
            st.started = true;
            st.running = true;
        }
        let report = self.scan(on_problem);
        self.finish(report.clone());
        report
    }

    fn scan(&self, on_problem: &ProblemSink) -> Report {
        let began = Instant::now();
        let mut report = Report::default();
        let libs = library_files(&self.dirs);
        report.files = libs.len();
        // The common case (no plugin folder, or none installed): nothing to read, no cache file
        // to touch, and the worker is done before anything could have waited on it.
        if libs.is_empty() {
            report.elapsed = began.elapsed();
            return report;
        }
        let mut cache = Cache::load(&self.cache_path);
        for (path, stamp) in &libs {
            match cache.get(path, *stamp) {
                // Warm: the cache says what this exact file registered, so it is published
                // without loading the library. The DLL loads on first use (`Instance::new`).
                Some(plugins) => {
                    report.cached += plugins.len();
                    crate::publish_cached(path, plugins.to_vec());
                }
                None => match crate::load_library(path) {
                    Ok(plugins) => {
                        report.loaded += plugins.len();
                        if !plugins.is_empty() {
                            // Only a library that actually loaded is remembered.
                            cache.put(
                                path,
                                *stamp,
                                plugins
                                    .iter()
                                    .map(|p| CachedPlugin {
                                        id: p.id.clone(),
                                        name: p.name.clone(),
                                        kind: p.kind,
                                    })
                                    .collect(),
                            );
                        }
                        log::info!(
                            "loaded plugins {:?} from {}",
                            plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                            path.display()
                        );
                        crate::publish(path, plugins);
                    }
                    Err(e) => {
                        report.failed += 1;
                        let message = format!("{}: {e}", path.display());
                        log::warn!("plugin {message}");
                        on_problem(message.clone());
                        report.problems.push(message);
                    }
                },
            }
        }
        report.found = report.cached + report.loaded;
        cache.retain_under(&self.dirs);
        cache.save(&self.cache_path);
        report.elapsed = began.elapsed();
        report
    }

    fn finish(&self, report: Report) {
        log::info!("{}", report.evidence_line());
        let mut st = self.state.lock();
        st.running = false;
        st.report = Some(report);
        drop(st);
        self.finished.notify_all();
    }

    /// Waits up to `bound` for the scan to finish. `true` when it has.
    pub fn wait(&self, bound: Duration) -> bool {
        let deadline = Instant::now() + bound;
        let mut st = self.state.lock();
        while st.running {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            self.finished.wait_for(&mut st, deadline - now);
        }
        true
    }

    /// Whether the worker is still publishing (so a missing plugin may simply not be there yet).
    pub fn is_scanning(&self) -> bool {
        self.state.lock().running
    }

    pub fn report(&self) -> Option<Report> {
        self.state.lock().report.clone()
    }

    /// Drops a cache entry for a library that no longer loads the way the cache said it did.
    fn invalidate(&self, path: &Path) {
        let mut cache = Cache::load(&self.cache_path);
        let before = cache.len();
        cache.forget(path);
        if cache.len() != before {
            cache.save(&self.cache_path);
            log::warn!(
                "plugin {}: cached contents no longer match the library; entry dropped",
                path.display()
            );
        }
    }

    /// An instance of `id`, waiting up to [`WAIT_BOUND`] for the scan to publish it. This is the
    /// only place a caller can block on discovery, and only when it needs the plugin right now.
    pub fn instance(
        self: &Arc<Self>,
        id: &str,
        settings_json: &str,
        kind: crate::Kind,
    ) -> anyhow::Result<crate::Instance> {
        if let Some(found) = crate::try_instance(self, id, settings_json, kind)? {
            return Ok(found);
        }
        // Not published yet. If the scan is running it may still be coming: wait, boundedly.
        if self.is_scanning() && self.wait(WAIT_BOUND) {
            if let Some(found) = crate::try_instance(self, id, settings_json, kind)? {
                return Ok(found);
            }
        }
        anyhow::bail!("plugin \"{id}\" isn't installed")
    }

    /// Loads a lazily published plugin's library, replacing its cached entries with the real ones.
    pub(crate) fn load_cached(&self, path: &Path) -> anyhow::Result<()> {
        match crate::load_library(path) {
            Ok(plugins) => {
                crate::publish(path, plugins);
                Ok(())
            }
            Err(e) => {
                self.invalidate(path);
                crate::forget_file(path);
                Err(e)
            }
        }
    }
}

/// Every library file under `dirs`, with the stamp the cache is keyed by.
fn library_files(dirs: &[PathBuf]) -> Vec<(PathBuf, Stamp)> {
    crate::library_files(dirs)
        .into_iter()
        .filter_map(|p| Stamp::of(&p).map(|stamp| (p, stamp)))
        .collect()
}
