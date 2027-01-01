//! Application hooks and lifecycle.
//!
//! This module handles application hooks and lifecycle.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

impl FerrousApp {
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
        // The floor is in points and the OS minimum in physical pixels: egui translates
        // `MinInnerSize` when it is sent and never rescales it, so without this the point floor
        // silently shrinks at 150 %. Re-sent whenever the zoom the window is actually drawn at
        // changes, and once at startup; every other frame this is one comparison, not a command.
        self.min_sent_for = sync_min_inner_size(ctx, z, self.min_sent_for, self.window_floor);
        // Animations Off also stops fades and sliding (it used to be a separate "Reduce motion").
        theme::sync_access(
            ctx,
            self.settings.ui.high_contrast,
            self.settings.ui.meter_patterns,
            !self.settings.ui.animations || theme::system_calm(),
        );

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.settings_win.open_with(&self.settings, &self.scenes);
        }
        // Ctrl+Shift+V: a picture on the clipboard becomes a source. Plain Ctrl+V still pastes
        // text into text fields.
        if ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::V,
            )
        }) {
            self.paste_image_as_source();
        }
        if self.palette.open {
            let items = self.palette_items();
            if let Some(cmd) = self.palette.show(ctx, &items) {
                self.run_command(cmd);
            }
        }
        self.canvas_question_window(ctx);
        self.rehearse_windows(ctx);
        self.preflight_window(ctx);
        crate::help::troubleshooting(
            ctx,
            &mut self.troubleshooting,
            &mut self.troubleshooting_filter,
        );

        let first_run_over = self.settings.ui.setup_done || self.setup_dismissed;
        if !self.settings.ui.tour_done
            && first_run_over
            && self.setup.is_none()
            && self.wizard.is_none()
            // One Eric at a time: the tour waits while his card is up.
            && self.eric_advice.is_none()
        {
            let progress = crate::help::Progress {
                has_source: self.scenes.scenes.iter().any(|s| !s.items.is_empty()),
                recording: self.engine.is_recording(),
            };
            if let crate::help::TourEvent::Done = {
                let prefs = crate::eric::Prefs::from_settings(&self.settings);
                crate::help::tour(ctx, &mut self.tour_step, progress, prefs)
            } {
                self.settings.ui.tour_done = true;
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
            }
        }

        // The ten-minute idle nudge: one wake at the deadline, moved by input, and only while it
        // has not been shown or dismissed. Eric is Sleepy for it; blockers/warnings still gate.
        let now = ctx.input(|i| i.time);
        if self.eric_last_input <= 0.0 {
            self.eric_last_input = now; // first frame: never start "already idle"
        }
        if ctx.input(|i| !i.events.is_empty()) {
            self.eric_last_input = now;
        }
        let idle = (now - self.eric_last_input).max(0.0);
        if !self.eric_nudged && !self.settings.ui.eric_dismissed {
            if idle >= 10.0 * 60.0 {
                let status = self.eric_status();
                let advice = crate::helper::pre_stream_advice(&self.settings, &status);
                if crate::helper::idle_nudge_due(
                    &status,
                    &advice,
                    std::time::Duration::from_secs_f64(idle),
                    self.eric_nudged,
                ) {
                    self.eric_advice = Some(advice);
                    self.eric_on_demand = false;
                    self.eric_sleepy = true;
                    self.eric_nudged = true;
                    ctx.request_repaint(); // the card is drawn after this hook
                }
            } else {
                // One wake at the ten-minute mark; input moves it. No polling loop.
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(10.0 * 60.0 - idle));
            }
        }
    }
}
