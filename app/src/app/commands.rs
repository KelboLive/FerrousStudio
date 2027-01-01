//! Command palette items and their execution.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::scenes::Template;
use super::sources::SourceAction;
use super::*;

impl FerrousApp {
    /// Everything the command palette can do right now.
    pub(super) fn palette_items(&self) -> Vec<crate::palette::Item> {
        use crate::add_source::Kind;
        use crate::palette::{Cmd, Item};
        let rec = self.engine.is_recording();
        let live = self.engine.is_streaming();
        let mut v = vec![
            Item::new(
                Cmd::ToggleRecording,
                if rec {
                    "Stop recording"
                } else {
                    "Start recording"
                },
                "Action",
                "record capture save video",
            ),
            Item::new(
                Cmd::ToggleStreaming,
                if live {
                    "Stop streaming"
                } else {
                    "Go live (start streaming)"
                },
                "Action",
                "stream broadcast twitch youtube",
            ),
            Item::new(
                Cmd::Rehearse,
                "Rehearse: see it the way viewers would",
                "Action",
                "test practice dry run check sound picture before live private preview",
            ),
            Item::new(
                Cmd::OpenSettings,
                "Open settings",
                "Action",
                "preferences options",
            ),
            Item::new(
                Cmd::OpenRecordings,
                "Open the recordings folder",
                "Action",
                "videos files saved",
            ),
            Item::new(
                Cmd::ToggleMode,
                if self.settings.ui.simple_mode {
                    "Switch to Advanced mode"
                } else {
                    "Switch to Simple mode"
                },
                "Action",
                "layout panels easy more controls",
            ),
            Item::new(Cmd::Undo, "Undo", "Action", "back revert ctrl+z"),
            Item::new(Cmd::Redo, "Redo", "Action", "forward ctrl+y"),
            Item::new(Cmd::NewScene, "New scene", "Scene", "add create"),
            Item::new(
                Cmd::ToggleReplay,
                "Start / stop the replay buffer",
                "Action",
                "instant replay clip",
            ),
            Item::new(
                Cmd::SaveReplay,
                "Save a replay clip",
                "Action",
                "instant replay",
            ),
            Item::new(
                Cmd::Tour,
                "Take the quick tour",
                "Help",
                "guide start learn",
            ),
            Item::new(
                Cmd::Troubleshooting,
                "Troubleshooting: something isn't working",
                "Help",
                "help problem fix black screen no sound lag",
            ),
            Item::new(
                Cmd::ReportProblem,
                "Report a problem",
                "Help",
                "bug issue diagnostics crash support feedback",
            ),
            Item::new(
                Cmd::PasteImage,
                "Paste image as source",
                "Source",
                "clipboard screenshot snipping png pasted",
            ),
            Item::new(
                Cmd::Presets,
                "Recording presets and benchmark",
                "Action",
                "quality compare test speed",
            ),
        ];
        if !self.settings.ui.simple_mode {
            v.push(Item::new(
                Cmd::StudioMode,
                "Studio mode on / off",
                "Action",
                "preview transition",
            ));
        }
        for (i, sc) in self.scenes.scenes.iter().enumerate() {
            v.push(Item::new(
                Cmd::SwitchScene(i),
                format!("Switch to scene: {}", sc.name),
                "Scene",
                "go show",
            ));
        }
        for k in Kind::BUILTIN {
            let words = match k {
                Kind::Display => "screen monitor desktop",
                Kind::DisplayDxgi => "screen monitor desktop dxgi low gpu",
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
            v.push(Item::new(
                Cmd::AddSource(k.clone()),
                format!("Add source: {}", k.title()),
                "Source",
                words,
            ));
        }
        if let Some(id) = self.selected {
            if let Some(it) = self.edit_scene().items.iter().find(|i| i.id == id) {
                v.push(Item::new(
                    Cmd::DuplicateSource,
                    format!("Duplicate “{}”", it.name),
                    "Source",
                    "copy clone",
                ));
                v.push(Item::new(
                    Cmd::ToggleSourceVisible,
                    format!("{} “{}”", if it.visible { "Hide" } else { "Show" }, it.name),
                    "Source",
                    "eye visible",
                ));
                v.push(Item::new(
                    Cmd::RemoveSource,
                    format!("Remove “{}”", it.name),
                    "Source",
                    "delete",
                ));
            }
        }
        for (name, tab, words) in settings_ui::index() {
            v.push(Item::new(
                Cmd::SettingsTab(tab),
                format!("Setting: {name}"),
                "Settings",
                words,
            ));
        }
        v.push(Item::new(
            Cmd::EricCheck,
            "Check my setup (Eric)",
            "Eric",
            "helper prestream stream check setup advisory",
        ));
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
            Cmd::ReportProblem => self.report.open(),
            Cmd::PasteImage => self.paste_image_as_source(),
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
            Cmd::Presets => self
                .settings_win
                .open_at(&self.settings, &self.scenes, "recording"),
            Cmd::EricCheck => self.start_eric_probes(),
            Cmd::Rehearse => self.start_rehearsal(),
        }
    }
}
