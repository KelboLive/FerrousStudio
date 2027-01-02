//! Controls dock, start/stop machinery, output lifecycle and the pre-flight gate.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::sources::SourceAction;
use super::*;

/// See `FerrousApp::starting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartKind {
    Record,
    Stream,
    Replay,
}

/// The Controls line for one finished output: `(text, is_error, hover)`.
///
/// Kept separate from the widget so the wording (and the "not retried" promise) can be tested
/// without an egui frame.
///
/// The four outcomes are four different sentences: a clean stop, a **valid file with a gap** (E4:
/// the muxer could not keep up, the packets are gone, nothing is retried), a failed stop (the
/// low-space guard is one), and a cancelled start. A gapped stop uses the engine's own `gap_note`
/// and its closing promise verbatim — the same words the stop event/toast carries — so the dock and
/// the toast cannot describe the same file differently. `text` is what the label shows *and* what
/// the screen reader announces; colour is only an extra cue.
fn stop_summary(what: &str, r: &ferrous_engine::StopReport) -> (String, bool, String) {
    use ferrous_engine::StopOutcome;
    match r.outcome() {
        StopOutcome::StoppedWithGaps => {
            // The engine builds this sentence at stop time (`gap_note_for`): it names the resource
            // that could not keep up, the lost-packet count and what that means for the output. Use
            // it verbatim rather than phrasing the same fact a second way. The fallback covers a
            // hand-built report and is the engine's own clause without the resource noun.
            let note = match r.gap_note.as_deref().filter(|n| !n.is_empty()) {
                Some(note) => note.to_string(),
                None => format!(
                    "{} encoded packets were lost, so the file is valid but has a gap",
                    r.packets_dropped
                ),
            };
            // The engine's own lead: a file is "saved with gaps", a stream "ended with gaps".
            let verb = if what == "stream" { "ended" } else { "saved" };
            (
                format!(
                    "{what} {verb} with gaps · {} · {note}. Nothing was truncated or deleted.",
                    fmt_bytes(r.bytes_written)
                ),
                // A valid, kept file is not the error colour, but it is not silent either: the
                // sentence says "saved with gaps", and the warning ink makes the row findable.
                true,
                format!(
                    "Final size {}. {} frames written in {}. {note}. Nothing was truncated or deleted.",
                    fmt_bytes(r.bytes_written),
                    r.frames_written,
                    fmt_duration(r.elapsed)
                ),
            )
        }
        StopOutcome::Stopped => {
            // Less than this nobody sees or hears. The exact number is in the tip.
            let note = match r.drift_ms {
                Some(ms) if ms.abs() >= 100.0 => {
                    format!(" · picture and sound {:.1} s apart", ms.abs() / 1000.0)
                }
                Some(_) => String::new(),
                None => " · no sound".to_string(),
            };
            let drift = r
                .drift_ms
                .map(|ms| {
                    let first = if ms < 0.0 { "behind" } else { "ahead of" };
                    format!(" The picture ended {:.1} ms {first} the sound.", ms.abs())
                })
                .unwrap_or_default();
            (
                format!("{what} stopped · {}{note}", fmt_bytes(r.bytes_written)),
                false,
                format!(
                    "Final size {}. {} frames written in {}.{drift}",
                    fmt_bytes(r.bytes_written),
                    r.frames_written,
                    fmt_duration(r.elapsed)
                ),
            )
        }
        StopOutcome::StoppedWithError => {
            let why = r.error.as_deref().unwrap_or("the output failed");
            (
                format!("{what} stopped with error · {why} · not retried"),
                true,
                format!(
                    "It wrote {} before it failed. Nothing retries a stop that failed: fix the problem (disk full, folder removed, connection lost) and start again.",
                    fmt_bytes(r.bytes_written)
                ),
            )
        }
        StopOutcome::Cancelled => (
            format!("{what} cancelled · nothing written"),
            false,
            "The start was stopped before its first frame, so no file or connection was left behind."
                .to_string(),
        ),
    }
}

