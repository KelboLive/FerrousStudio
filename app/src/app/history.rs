use super::*;

impl FerrousApp {
    pub(super) fn undo_edit(&mut self) {
        if self.history.undo(&mut self.scenes) {
            self.after_history("Undone");
        }
    }

    pub(super) fn redo_edit(&mut self) {
        if self.history.redo(&mut self.scenes) {
            self.after_history("Redone");
        }
    }

    pub(super) fn after_history(&mut self, what: &str) {
        if self.selected.is_some_and(|id| !self.scenes.scenes.iter().any(|s| s.items.iter().any(|i| i.id == id))) {
            self.selected = None;
        }
        self.toast(what, false);
    }

    /// Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y, unless a text field has the keyboard,
    /// then settles the edit for the history.
    pub(super) fn history_tick(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        if !typing {
            let (undo, redo) = ctx.input_mut(|i| {
                let redo =
                    i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
                (!redo && i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z), redo)
            });
            if undo {
                self.undo_edit();
            } else if redo {
                self.redo_edit();
            }
        }
        let busy = typing || ctx.input(|i| i.pointer.any_down());
        self.history.observe(&self.scenes, busy);
    }

    pub(super) fn refresh_devices(&mut self) {
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        self.video_devices = ferrous_capture::list_video_devices(&ffmpeg);
        self.dshow_audio_devices = ferrous_capture::list_audio_devices(&ffmpeg);
    }

    pub(super) fn tick_remote(&mut self, ctx: &egui::Context) {
        let want = self.settings.remote.enabled.then(|| self.settings.remote.clone());
        let have = self.remote.as_ref().map(|r| r.config.clone());
        if want != have {
            self.remote = None;
            if let Some(cfg) = want {
                match crate::remote::start(&cfg, ctx) {
                    Ok(r) => {
                        self.toast(format!("Remote control listening on port {}", r.server.port()), false);
                        self.remote = Some(r);
                    }
                    Err(e) => {
                        self.toast(format!("Remote control couldn't start on port {}: {e}", cfg.port), true);
                        self.settings.remote.enabled = false;
                    }
                }
            }
        }
        let Some(calls) = self.remote.as_ref().map(|r| r.calls.clone()) else { return };
        for call in calls.try_iter() {
            let reply = self.handle_remote(&call.request_type, &call.data);
            let _ = call.reply.send(reply);
        }
        // Change events.
        let program = self.scenes.current;
        let st = self.engine.status();
        let now = (program, st.recording.active, st.streaming.active, self.studio_mode);
        if now != self.remote_seen {
            let before = self.remote_seen;
            self.remote_seen = now;
            if before.0 == usize::MAX {
                return;
            }
            let Some(r) = &self.remote else { return };
            use ferrous_remote::intent;
            use serde_json::json;
            if before.0 != now.0 {
                let name = self.scenes.scenes.get(program).map(|s| s.name.clone()).unwrap_or_default();
                r.server.emit("CurrentProgramSceneChanged", intent::SCENES, json!({ "sceneName": name }));
            }
            if before.1 != now.1 {
                let state = if now.1 { "OBS_WEBSOCKET_OUTPUT_STARTED" } else { "OBS_WEBSOCKET_OUTPUT_STOPPED" };
                r.server.emit(
                    "RecordStateChanged",
                    intent::OUTPUTS,
                    json!({ "outputActive": now.1, "outputState": state, "outputPath": st.recording_path.map(|p| p.display().to_string()) }),
                );
            }
            if before.2 != now.2 {
                let state = if now.2 { "OBS_WEBSOCKET_OUTPUT_STARTED" } else { "OBS_WEBSOCKET_OUTPUT_STOPPED" };
                r.server.emit("StreamStateChanged", intent::OUTPUTS, json!({ "outputActive": now.2, "outputState": state }));
            }
            if before.3 != now.3 {
                r.server.emit("StudioModeStateChanged", intent::UI, json!({ "studioModeEnabled": now.3 }));
            }
        }
    }
}
