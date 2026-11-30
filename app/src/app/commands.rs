use super::*;

impl FerrousApp {
    /// Everything the command palette can do right now.
    pub(super) fn palette_items(&self) -> Vec<crate::palette::Item> {
        use crate::add_source::Kind;
        use crate::palette::{Cmd, Item};
        let rec = self.engine.is_recording();
        let live = self.engine.is_streaming();
        let mut v = vec![
            Item::new(Cmd::ToggleRecording, if rec { "Stop recording" } else { "Start recording" }, "Action", "record capture save video"),
            Item::new(Cmd::ToggleStreaming, if live { "Stop streaming" } else { "Go live (start streaming)" }, "Action", "stream broadcast twitch youtube"),
            Item::new(Cmd::OpenSettings, "Open settings", "Action", "preferences options"),
            Item::new(Cmd::OpenRecordings, "Open the recordings folder", "Action", "videos files saved"),
            Item::new(
                Cmd::ToggleMode,
                if self.settings.ui.simple_mode { "Switch to Advanced mode" } else { "Switch to Simple mode" },
                "Action",
                "layout panels easy more controls",
            ),
            Item::new(Cmd::Undo, "Undo", "Action", "back revert ctrl+z"),
            Item::new(Cmd::Redo, "Redo", "Action", "forward ctrl+y"),
            Item::new(Cmd::NewScene, "New scene", "Scene", "add create"),
            Item::new(Cmd::ToggleReplay, "Start / stop the replay buffer", "Action", "instant replay clip"),
            Item::new(Cmd::SaveReplay, "Save a replay clip", "Action", "instant replay"),
            Item::new(Cmd::Tour, "Take the quick tour", "Help", "guide start learn"),
            Item::new(Cmd::Troubleshooting, "Troubleshooting: something isn't working", "Help", "help problem fix black screen no sound lag"),
            Item::new(Cmd::Presets, "Recording presets and benchmark", "Action", "quality compare test speed"),
        ];
        if !self.settings.ui.simple_mode {
            v.push(Item::new(Cmd::StudioMode, "Studio mode on / off", "Action", "preview transition"));
        }
        for (i, sc) in self.scenes.scenes.iter().enumerate() {
            v.push(Item::new(Cmd::SwitchScene(i), format!("Switch to scene: {}", sc.name), "Scene", "go show"));
        }
        for k in Kind::BUILTIN {
            let words = match k {
                Kind::Display => "screen monitor desktop",
                Kind::Window => "program app",
                Kind::Game => "fullscreen gameplay",
                Kind::Camera => "webcam capture card video device",
                Kind::Image => "picture logo png jpg",
                Kind::Media => "video file music audio mp4",
                Kind::Text => "caption title words",
                Kind::Browser => "web page overlay alerts chat",
                Kind::AppAudio => "sound program volume",
                Kind::Color => "background solid",
                _ => "",
            };
            v.push(Item::new(Cmd::AddSource(k.clone()), format!("Add source: {}", k.title()), "Source", words));
        }
        if let Some(id) = self.selected {
            if let Some(it) = self.edit_scene().items.iter().find(|i| i.id == id) {
                v.push(Item::new(Cmd::DuplicateSource, format!("Duplicate “{}”", it.name), "Source", "copy clone"));
                v.push(Item::new(Cmd::ToggleSourceVisible, format!("{} “{}”", if it.visible { "Hide" } else { "Show" }, it.name), "Source", "eye visible"));
                v.push(Item::new(Cmd::RemoveSource, format!("Remove “{}”", it.name), "Source", "delete"));
            }
        }
        for (name, tab, words) in settings_ui::index() {
            v.push(Item::new(Cmd::SettingsTab(tab), format!("Setting: {name}"), "Settings", words));
        }
        v
    }