/// A file size the way the Controls line says it: `12.4 MB`, `1.2 GB` above a thousand MB.
fn fmt_bytes(bytes: u64) -> String {
    let gb = bytes as f64 / 1_073_741_824.0;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    }
}

/// The replay buffer that goes on and off with the stream (Settings > Recording). It watches the
/// stream itself, so it works however the stream was started: button, hotkey, remote or TikTok.
#[derive(Default)]
pub(super) struct ReplayFollow {
    was_live: bool,
    /// The buffer that is running was started here, so it is ours to stop.
    ours: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ReplayStep {
    Nothing,
    Start,
    Stop,
}

impl ReplayFollow {
    /// `replay` is running or on its way up (`starting`).
    fn step(
        &mut self,
        live: bool,
        replay: bool,
        starting: bool,
        wanted: &ferrous_core::settings::ReplaySettings,
    ) -> ReplayStep {
        let went_live = live && !self.was_live;
        self.was_live = live;
        if went_live {
            if wanted.with_stream && !replay && !starting {
                self.ours = true;
                return ReplayStep::Start;
            }
        } else if self.ours && !starting {
            if !replay {
                // Stopped by hand, or it never came up.
                self.ours = false;
            } else if !live {
                self.ours = false;
                if !wanted.keep_after_stream {
                    return ReplayStep::Stop;
                }
            }
        }
        ReplayStep::Nothing
    }
}

impl FerrousApp {
    pub(super) fn replay_with_stream(&mut self) {
        let live = self.engine.is_streaming();
        let replay = self.engine.is_replay_active();
        let starting = self.is_starting(StartKind::Replay);
        let step = self
            .replay_follow
            .step(live, replay, starting, &self.settings.replay);
        if step != ReplayStep::Nothing {
            // Off while it runs and on while it doesn't: the same toggle does both.
            self.perform(HotkeyAction::ToggleReplayBuffer);
        }
    }

