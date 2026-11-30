use super::*;

impl FerrousApp {
    /// Starts an output on a helper thread; its message is shown when it's done (see `poll_starts`).
    pub(super) fn start_in_background(&mut self, kind: StartKind, start: impl FnOnce(ferrous_engine::Control) -> (String, bool) + Send + 'static) {
        let control = self.engine.control();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name(format!("start {kind:?}")).spawn(move || {
            let _ = tx.send(start(control));
        });
        match spawned {
            Ok(_) => self.starting.push((kind, rx)),
            Err(e) => self.toast(format!("Couldn't start: {e}"), true),
        }
    }

    pub(super) fn is_starting(&self, kind: StartKind) -> bool {
        self.starting.iter().any(|(k, _)| *k == kind)
    }

    pub(super) fn poll_starts(&mut self) {
        let mut done = Vec::new();
        self.starting.retain(|(_, rx)| match rx.try_recv() {
            Ok(msg) => {
                done.push(msg);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        for (msg, error) in done {
            if !msg.is_empty() {
                self.toast(msg, error);
            }
        }
    }
}
