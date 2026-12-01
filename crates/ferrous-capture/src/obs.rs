//! OBS plugin sources: the plugin runs on libobs in `ferrous-obs-host`.
//! Starting a host takes a few seconds (libobs loads every plugin), so it
//! starts in the background; the source shows nothing until it's ready.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ferrous_core::{SourceConfig, VideoFrame};
use ferrous_obs::{Host, ObsSource};
use parking_lot::{Condvar, Mutex};

use crate::{AudioSink, Source};

enum State {
    Starting,
    Running(ObsSource),
    Failed,
}

/// The newest settings waiting to be applied, plus the stop signal. Only one
/// entry is kept: a newer config replaces an older one that hasn't been picked
/// up yet, which is all the host needs (it only ever renders the latest).
#[derive(Default)]
struct Pending {
    latest: Option<serde_json::Value>,
    stopped: bool,
}

/// Bounded "latest settings" mailbox shared by `update` and the worker.
#[derive(Default)]
struct Mailbox {
    pending: Mutex<Pending>,
    ready: Condvar,
}

impl Mailbox {
    /// Queues settings, replacing any older one that hasn't been applied.
    fn post(&self, settings: serde_json::Value) {
        let mut p = self.pending.lock();
        if p.stopped {
            return;
        }
        p.latest = Some(settings);
        self.ready.notify_one();
    }

    /// Blocks until there are settings to apply. `None` once the source is
    /// dropped, which is what ends the worker.
    fn next(&self) -> Option<serde_json::Value> {
        let mut p = self.pending.lock();
        while p.latest.is_none() && !p.stopped {
            self.ready.wait(&mut p);
        }
        if p.stopped {
            None
        } else {
            p.latest.take()
        }
    }