    /// Starts an output on a helper thread; its message is shown when it's done (see `poll_starts`).
    pub(super) fn start_in_background(
        &mut self,
        kind: StartKind,
        start: impl FnOnce(ferrous_engine::Control) -> (String, bool) + Send + 'static,
    ) {
        let control = self.engine.control();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(format!("start {kind:?}"))
            .spawn(move || {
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

    /// Whether an output is running (or starting): the engine keeps a live output on the canvas it
    /// started on, so the mode switch may only change the next start while this is true.
    pub(super) fn live_output_running(&self) -> bool {
        self.engine.is_streaming()
            || self.engine.is_recording()
            || self.is_starting(StartKind::Stream)
            || self.is_starting(StartKind::Record)
    }

    /// Applies a mode chosen in a canvas header: immediately, on the one `Settings.output` value
    /// that Settings → Stream also edits, and says what actually happened. A live output keeps its
    /// canvas, so the toast says "next start" instead of pretending it changed shape.
    pub(super) fn set_output_mode(&mut self, mode: OutputMode) {
        let live = self.live_output_running();
        let mut next = self.settings.clone();
        // The same pure handler the headless test drives: it refuses the current mode and a mode
        // that needs a canvas this profile does not have, and writes the accepted one.
        let Some(mode) = super::apply_output_pick(&mut next, mode) else {
            return;
        };
        match self.engine.apply_settings(next.clone()) {
            Ok(()) => {
                self.adopt_settings(next);
                if let Err(e) = self
                    .library
                    .save_profile(&self.active.profile, &self.settings)
                {
                    self.toast(format!("Couldn't save the profile: {e}"), true);
                }
                let text = crate::settings_ui::output_apply_toast(&self.settings, mode, live);
                self.toast(text, false);
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    /// Whether there is anything to choose: a profile with two canvases, outside studio mode (whose
    /// Preview shows two scenes, not a canvas).
    pub(super) fn has_output_switch(&self) -> bool {
        self.vertical_size().is_some() && !self.studio_mode
    }

    /// The Landscape, Vertical or Both switch, at the right end of `room`, when `dock` is the one that
    /// has it.
    pub(super) fn output_switch(
        &mut self,
        ui: &mut egui::Ui,
        room: Rect,
        dock: crate::layout::Dock,
    ) {
        if super::canvas_switch_owner(dock, self.canvases_open.0) != dock {
            return;
        }
        let id = egui::Id::new(("canvas_output", dock.id()));
        if let Some(mode) = super::canvas_output_switch_ui(ui, &self.settings, room, id) {
            self.set_output_mode(mode);
        }
    }

    pub(super) fn controls_dock(&mut self, ui: &mut egui::Ui) {
        if self.settings.ui.simple_mode {
            return self.simple_controls(ui);
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Streaming, recording, the replay pair, the virtual camera, then Settings and the
            // recordings folder: eight rows that share the dock's height within limits, so Stop is
            // never pushed off a short dock.
            let gap = theme::row_gap();
            ui.spacing_mut().item_spacing.y = gap;
            let extra = if self.transitions_open { 0.0 } else { 1.0 };
            let share = (ui.available_height() - gap * (8.0 + extra)) / (8.6 + extra);
            let row_h = share.floor().clamp(theme::control_height_compact(), 42.0);
            self.controls_row_h = row_h;
            let action_h = (row_h * 1.3).round().min(50.0);
            let st = self.engine.status();
            widgets::dock_title(ui, "Controls");
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(StartKind::Stream) {
                "Starting…"
            } else if streaming {
                "Stop Streaming"
            } else {
                "Start Streaming"
            };
            // How long it has been running sits in the button that stops it.
            let time = |active: bool, elapsed| {
                if active {
                    fmt_duration(elapsed)
                } else {
                    String::new()
                }
            };
            // The primary action: the one filled button in the column.
            if widgets::action_button_with(
                ui,
                Some(Icon::Broadcast),
                label,
                &time(st.streaming.active, st.streaming.elapsed),
                streaming,
                action_h,
            )
            .clicked()
            {
                self.request_start(crate::preflight::Kind::Stream);
            }
            let recording = self.engine.is_recording();
            let label = if self.is_starting(StartKind::Record) {
                "Starting…"
            } else if recording {
                "Stop Recording"
            } else {
                "Start Recording"
            };
            // Everything else is one button style, icon tile in the gutter.
            if secondary_action_with(
                ui,
                Lead::Icon(
                    if recording { Icon::Stop } else { Icon::Record },
                    theme::rec(),
                ),
                label,
                &time(st.recording.active, st.recording.elapsed),
                recording,
                true,
                Vec2::new(ui.available_width(), action_h),
            )
            .clicked()
            {
                self.request_start(crate::preflight::Kind::Record);
            }
            self.marker_button(ui, row_h);
            self.replay_and_vcam(ui);
            self.output_lifecycle_line(ui, &st);
            // Studio Mode lives in the Scene Transitions dock; without that dock it is here.
            if !self.transitions_open {
                self.more_disclosure(ui);
            }
            // What runs, then what opens: a double gap keeps the two apart.
            ui.add_space(gap);
            self.settings_and_recordings(ui);
        });
    }

    /// The "More" disclosure: Studio Mode lives here so it never pushes Stop off the dock. One row on
    /// the action grid; the open state is per-dock temp data, as the old collapsing header's was.
    fn more_disclosure(&mut self, ui: &mut egui::Ui) {
        let id = ui.make_persistent_id("controls_more");
        let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        if self.studio_mode {
            open = true;
        }
        if disclosure_row(ui, "More", open, theme::control_height()).clicked() && !self.studio_mode
        {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        if !open {
            return;
        }
        let label = if self.studio_mode {
            "Exit Studio Mode"
        } else {
            "Studio Mode"
        };
        if secondary_action(
            ui,
            Lead::None,
            label,
            self.studio_mode,
            true,
            Vec2::new(ui.available_width(), theme::control_height()),
        )
        .on_hover_text(
            "Edit the next scene privately in a second preview, then push it live with Transition.",
        )
        .clicked()
        {
            self.toggle_studio_mode();
        }
    }

    pub(super) fn toggle_studio_mode(&mut self) {
        self.studio_mode = !self.studio_mode;
        self.studio_scene = self.scenes.current;
        self.selected = None;
    }

    /// The Simple layout's controls: two big buttons and little else.
    fn simple_controls(&mut self, ui: &mut egui::Ui) {
        use crate::preflight::Kind as Start;
        use StartKind as Start2;
        self.controls_row_h = theme::control_height();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Controls");
            // The two big buttons are page-title weight on the control radius; the
            // 52 pt height is the control height plus a section gap.
            let big_h = theme::control_height() + theme::SPACE_XL;
            // One filled button: going live. Recording is the quieter of the two until it runs.
            let big = |ui: &mut egui::Ui, text: &str, active: bool, main: bool| -> egui::Response {
                let (base, ink) = if active {
                    (theme::live(), theme::on(theme::live()))
                } else if main {
                    (theme::accent(), theme::on_accent())
                } else {
                    (theme::surface(), theme::text())
                };
                ui.add_sized(
                    [ui.available_width(), big_h],
                    egui::Button::new(
                        RichText::new(text)
                            .font(theme::font_display(theme::TYPE_DIALOG))
                            .color(ink),
                    )
                    .fill(base)
                    .corner_radius(theme::radius_control() as u8),
                )
            };
            let recording = self.engine.is_recording();
            let label = if self.is_starting(Start2::Record) {
                "…  Starting"
            } else if recording {
                "■  Stop Recording"
            } else {
                "●  Start Recording"
            };
            if big(ui, label, recording, false)
                .on_hover_text("Saves a video of what's in the preview.")
                .clicked()
            {
                self.request_start(Start::Record);
            }
            let st = self.engine.status();
            let hint = if recording {
                format!("Recording… {}", fmt_duration(st.recording.elapsed))
            } else {
                format!("Saves to {}", self.settings.record.folder.display())
            };
            ui.label(RichText::new(hint).small().color(theme::muted()));
            if recording && crate::kit::button(ui, Some(Icon::Star), "Add marker").clicked() {
                self.perform(HotkeyAction::AddMarker);
            }
            ui.add_space(theme::row_gap());
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(Start2::Stream) {
                "…  Starting"
            } else if streaming {
                "■  Stop Streaming"
            } else {
                "Go Live"
            };
            if big(ui, label, streaming, true)
                .on_hover_text("Streams the preview to your streaming service.")
                .clicked()
            {
                self.request_start(Start::Stream);
            }
            let hint = if streaming {
                format!("Live… {}", fmt_duration(st.streaming.elapsed))
            } else {
                format!("To {}", self.settings.stream.service)
            };
            ui.label(RichText::new(hint).small().color(theme::muted()));
            self.output_lifecycle_line(ui, &st);
            self.more_disclosure(ui);
            // The footer sits at the bottom of the card when it is tall: a column
            // that ends in a gap reads as a missing panel.
            let footer = 2.0 * theme::control_height() + theme::row_gap();
            let spare = ui.available_height() - footer;
            if spare.is_finite() && spare > theme::SPACE_L {
                ui.add_space(spare - theme::SPACE_L);
            } else {
                ui.add_space(theme::SPACE_S);
            }
            self.settings_and_recordings(ui);
        });
    }

    /// Settings and the recordings folder, on the same rows as everything above them.
    fn settings_and_recordings(&mut self, ui: &mut egui::Ui) {
        let size = Vec2::new(ui.available_width(), self.controls_row_h);
        let row = |ui: &mut egui::Ui, icon, hue, label| {
            secondary_action(ui, Lead::Icon(icon, hue), label, false, true, size).clicked()
        };
        if row(ui, Icon::Gear, theme::hue::violet(), "Settings") {
            self.settings_win.open_with(&self.settings, &self.scenes);
        }
        if row(ui, Icon::Folder, theme::hue::amber(), "Recordings folder") {
            open_folder(&self.settings.record.folder);
        }
    }

    /// One line under the Controls buttons for the last output that stopped: what it wrote, the
    /// A/V drift at the stop, and whether the stop was clean, saved with gaps, or failed. It reads
    /// the engine's `OutputStatus` (a `last_stop` report exists only while that output is stopped,
    /// since a start clears it), which this dock already polls every frame: no timer, no extra state.
    fn output_lifecycle_line(&self, ui: &mut egui::Ui, st: &ferrous_engine::EngineStatus) {
        let report = st
            .recording
            .last_stop
            .as_ref()
            .map(|r| ("recording", r))
            .or_else(|| st.streaming.last_stop.as_ref().map(|r| ("stream", r)));
        let Some((what, r)) = report else {
            return;
        };
        let (text, is_error, tip) = stop_summary(what, r);
        // The accessible name is the whole reading ("recording saved with gaps — the disk could not
        // keep up …"), not just a label: the state word is in the sentence, so colour is never the
        // only cue.
        let spoken = text.clone();
        ui.add_space(2.0);
        let resp = ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(if is_error {
                        theme::warn()
                    } else {
                        theme::muted()
                    }),
            )
            .truncate(),
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, spoken.clone()));
        resp.on_hover_text(tip);
    }

    /// Instant replay and the virtual camera, stacked full width in the design. Both are the one
    /// secondary action style, so their icons line up in the gutter.
    fn replay_and_vcam(&mut self, ui: &mut egui::Ui) {
        let row_h = self.controls_row_h;
        let replay = self.engine.is_replay_active();
        let label = if self.is_starting(StartKind::Replay) {
            "Starting…"
        } else if replay {
            "Stop Replay Buffer"
        } else {
            "Start Replay Buffer"
        };
        let toggle = secondary_action(
            ui,
            Lead::Icon(
                if replay { Icon::Stop } else { Icon::Clock },
                theme::hue::cyan(),
            ),
            label,
            replay,
            true,
            Vec2::new(ui.available_width(), row_h),
        )
        .on_hover_text(
            "Keeps the last few seconds in memory so you can save a replay after something happens.",
        )
        .clicked();
        let save = secondary_action(
            ui,
            Lead::Icon(Icon::Save, theme::hue::green()),
            "Save Replay",
            false,
            replay,
            Vec2::new(ui.available_width(), row_h),
        )
        // A disabled row still hovers (Sense::hover), so the why must be the tip
        // itself: `on_disabled_hover_text` keys off the Ui's enabled flag, not ours.
        .on_hover_text(if replay {
            "Writes the replay buffer to a file now."
        } else {
            "Start the replay buffer first; it holds the last few seconds."
        })
        .clicked();
        if toggle {
            self.perform(HotkeyAction::ToggleReplayBuffer);
        }
        if save {
            self.perform(HotkeyAction::SaveReplay);
        }
        let vcam = self.engine.virtual_camera_status();
        let label = match vcam {
            None => "Start Virtual Camera".to_string(),
            Some((true, _)) => "Stop Virtual Camera (in use)".to_string(),
            Some((false, _)) => "Stop Virtual Camera".to_string(),
        };
        let r = secondary_action(
            ui,
            Lead::Icon(Icon::Webcam, theme::hue::blue()),
            &label,
            vcam.is_some(),
            true,
            Vec2::new(ui.available_width(), row_h),
        )
        .on_hover_text(
            "\"Ferrous Studio Virtual Camera\" (1080p30) for Zoom, Teams, Discord, browsers… Needs Windows 11 and the camera installed once (Tools → Install Virtual Camera).",
        );
        if r.clicked() {
            if vcam.is_some() {
                self.engine.stop_virtual_camera();
            } else if let Err(e) = self.engine.start_virtual_camera() {
                self.toast(format!("{e:#}"), true);
            }
        }
        if vcam.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
    }

    pub(super) fn set_simple_mode(&mut self, simple: bool) {
        self.layout.set_simple(&mut self.settings.ui, simple);
        if simple {
            self.studio_mode = false;
        }
        self.toast(
            if simple {
                "Simple mode: just the essentials."
            } else {
                "Advanced mode: every panel and menu."
            },
            false,
        );
    }

    /// Start (or stop) recording / streaming from a button: when starting,
    /// look for the usual problems first.
    pub(super) fn request_start(&mut self, kind: crate::preflight::Kind) {
        use crate::preflight::Kind;
        let (active, action) = match kind {
            Kind::Record => (self.engine.is_recording(), HotkeyAction::ToggleRecording),
            Kind::Stream => (self.engine.is_streaming(), HotkeyAction::ToggleStreaming),
        };
        if self.is_starting(if kind == Kind::Record {
            StartKind::Record
        } else {
            StartKind::Stream
        }) {
            return; // already on its way
        }
        if !active && self.start_needs_answer(kind) {
            self.ask_canvas(kind);
            return; // the answer comes back here
        }
        // Eric is the settings-level Go Live gate. Tips are never a reason to stop a start;
        // blockers and warnings are what he is for. "Go live anyway" calls `perform` directly,
        // so the gate cannot re-arm itself.
        if kind == Kind::Stream && !active {
            let advice = crate::helper::pre_stream_advice(&self.settings, &self.eric_status());
            if advice
                .iter()
                .any(|a| a.severity != crate::helper::Severity::Tip)
            {
                self.eric_advice = Some(advice);
                self.eric_on_demand = false;
                self.eric_sleepy = false;
                self.eric_gate = true;
                return;
            }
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

    pub(super) fn run_preflight(
        &self,
        kind: crate::preflight::Kind,
    ) -> Vec<crate::preflight::Check> {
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
                    SourceConfig::DisplayCapture { monitor_index, .. }
                    | SourceConfig::DxgiDisplayCapture { monitor_index, .. } => {
                        Some(*monitor_index)
                    }
                    _ => None,
                },
                video: !matches!(i.source, SourceConfig::ApplicationAudio { .. }),
            })
            .collect();
        let channels = self.engine.mixer().channels();
        let muted = |id: &str| {
            channels
                .iter()
                .find(|c| c.id == id && c.active())
                .map(|c| c.muted())
        };
        let (working, found) = match &*self.probe.lock() {
            ProbeState::Done(p) => (
                Some(p.working.iter().map(|e| e.name.to_string()).collect()),
                true,
            ),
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
                if let Some(c) = self
                    .engine
                    .mixer()
                    .channels()
                    .into_iter()
                    .find(|c| c.id == id)
                {
                    c.set_muted(false);
                }
            }
            Fix::AddSource => self.open_add_source(),
        }
    }
}

