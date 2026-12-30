//! Scene autosave: a worker that keeps collection serialization and fsync off the window's paint
//! thread. One worker preserves save order; a forced save flushes the queue before writing the final
//! snapshot synchronously.

use ferrous_core::{library::Library, SceneCollection};
use std::sync::mpsc::{self, Sender};

enum Request {
    Save(String, SceneCollection),
    Flush(Sender<()>),
}

/// What a queued save did. Reported back so the window only counts a collection as saved once the
/// bytes are actually on disk, and can retry (and tell the user) when they are not.
pub(super) enum Outcome {
    Saved(SceneCollection),
    Failed(String),
}

/// Keeps collection serialization and fsync off the window's paint thread. One worker preserves
/// save order; a forced save flushes it before writing the final snapshot synchronously.
pub(super) struct SceneSaveWorker {
    tx: Sender<Request>,
    outcomes: mpsc::Receiver<Outcome>,
}

impl SceneSaveWorker {
    pub(super) fn start(library: Library) -> Self {
        let (tx, rx) = mpsc::channel();
        let (otx, orx) = mpsc::channel();
        std::thread::Builder::new()
            .name("scene-autosave".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    match request {
                        Request::Save(name, scenes) => {
                            let outcome = match library.save_collection(&name, &scenes) {
                                Ok(()) => Outcome::Saved(scenes),
                                Err(e) => {
                                    log::warn!("saving scenes: {e}");
                                    Outcome::Failed(e.to_string())
                                }
                            };
                            let _ = otx.send(outcome);
                        }
                        Request::Flush(reply) => {
                            let _ = reply.send(());
                        }
                    }
                }
            })
            .expect("start scene autosave worker");
        Self { tx, outcomes: orx }
    }

    pub(super) fn save(&self, name: String, scenes: SceneCollection) -> bool {
        self.tx.send(Request::Save(name, scenes)).is_ok()
    }

    pub(super) fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Request::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// Non-blocking: collects the outcomes of queued saves that finished since the last call.
    pub(super) fn drain_outcomes(&self) -> Vec<Outcome> {
        let mut out = Vec::new();
        while let Ok(o) = self.outcomes.try_recv() {
            out.push(o);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_waits_for_the_latest_queued_collection() {
        let root = std::env::temp_dir().join(format!(
            "ferrous-scene-autosave-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let library = Library::open(&root);
        let worker = SceneSaveWorker::start(library.clone());
        let mut scenes = SceneCollection::default();
        scenes.scenes[0].name = "Before".into();
        assert!(worker.save("Test".into(), scenes.clone()));
        scenes.scenes[0].name = "After".into();
        assert!(worker.save("Test".into(), scenes));
        worker.flush();
        assert_eq!(library.load_collection("Test").scenes[0].name, "After");
        drop(worker);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
