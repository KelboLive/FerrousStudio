// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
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
        if self.selected.is_some_and(|id| {
            !self
                .scenes
                .scenes
                .iter()
                .any(|s| s.items.iter().any(|i| i.id == id))
        }) {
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
        self.history.observe(&self.scenes, busy);
        if !was_evicted && self.history.evicted_steps() > 0 {
            // The byte cap dropped the oldest steps; say so once when it first fires; the log records every trim.
            if let Some(note) = self.history.evicted_note() {
                self.toast(note, false);
            }
        }
    }
}