#[cfg(test)]
mod replay_follow_tests {
    use super::{ReplayFollow, ReplayStep::*};
    use ferrous_core::settings::ReplaySettings;

    fn want(with_stream: bool, keep_after_stream: bool) -> ReplaySettings {
        ReplaySettings {
            with_stream,
            keep_after_stream,
            ..Default::default()
        }
    }

    #[test]
    fn it_goes_on_and_off_with_the_stream() {
        let (mut f, w) = (ReplayFollow::default(), want(true, false));
        assert_eq!(f.step(false, false, false, &w), Nothing);
        assert_eq!(f.step(true, false, false, &w), Start);
        assert_eq!(f.step(true, false, true, &w), Nothing);
        assert_eq!(f.step(true, true, false, &w), Nothing);
        assert_eq!(f.step(false, true, false, &w), Stop);
        assert_eq!(f.step(false, false, false, &w), Nothing);
    }

    #[test]
    fn a_stream_that_ends_at_once_still_stops_it() {
        let (mut f, w) = (ReplayFollow::default(), want(true, false));
        assert_eq!(f.step(true, false, false, &w), Start);
        assert_eq!(f.step(false, false, true, &w), Nothing);
        assert_eq!(f.step(false, true, false, &w), Stop);
    }

    #[test]
    fn it_can_stay_on_after_the_stream() {
        let (mut f, w) = (ReplayFollow::default(), want(true, true));
        assert_eq!(f.step(true, false, false, &w), Start);
        assert_eq!(f.step(true, true, false, &w), Nothing);
        assert_eq!(f.step(false, true, false, &w), Nothing);
    }

