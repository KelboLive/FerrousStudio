//! ERIC shell integration.
//!
//! This module handles eric shell integration.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

impl FerrousApp {
    /// Eric's cheap view of the shell: the scene, the cached encoder verdict and the runtime flags.
    pub(super) fn eric_status(&self) -> crate::helper::EngineStatus {
        use ferrous_core::SourceConfig;
        let scene = self.edit_scene();
        let (working, found) = match &*self.probe.lock() {
            ProbeState::Done(p) => (
                Some(p.working.iter().map(|e| e.name.to_string()).collect()),
                Some(true),
            ),
            ProbeState::Failed(_) => (None, Some(false)),
            ProbeState::Running => (None, None),
        };
        crate::helper::EngineStatus {
            scene: scene.name.clone(),
            sources: scene
                .items
                .iter()
                .map(|i| crate::helper::SourceState {
                    id: i.id,
                    name: i.name.clone(),
                    visible: i.visible,
                    video: !matches!(&i.source, SourceConfig::ApplicationAudio { .. }),
                    audio: matches!(
                        &i.source,
                        SourceConfig::ApplicationAudio { .. }
                            | SourceConfig::Media { .. }
                            | SourceConfig::Browser { .. }
                    ) || matches!(
                        &i.source,
                        SourceConfig::VideoDevice {
                            audio_device: Some(_),
                            ..
                        } | SourceConfig::GameCapture {
                            capture_audio: true,
                            ..
                        }
                    ),
                    audio_muted: i.audio_muted,
                    audio_tracks: i.audio_tracks,
                    audio_volume: i.audio_volume,
                    error: self.engine.source_info(i.id).and_then(|(_, e)| e),
                    display: match &i.source {
                        SourceConfig::DisplayCapture { monitor_index, .. }
                        | SourceConfig::DxgiDisplayCapture { monitor_index, .. } => {
                            Some(*monitor_index)
                        }
                        _ => None,
                    },
                })
                .collect(),
            working_encoders: working,
            ffmpeg_found: found,
            replay_active: self.engine.is_replay_active(),
            streaming: self.engine.is_streaming(),
            recording: self.engine.is_recording(),
            monitors: self.monitors.len(),
        }
    }

    /// "Check my setup" / the palette: snapshot the host, start the bounded probe job, and show
    /// the in-flight rows. The job owns everything it needs, so the shell only polls it.
    pub(super) fn start_eric_probes(&mut self) {
        // Settings-only scene verdict, reusing Eric's own rule.
        let status = self.eric_status();
        let scene = crate::helper::check_my_setup(&self.settings, &status)
            .into_iter()
            .find(|a| a.id.starts_with("scene-"));

        // The cached startup encoder test is borrowed only while `start` snapshots it.
        let (rows, job) = {
            let cached = self.probe.lock();
            let encoder_probe = match &*cached {
                ProbeState::Done(p) => Some(&**p),
                _ => None,
            };
            let host = crate::preflight::LiveHost {
                engine: &self.engine,
                probe: encoder_probe,
                scene,
            };
            let mut job =
                crate::preflight::start(&host, &self.settings, crate::preflight::DEFAULT_BUDGET);
            let rows = job.poll();
            (rows, job)
        };
        self.eric_advice = Some(crate::preflight::probe_advice(&rows));
        self.eric_probe = Some(job);
        self.eric_on_demand = true;
        self.eric_gate = false;
        self.eric_sleepy = false;
    }

    /// While Eric's card is up, what it says follows what the person does about it: a microphone that
    /// is heard, a key that is filled in or a source that is added takes its warning away.
    pub(super) fn keep_eric_current(&mut self, ctx: &egui::Context) {
        if self.eric_advice.is_none() {
            self.eric_rows.clear();
            return;
        }
        if self.eric_on_demand && self.eric_probe.is_some() {
            return; // still finding out
        }
        // The microphone every time, because a word is short.
        if self.eric_on_demand && crate::preflight::wants_to_hear(&self.eric_rows) {
            let peak = self.engine.mixer().channel("mic").map_or(0.0, |c| c.peak());
            if crate::preflight::heard(&mut self.eric_rows, peak) {
                self.eric_advice = Some(crate::preflight::probe_advice(&self.eric_rows));
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        const LOOK: std::time::Duration = std::time::Duration::from_millis(500);
        ctx.request_repaint_after(LOOK);
        if self.eric_looked.elapsed() < LOOK {
            return;
        }
        self.eric_looked = std::time::Instant::now();
        if !self.eric_on_demand {
            let advice = crate::helper::pre_stream_advice(&self.settings, &self.eric_status());
            // The nudge has nothing left to say; the Go Live card says that all is well.
            self.eric_advice = (self.eric_gate || !advice.is_empty()).then_some(advice);
        } else if self
            .eric_rows
            .iter()
            .any(|p| p.name == "canvas" && !p.result.is_ok())
        {
            let status = self.eric_status();
            let empty = crate::helper::check_my_setup(&self.settings, &status)
                .iter()
                .any(|a| a.id.starts_with("scene-"));
            if !empty {
                if let Some(p) = self.eric_rows.iter_mut().find(|p| p.name == "canvas") {
                    p.result = crate::preflight::ProbeResult::Ok("there now".into());
                }
                self.eric_advice = Some(crate::preflight::probe_advice(&self.eric_rows));
            }
        }
    }

    pub(super) fn apply_eric_fix(&mut self, fix: crate::helper::Fix) {
        use crate::helper::Fix;
        match fix {
            Fix::Settings { tab, field, .. } => {
                self.settings_win
                    .open_at_setting(&self.settings, &self.scenes, tab.key(), field);
            }
            Fix::AddSource { .. } => self.open_add_source(),
            Fix::Unmute { channel, .. } => {
                self.apply_fix(crate::preflight::Fix::Unmute(channel));
                // The settings follow the mixer a frame later; the new check should not wait for it.
                match channel {
                    "mic" => self.settings.audio.mic_muted = false,
                    _ => self.settings.audio.desktop_muted = false,
                }
                if self.eric_on_demand {
                    self.start_eric_probes();
                }
            }
            Fix::Source { id, .. } => self.selected = Some(id),
            Fix::None { .. } => {}
        }
    }
}
