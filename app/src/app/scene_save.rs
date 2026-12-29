//! Scene autosave: a worker that keeps collection serialization and fsync off the window's paint
//! thread. One worker preserves save order; a forced save flushes the queue before writing the final
//! snapshot synchronously.

use ferrous_core::{library::Library, SceneCollection};
use std::sync::mpsc::{self, Sender};

enum Request {
    Save(String, SceneCollection),
    Flush(Sender<()>),
}

/// Keeps collection serialization and fsync off the window's paint thread. One worker preserves
/// save order; a forced save flushes it before writing the final snapshot synchronously.
pub(super) struct SceneSaveWorker(Sender<Request>);

impl SceneSaveWorker {
    pub(super) fn start(library: Library) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("scene-autosave".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    match request {
                        Request::Save(name, scenes) => {
                            if let Err(e) = library.save_collection(&name, &scenes) {
                                log::warn!("saving scenes: {e}");
                            }
                        }
                        Request::Flush(reply) => {
                            let _ = reply.send(());
                        }
                    }
                }
            })
            .expect("start scene autosave worker");
        Self(tx)
    }

    pub(super) fn save(&self, name: String, scenes: SceneCollection) -> bool {
        self.0.send(Request::Save(name, scenes)).is_ok()
    }

    pub(super) fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.0.send(Request::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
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