    pub(super) fn run_command(&mut self, cmd: crate::palette::Cmd) {
        use crate::palette::Cmd;
        use crate::preflight::Kind as Start;
        match cmd {
            Cmd::ToggleRecording => self.request_start(Start::Record),
            Cmd::ToggleStreaming => self.request_start(Start::Stream),
            Cmd::ToggleReplay => self.perform(HotkeyAction::ToggleReplayBuffer),
            Cmd::SaveReplay => self.perform(HotkeyAction::SaveReplay),
            Cmd::OpenSettings => self.settings_win.open_with(&self.settings, &self.scenes),
            Cmd::SettingsTab(t) => self.settings_win.open_at(&self.settings, &self.scenes, t),
            Cmd::AddSource(k) => {
                self.add_source_kind(k);
            }
            Cmd::SwitchScene(i) => {
                if self.studio_mode {
                    self.studio_scene = i;
                } else {
                    self.scenes.current = i;
                }
                self.selected = None;
            }
            Cmd::NewScene => self.add_scene_from_template(Template::Blank),
            Cmd::ToggleMode => self.set_simple_mode(!self.settings.ui.simple_mode),
            Cmd::Undo => self.undo_edit(),
            Cmd::Redo => self.redo_edit(),
            Cmd::OpenRecordings => open_folder(&self.settings.record.folder),
            Cmd::Tour => {
                self.tour_step = 0;
                self.settings.ui.tour_done = false;
            }
            Cmd::Troubleshooting => self.troubleshooting = true,
            Cmd::DuplicateSource | Cmd::ToggleSourceVisible | Cmd::RemoveSource => {
                let Some(id) = self.selected else { return };
                match cmd {
                    Cmd::DuplicateSource => self.source_action(id, SourceAction::Duplicate, false),
                    Cmd::RemoveSource => self.source_action(id, SourceAction::Remove, false),
                    _ => {
                        if let Some(it) = self.item_mut(id) {
                            it.visible = !it.visible;
                        }
                    }
                }
            }
            Cmd::StudioMode => {
                self.studio_mode = !self.studio_mode;
                self.studio_scene = self.scenes.current;
                self.selected = None;
            }
            Cmd::Presets => self.settings_win.open_at(&self.settings, &self.scenes, "recording"),
        }
    }

    /// Per-frame hooks: zoom, Ctrl+K, the palette, pre-flight window, the
    /// tour and troubleshooting.
    pub(super) fn helpers(&mut self, ctx: &egui::Context) {
        // Interface zoom: the setting and Ctrl +/− agree with each other.
        let z = ctx.zoom_factor();
        if (z - self.scale_applied).abs() > 0.001 {
            self.settings.ui.ui_scale = z.clamp(0.8, 2.0);
            self.scale_applied = z;
        } else if (self.settings.ui.ui_scale - self.scale_applied).abs() > 0.001 {
            let want = self.settings.ui.ui_scale.clamp(0.8, 2.0);
            ctx.set_zoom_factor(want);
            self.scale_applied = want;
        }
        // Animations Off also stops fades and sliding (it used to be a separate "Reduce motion").
        theme::sync_access(ctx, self.settings.ui.high_contrast, self.settings.ui.meter_patterns, self.settings.ui.motion == 0);

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.settings_win.open_with(&self.settings, &self.scenes);
        }
        if self.palette.open {
            let items = self.palette_items();
            if let Some(cmd) = self.palette.show(ctx, &items) {
                self.run_command(cmd);
            }
        }
        self.preflight_window(ctx);
        if crate::help::troubleshooting(ctx, &mut self.troubleshooting, &mut self.troubleshooting_filter) {
            self.save_diagnostics();
        }

        let first_run_over = self.settings.ui.setup_done || self.setup_dismissed;
        if !self.settings.ui.tour_done && first_run_over && self.setup.is_none() && self.wizard.is_none() {
            let progress = crate::help::Progress { has_source: self.scenes.scenes.iter().any(|s| !s.items.is_empty()), recording: self.engine.is_recording() };
            if let crate::help::TourEvent::Done = crate::help::tour(ctx, &mut self.tour_step, progress) {
                self.settings.ui.tour_done = true;
                let _ = self.library.save_profile(&self.active.profile, &self.settings);
            }
        }
    }
}
