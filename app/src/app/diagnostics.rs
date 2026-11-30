use super::*;

impl FerrousApp {
    /// Asks where to put a diagnostics zip, then writes it. Used by Help → Save diagnostics.
    pub(super) fn save_diagnostics(&mut self) {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save Ferrous Studio diagnostics")
            .set_file_name(format!("ferrous-diagnostics-{stamp}.zip"))
            .add_filter("Zip archive", &["zip"])
            .save_file()
        else {
            return;
        };
        let probe = self.probe.lock().clone();
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        let status = self.engine.status();
        let inputs = crate::diagnostics::Inputs {
            settings: &self.settings,
            probe: &probe,
            monitors: &self.monitors,
            scenes: &self.scenes.scenes,
            renderer: &status.renderer,
            fps: status.fps,
            lagged_frames: status.lagged_frames,
            recording: status.recording.active,
            recording_path: status.recording_path.as_deref(),
            streaming: status.streaming.active,
            ffmpeg: &ffmpeg,
        };
        match crate::diagnostics::save(&inputs, &path) {
            Ok(()) => self.toast(format!("Diagnostics saved to {}", path.display()), false),
            Err(e) => self.toast(format!("Couldn't save diagnostics: {e}"), true),
        }
    }
}
