//! Scene edit history (undo/redo).
//!
//! This module handles scene edit history (undo/redo).

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

impl FerrousApp {
    pub(super) fn undo_edit(&mut self) {
        self.history.note_faders(self.faders());
        let undone = self.history.undo(&mut self.scenes);
        if undone {
            // What was undone is what a redo would do.
            let what = self.history.redo_label().unwrap_or_default();
            self.after_history(format!("Undid {what}"));
        } else {
            self.toast("Nothing to undo.", false);
        }
    }

    pub(super) fn redo_edit(&mut self) {
        self.history.note_faders(self.faders());
        if self.history.redo(&mut self.scenes) {
            let what = self.history.undo_label().unwrap_or_default();
            self.after_history(format!("Redid {what}"));
        } else {
            self.toast("Nothing to redo.", false);
        }
    }

    /// The faders the scenes don't have: desktop sound, the microphone and extra devices.
    fn faders(&self) -> crate::history::Faders {
        self.engine
            .mixer()
            .channels()
            .iter()
            .filter(|c| {
                let extra = &self.settings.audio.extra_inputs;
                ["desktop", "mic", "soundboard"].contains(&c.id.as_str())
                    || extra.iter().any(|e| e.id == c.id)
            })
            .map(|c| (c.id.clone(), c.name.lock().clone(), c.volume()))
            .collect()
    }

    fn after_history(&mut self, what: String) {
        // The mixer owns the volume of what is playing, and copies it back into the scenes: without
        // this it would write the old volume over the one just restored, as a new edit, and every
        // undo after it would do the same again.
        let mixer = self.engine.mixer();
        for item in self.scenes.scenes.iter().flat_map(|s| &s.items) {
            if let Some(ch) = mixer.channel(&format!("source-{}", item.id)) {
                ch.set_volume(item.audio_volume);
            }
        }
        for (id, _, volume) in self.history.faders() {
            if let Some(ch) = mixer.channel(id) {
                ch.set_volume(*volume);
            }
            if id == "soundboard" {
                self.settings.soundboard.channel.volume = *volume;
            }
            let extra = &mut self.settings.audio.extra_inputs;
            if let Some(e) = extra.iter_mut().find(|e| e.id == *id) {
                e.volume = *volume;
            }
        }
        if self.selected.is_some_and(|id| {
            !self
                .scenes
                .scenes
                .iter()
                .any(|s| s.items.iter().any(|i| i.id == id))
        }) {
            self.selected = None;
        }
        self.toasts
            .retain(|t| !t.text.starts_with("Undid ") && !t.text.starts_with("Redid "));
        self.toast(what, false);
    }

    /// Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y, unless a text field has the keyboard,
    /// then settles the edit for the history.
    pub(super) fn history_tick(&mut self, ctx: &egui::Context) {
        // A text field keeps its own undo. A slider or a button that has the focus doesn't, so the
        // keys still work there.
        let typing = ctx.text_edit_focused();
        if !typing {
            let (undo, redo) = ctx.input_mut(|i| {
                let redo = i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::Z,
                ) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
                (
                    !redo && i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z),
                    redo,
                )
            });
            if undo {
                self.undo_edit();
            } else if redo {
                self.redo_edit();
            }
        }
        let busy = typing || ctx.input(|i| i.pointer.any_down());
        let was_evicted = self.history.evicted_steps() > 0;
        if ctx.input(|i| !i.events.is_empty()) {
            // The change may be too fresh to look at now, and nothing else may wake the window.
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if self.history.due() {
            self.history.note_faders(self.faders());
            self.history.observe(&self.scenes, busy);
        }
        if !was_evicted && self.history.evicted_steps() > 0 {
            // The byte cap dropped the oldest steps; say so once when it first fires; the log records every trim.
            if let Some(note) = self.history.evicted_note() {
                self.toast(note, false);
            }
        }
    }
}