    #[test]
    fn a_buffer_somebody_started_is_left_alone() {
        let (mut f, w) = (ReplayFollow::default(), want(true, false));
        assert_eq!(f.step(true, true, false, &w), Nothing);
        assert_eq!(f.step(false, true, false, &w), Nothing);
        // Stopped by hand during the stream, then started again: theirs from then on.
        assert_eq!(f.step(true, false, false, &w), Start);
        assert_eq!(f.step(true, true, false, &w), Nothing);
        assert_eq!(f.step(true, false, false, &w), Nothing);
        assert_eq!(f.step(true, true, false, &w), Nothing);
        assert_eq!(f.step(false, true, false, &w), Nothing);
    }

    #[test]
    fn off_means_off() {
        let (mut f, w) = (ReplayFollow::default(), want(false, false));
        assert_eq!(f.step(true, false, false, &w), Nothing);
        assert_eq!(f.step(false, false, false, &w), Nothing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_engine::{StopReport, StopStatus};
    use std::time::Duration;

    fn report(
        status: StopStatus,
        bytes_written: u64,
        drift_ms: Option<f32>,
        error: Option<&str>,
    ) -> StopReport {
        StopReport {
            status,
            bytes_written,
            bytes_piped: 0,
            frames_written: 120,
            elapsed: Duration::from_secs(2),
            drift_ms,
            audio_chunks_dropped: 0,
            packets_dropped: 0,
            gap_note: None,
            error: error.map(str::to_string),
        }
    }

    /// E4's shape: a stopped output that lost encoded packets, so `outcome()` is
    /// `StoppedWithGaps`, with the engine's note (built by `gap_note_for`).
    fn gapped_report(bytes_written: u64, lost: u64, note: &str) -> StopReport {
        StopReport {
            packets_dropped: lost,
            gap_note: Some(note.to_string()),
            ..report(StopStatus::Stopped, bytes_written, Some(0.2), None)
        }
    }

    #[test]
    fn a_clean_stop_says_size_and_drift_only_when_it_matters() {
        let (text, is_error, tip) = stop_summary(
            "recording",
            &report(StopStatus::Stopped, 13_000_000, Some(0.2), None),
        );
        assert_eq!(text, "recording stopped · 12.4 MB");
        let (far, ..) = stop_summary(
            "recording",
            &report(StopStatus::Stopped, 13_000_000, Some(-240.0), None),
        );
        assert_eq!(
            far,
            "recording stopped · 12.4 MB · picture and sound 0.2 s apart"
        );
        assert!(
            !text.contains("gap"),
            "a clean stop must not mention gaps: {text}"
        );
        assert!(
            !text.contains("truncated"),
            "a clean stop must not mention truncation: {text}"
        );
        assert!(!is_error);
        assert!(tip.contains("120 frames"));
    }

    /// E4 in the Controls dock: a valid file with a hole is not a clean stop. The line says
    /// "saved with gaps", names the count via the engine's own `gap_note`, and keeps the engine's
    /// "Nothing was truncated or deleted." promise verbatim. It never says "failed".
    #[test]
    fn a_gapped_recording_says_it_was_saved_with_gaps_and_not_truncated() {
        let note = "the disk could not keep up: 4 encoded packets were lost, so the file is valid \
                    but has a gap";
        let (text, is_error, tip) = stop_summary("recording", &gapped_report(13_000_000, 4, note));
        assert_eq!(
            text,
            "recording saved with gaps · 12.4 MB · the disk could not keep up: 4 encoded packets \
             were lost, so the file is valid but has a gap. Nothing was truncated or deleted."
        );
        assert!(text.contains("saved with gaps"), "{text}");
        assert!(text.contains("4 encoded packets were lost"), "{text}");
        assert!(text.contains("the file is valid"), "{text}");
        assert!(text.contains("Nothing was truncated or deleted."), "{text}");
        assert!(
            !text.contains("failed"),
            "a gapped file did not fail: {text}"
        );
        assert!(is_error, "a gap is not silent");
        assert!(tip.contains(note), "{tip}");
        assert!(tip.contains("Nothing was truncated or deleted."), "{tip}");
        assert!(tip.contains("120 frames"), "{tip}");
    }

    /// The engine's lead differs for a stream: "ended with gaps", not "saved".
    #[test]
    fn a_gapped_stream_says_it_ended_with_gaps() {
        let note =
            "the network could not keep up: 2 encoded packets were lost, so the stream lost \
                    pictures";
        let (text, is_error, _) = stop_summary("stream", &gapped_report(1_048_576, 2, note));
        assert!(text.starts_with("stream ended with gaps · "), "{text}");
        assert!(text.contains(note), "{text}");
        assert!(text.contains("Nothing was truncated or deleted."), "{text}");
        assert!(is_error);
    }

    /// Even a hand-built report (no note) still names the count instead of going quiet.
    #[test]
    fn a_gapped_report_without_a_note_still_names_the_count() {
        let mut r = gapped_report(0, 3, "");
        r.gap_note = None;
        let (text, _, _) = stop_summary("recording", &r);
        assert!(text.contains("3 encoded packets were lost"), "{text}");
        assert!(text.contains("the file is valid but has a gap"), "{text}");
        assert!(text.contains("Nothing was truncated or deleted."), "{text}");
    }

    #[test]
    fn a_video_only_stop_does_not_invent_a_drift() {
        let (text, _, _) = stop_summary(
            "recording",
            &report(StopStatus::Stopped, 1_048_576, None, None),
        );
        assert!(text.ends_with("no sound"), "{text}");
    }

    #[test]
    fn a_disk_error_says_it_is_not_retried() {
        let (text, is_error, _) = stop_summary(
            "recording",
            &report(
                StopStatus::StoppedWithError,
                1_048_576,
                None,
                Some("No space left on device"),
            ),
        );
        assert!(text.contains("stopped with error"), "{text}");
        assert!(text.contains("No space left on device"), "{text}");
        assert!(text.ends_with("not retried"), "{text}");
        assert!(
            !text.contains("saved with gaps"),
            "a failed stop is not a saved one: {text}"
        );
        assert!(is_error);
    }

    #[test]
    fn a_cancelled_start_says_nothing_was_written() {
        let (text, is_error, _) =
            stop_summary("stream", &report(StopStatus::Cancelled, 0, None, None));
        assert_eq!(text, "stream cancelled · nothing written");
        assert!(!is_error);
    }

    /// The three outcomes a user must tell apart without the log: each has its own opening, and
    /// none of the sentences is another one. (The return value is also the accessible name — the
    /// lifecycle label announces this exact string.)
    #[test]
    fn a_clean_stop_a_gapped_stop_and_a_low_space_stop_read_differently() {
        let clean = stop_summary(
            "recording",
            &report(StopStatus::Stopped, 1_048_576, Some(0.0), None),
        )
        .0;
        let gaps = stop_summary(
            "recording",
            &gapped_report(
                1_048_576,
                4,
                "the disk could not keep up: 4 encoded packets were lost, so the file is valid but \
                 has a gap",
            ),
        )
        .0;
        let low = stop_summary(
            "recording",
            &report(
                StopStatus::StoppedWithError,
                1_048_576,
                None,
                Some("No space left on device"),
            ),
        )
        .0;
        assert!(clean.starts_with("recording stopped · "), "{clean}");
        assert!(gaps.starts_with("recording saved with gaps · "), "{gaps}");
        assert!(low.starts_with("recording stopped with error · "), "{low}");
        assert_ne!(clean, gaps);
        assert_ne!(clean, low);
        assert_ne!(gaps, low);
    }

    #[test]
    fn sizes_use_mb_below_a_gigabyte_and_gb_above() {
        assert_eq!(fmt_bytes(13_000_000), "12.4 MB");
        assert_eq!(fmt_bytes(1_200_000_000), "1.1 GB");
        assert_eq!(fmt_bytes(0), "0.0 MB");
    }
}
