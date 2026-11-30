use super::*;

impl FerrousApp {
    /// Start (or stop) recording / streaming from a button: when starting,
    /// look for the usual problems first.
    pub(super) fn request_start(&mut self, kind: crate::preflight::Kind) {
        use crate::preflight::Kind;
        let (active, action) = match kind {
            Kind::Record => (self.engine.is_recording(), HotkeyAction::ToggleRecording),
            Kind::Stream => (self.engine.is_streaming(), HotkeyAction::ToggleStreaming),
        };
        if self.is_starting(if kind == Kind::Record { StartKind::Record } else { StartKind::Stream }) {
            return; // already on its way
        }
        if active || !self.settings.ui.preflight {
            self.perform(action);
            return;
        }
        let checks = self.run_preflight(kind);
        if checks.is_empty() {
            self.perform(action);
        } else {
            self.preflight = Some((kind, checks));
        }
    }

    pub(super) fn run_preflight(&self, kind: crate::preflight::Kind) -> Vec<crate::preflight::Check> {
        use crate::preflight::{self, ItemInfo};
        let items = self
            .edit_scene()
            .items
            .iter()
            .map(|i| ItemInfo {
                id: i.id,
                name: i.name.clone(),
                visible: i.visible,
                error: self.engine.source_info(i.id).and_then(|(_, e)| e),
                display: match &i.source {
                    SourceConfig::DisplayCapture { monitor_index, .. } => Some(*monitor_index),
                    _ => None,
                },
                video: !matches!(i.source, SourceConfig::ApplicationAudio { .. }),
            })
            .collect();
        let channels = self.engine.mixer().channels();
        let muted = |id: &str| channels.iter().find(|c| c.id == id && c.active()).map(|c| c.muted());
        let (working, found) = match &*self.probe.lock() {
            ProbeState::Done(p) => (Some(p.working.iter().map(|e| e.name.to_string()).collect()), true),
            ProbeState::Failed(_) => (None, false),
            ProbeState::Running => (None, true),
        };
        let folder = &self.settings.record.folder;
        preflight::run(&preflight::Inputs {
            kind,
            settings: &self.settings,
            working_encoders: working,
            ffmpeg_found: found,
            items,
            monitors: self.monitors.len(),
            mic_muted: muted("mic"),
            desktop_muted: muted("desktop"),
            free_bytes: preflight::free_bytes(folder),
            folder_ok: kind != preflight::Kind::Record || preflight::folder_writable(folder),
        })
    }

    pub(super) fn apply_fix(&mut self, fix: crate::preflight::Fix) {
        use crate::preflight::Fix;
        match fix {
            Fix::Settings(tab) => self.settings_win.open_at(&self.settings, &self.scenes, tab),
            Fix::Source(id) => self.source_action(id, SourceAction::Properties, false),
            Fix::Unmute(id) => {
                if let Some(c) = self.engine.mixer().channels().into_iter().find(|c| c.id == id) {
                    c.set_muted(false);
                }
            }
            Fix::AddSource => self.add_source.open(),
        }
    }

    pub(super) fn preflight_window(&mut self, ctx: &egui::Context) {
        use crate::preflight::{Kind, Severity};
        let Some((kind, checks)) = &self.preflight else { return };
        let kind = *kind;
        let checks = checks.clone();
        let (mut go, mut cancel, mut fix) = (false, false, None);
        let blocked = checks.iter().any(|c| c.severity == Severity::Error);
        egui::Window::new(if kind == Kind::Stream { "Before you go live" } else { "Before you record" })
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([460.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(if blocked { "Something needs fixing first:" } else { "Worth a look before you start:" }).strong());
                ui.add_space(4.0);
                for c in &checks {
                    let (icon, color) = if c.severity == Severity::Error { ("⛔", theme::live()) } else { ("⚠", theme::warn()) };
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(icon).color(color).size(18.0));
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&c.title).strong());
                            ui.label(RichText::new(&c.detail).small().color(theme::muted()));
                            if let Some(f) = &c.fix {
                                if ui.button(f.label()).clicked() {
                                    fix = Some(f.clone());
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if kind == Kind::Stream { "Go live anyway" } else { "Record anyway" };
                        if ui.add_enabled(!blocked, egui::Button::new(label)).on_disabled_hover_text("Fix the ⛔ items first.").clicked() {
                            go = true;
                        }
                    });
                });
            });
        if cancel {
            self.preflight = None;
        } else if go {
            self.preflight = None;
            self.perform(if kind == Kind::Stream { HotkeyAction::ToggleStreaming } else { HotkeyAction::ToggleRecording });
        } else if let Some(f) = fix {
            self.apply_fix(f);
            // Look again, so a fixed problem disappears from the list.
            let again = self.run_preflight(kind);
            self.preflight = if again.is_empty() { None } else { Some((kind, again)) };
        }
    }
}