    fn stop(&self) {
        let mut p = self.pending.lock();
        p.stopped = true;
        p.latest = None;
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

pub struct ObsPluginSource {
    state: Arc<Mutex<State>>,
    pending: Arc<Mailbox>,
    worker: Option<JoinHandle<()>>,
    item_id: u64,
}

impl ObsPluginSource {
    pub fn start(
        type_id: &str,
        settings: &str,
        audio: Option<AudioSink>,
        item_id: u64,
    ) -> anyhow::Result<Self> {
        if ferrous_obs::obs_dir().is_none() {
            anyhow::bail!("OBS Studio isn't installed (OBS plugin sources run on its libobs)");
        }
        if !ferrous_obs::host_path().exists() {
            anyhow::bail!("ferrous-obs-host is missing next to Ferrous Studio");
        }
        let state = Arc::new(Mutex::new(State::Starting));
        let pending = Arc::new(Mailbox::default());
        let (st, mb) = (state.clone(), pending.clone());
        let (type_id, settings) = (type_id.to_string(), settings.to_string());
        // One long-lived worker starts the host and then applies settings
        // updates for as long as the source lives.
        let worker = std::thread::Builder::new()
            .name("obs-plugin".into())
            .spawn(move || run(type_id, settings, audio, item_id, st, mb))?;
        Ok(Self {
            state,
            pending,
            worker: Some(worker),
            item_id,
        })
    }

    /// The running host, for the properties panel.
    pub fn host(&self) -> Option<Arc<Host>> {
        match &*self.state.lock() {
            State::Running(s) => Some(s.host.clone()),
            _ => None,
        }
    }
}

/// Starts the host, publishes it, then applies the newest settings until the
/// source is dropped. Any updates posted while the host was starting are
/// coalesced in the mailbox; earlier ones may be dropped, the newest won't be.
fn run(
    type_id: String,
    settings: String,
    audio: Option<AudioSink>,
    item_id: u64,
    state: Arc<Mutex<State>>,
    pending: Arc<Mailbox>,
) {
    let sink: Option<ferrous_obs::AudioSink> = audio.map(|a| {
        let f: ferrous_obs::AudioSink = Arc::new(move |s: &[f32]| a(s));
        f
    });
    match ObsSource::start(&type_id, &settings, sink) {
        Ok(s) => {
            // Dropped while the host was starting: don't register (or keep)
            // a host that nobody will ever use.
            if pending.is_stopped() {
                return;
            }
            if item_id != 0 {
                ferrous_obs::registry()
                    .lock()
                    .insert(item_id, Arc::downgrade(&s.host));
            }
            let host = s.host.clone();
            let weak = Arc::downgrade(&host);
            *state.lock() = State::Running(s);
            while let Some(settings) = pending.next() {
                if let Err(e) = host.update(&settings) {
                    log::warn!("OBS plugin update: {e:#}");
                }
            }
            // Stopped (possibly while `Drop` was already waiting): remove the
            // entry only if it's still ours, so a replacement that reused the
            // item id keeps its own host registered.
            if item_id != 0 {
                let mut registry = ferrous_obs::registry().lock();
                if registry.get(&item_id).is_some_and(|w| weak.ptr_eq(w)) {
                    registry.remove(&item_id);
                }
            }
        }
        Err(e) => {
            log::warn!("OBS plugin source {type_id}: {e:#}");
            *state.lock() = State::Failed;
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
            // host and returns, dropping whatever it started.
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
        match &*self.state.lock() {
            State::Running(s) => s.latest_frame(),
            _ => None,
        }
    }

    fn is_alive(&self) -> bool {
        match &*self.state.lock() {
            State::Starting => true,
            State::Running(s) => s.host.is_alive(),
            State::Failed => false,
        }
    }

    fn pids(&self) -> Vec<u32> {
        self.host().map(|h| vec![h.pid()]).unwrap_or_default()
    }

    fn update(&mut self, config: &SourceConfig) -> bool {
        let SourceConfig::ObsPlugin { settings, .. } = config else {
            return false;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(if settings.trim().is_empty() {
            "{}"
        } else {
            settings
        }) else {
            return true;
        };
        match &*self.state.lock() {
            State::Running(_) => {
                // Off the render thread: the worker picks this up (or a newer
                // one if the config changes again first) and talks to the host.
                self.pending.post(v);
                true
            }
            // Still starting: it'll start with the old settings; restart to apply the new ones.
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Mailbox;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn newer_settings_replace_queued_ones() {
        let mb = Mailbox::default();
        mb.post(json!({"v": 1}));
        mb.post(json!({"v": 2}));
        mb.post(json!({"v": 3}));
        assert_eq!(mb.take(), Some(json!({"v": 3})));
        assert_eq!(mb.take(), None);
    }

    #[test]
    fn worker_wakes_for_the_latest_settings() {
        let mb = Arc::new(Mailbox::default());
        // Two posts before the worker takes anything: the second replaces the first.
        mb.post(json!({"v": 1}));
        mb.post(json!({"v": 2}));
        let (tx, rx) = std::sync::mpsc::channel();
        let w = mb.clone();
        let worker = std::thread::spawn(move || tx.send(w.next()).unwrap());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Some(json!({"v": 2}))
        );
        worker.join().unwrap();
    }

    #[test]
    fn worker_wakes_for_a_post() {
        let mb = Arc::new(Mailbox::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let w = mb.clone();
        let worker = std::thread::spawn(move || tx.send(w.next()).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        mb.post(json!({"v": 1}));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Some(json!({"v": 1}))
        );
        worker.join().unwrap();
    }

    #[test]
    fn stop_wakes_a_waiting_worker() {
        let mb = Arc::new(Mailbox::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let w = mb.clone();
        let worker = std::thread::spawn(move || tx.send(w.next()).unwrap());
        std::thread::sleep(Duration::from_millis(20));
        mb.stop();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), None);
        worker.join().unwrap();
        // Settings posted after the stop are ignored.
        mb.post(json!({"late": true}));
        assert_eq!(mb.take(), None);
    }
}
