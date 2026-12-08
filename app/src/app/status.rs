//! The status bar and its measured cell/run helpers.
//!
//! Split out of `app` (see `docs/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::*;

/// A status chip ("● LIVE 00:42", "REC 00:03:12"): the one chip style, shared by
/// the top bar and the Controls header.
pub(super) fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.linear_multiply(0.16))
        .stroke(Stroke::new(1.0, color.linear_multiply(0.85)))
        .corner_radius(CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(
            theme::SPACE_S as i8,
            theme::SPACE_XS as i8,
        ))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(theme::SPACE_S), Sense::hover());
                ui.painter()
                    .circle_filled(dot.center(), theme::SPACE_S / 2.0, color);
                ui.label(
                    RichText::new(text)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(color),
                );
            });
        });
}

/// The measured width of the two always-on status chips (loudness + dropped) and
/// of the full set; below them the bar collapses the advanced groups.
const STATUS_SESSION_MIN: f32 = 200.0;

const STATUS_FULL_MIN: f32 = 430.0;

/// How much of the status bar fits in `room` points.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StatusDetail {
    /// Nothing beyond the always-visible groups.
    Minimal,
    /// Loudness and dropped, no link/encoder pair.
    Session,
    /// Everything, the encoder right-aligned.
    Full,
}

fn status_detail(room: f32) -> StatusDetail {
    // A non-finite room (an auto-sized row) is treated like "no room", so the
    // bar collapses instead of asking for an infinite width.
    if !room.is_finite() || room <= STATUS_SESSION_MIN {
        StatusDetail::Minimal
    } else if room > STATUS_FULL_MIN {
        StatusDetail::Full
    } else {
        StatusDetail::Session
    }
}

/// Whole LU, never 0 while off target (the ±1 LU band covers that).
fn loudness_lu(delta: f32) -> i32 {
    delta.abs().round().max(1.0) as i32
}

/// One cell of the status bar: a group's name or one of its values. One face and
/// one size for all of them — see the note in `status_bar`.
struct StatusCell {
    text: String,
    ink: Color32,
    /// This cell starts a group: a faint dot is drawn before it (except the first).
    group_start: bool,
    tip: Option<String>,
}

impl StatusCell {
    /// A group's name, in the muted ink.
    fn label(text: &str) -> Self {
        Self {
            text: text.to_string(),
            ink: theme::muted(),
            group_start: false,
            tip: None,
        }
    }

    /// A value: a figure or a word that is data (the renderer, the verdict, the
    /// link state), in the ink the caller means.
    fn value(text: String, ink: Color32) -> Self {
        Self {
            text,
            ink,
            group_start: false,
            tip: None,
        }
    }

    fn group(mut self) -> Self {
        self.group_start = true;
        self
    }

    fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tip = Some(tip.into());
        self
    }
}

/// The gap before cell `i` of a run: 4 pt inside a group (label ↔ value) and
/// 12 pt between groups — the 4 pt dot sits centred in that gap, 4 pt of air on
/// each side. One function so the measurement and the painting cannot disagree
/// about the rhythm.
fn status_gap_before(cells: &[StatusCell], i: usize, leading_dot: bool) -> f32 {
    let grouped = cells[i].group_start && (i > 0 || leading_dot);
    if grouped {
        theme::SPACE_S + theme::SPACE_XS
    } else if i > 0 {
        theme::SPACE_XS
    } else {
        0.0
    }
}

/// Paints one status token with its line box on the bar's baseline and returns
/// the x just after it. `LEFT_BOTTOM` is what puts every token on one line.
fn status_token(
    ui: &egui::Ui,
    x: f32,
    baseline: f32,
    text: &str,
    font: &egui::FontId,
    color: Color32,
) -> f32 {
    ui.painter()
        .text(
            egui::pos2(x, baseline),
            Align2::LEFT_BOTTOM,
            text,
            font.clone(),
            color,
        )
        .right()
}

/// The faint dot between groups, centred in the gap and on the tokens' vertical
/// middle.
fn status_dot(ui: &egui::Ui, centre: egui::Pos2) {
    ui.painter()
        .circle_filled(centre, theme::SPACE_XS / 2.0, theme::faint());
}

fn status_token_width(ui: &egui::Ui, font: &egui::FontId, c: &StatusCell) -> f32 {
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(c.text.clone(), font.clone(), c.ink)
            .size()
            .x
    })
}

/// One run of cells and the bar state it is painted with: one face, one
/// baseline, one vertical middle, and whether it opens with a separator.
struct StatusLine<'a> {
    font: &'a egui::FontId,
    baseline: f32,
    mid: f32,
    cells: &'a [StatusCell],
    leading_dot: bool,
    /// Distinguishes the tooltip ids of one run from another's.
    run: usize,
}

impl StatusLine<'_> {
    /// How wide the run will be: its tokens plus the shared rhythm.
    fn width(&self, ui: &egui::Ui) -> f32 {
        let mut w = 0.0;
        for (i, c) in self.cells.iter().enumerate() {
            w += status_gap_before(self.cells, i, self.leading_dot);
            w += status_token_width(ui, self.font, c);
        }
        w
    }

    /// Paints the run from `x` on the one baseline; returns the x after it.
    fn draw(&self, ui: &egui::Ui, mut x: f32) -> f32 {
        for (i, c) in self.cells.iter().enumerate() {
            let gap = status_gap_before(self.cells, i, self.leading_dot);
            if gap > 0.0 && c.group_start {
                // The dot lives inside the 12 pt gap, so it adds no width.
                status_dot(ui, egui::pos2(x + gap / 2.0, self.mid));
            }
            x += gap;
            let left = x;
            x = status_token(ui, x, self.baseline, &c.text, self.font, c.ink);
            if let Some(tip) = &c.tip {
                let r = egui::Rect::from_min_max(
                    egui::pos2(left, self.mid - theme::SPACE_S),
                    egui::pos2(x, self.mid + theme::SPACE_S),
                );
                let _ = ui
                    .interact(
                        r,
                        egui::Id::new(("status_tip", self.run, i)),
                        Sense::hover(),
                    )
                    .on_hover_text(tip);
            }
        }
        x
    }
}

impl FerrousApp {
    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.engine.status();
        // The deferred-mode warning only exists while an output runs (see `adopt_settings`).
        if !self.live_output_running() {
            self.output_mode_deferred = None;
        }
        let bar = ui.max_rect();
        ui.painter().hline(
            bar.x_range(),
            bar.top() + 0.5,
            Stroke::new(1.0, theme::line_soft()),
        );
        // One size, one baseline, one **face** for the whole bar
        // (docs/UI-POLISH.md §6.4). Every token — label, number, unit — is
        // TYPE_MICRO in the UI face, painted bottom-aligned to one y, so a digit
        // cannot outgrow the word beside it: at one size the mono face's cap and
        // x-height are visibly larger than the UI face's. There is nothing to
        // align tabularly in a flowing row; figures that must line up are in the
        // mixer and the Stats docks, where mono keeps its place.
        let font = theme::font_ui(theme::TYPE_MICRO);
        let baseline = theme::ink_baseline_in(ui, bar, &font);
        let mid = bar.center().y;

        // Grouped by meaning: GPU · fps · render · lagged · stream/rec ·
        // loudness · dropped · network · encoder.
        let mut head: Vec<StatusCell> = Vec::new();
        let mut row = |c: StatusCell| head.push(c);
        row(StatusCell::label("GPU").group());
        // `st.renderer` already reads "GPU: RTX …": the label above is the label.
        row(StatusCell::value(
            st.renderer
                .strip_prefix("GPU: ")
                .unwrap_or(&st.renderer)
                .to_string(),
            theme::text(),
        ));
        row(StatusCell::label("fps").group());
        row(StatusCell::value(format!("{:.1}", st.fps), theme::text()));
        // The mode is the one value that decides what this pipeline is making, so it is always
        // answerable here without opening a dock or Settings. Muted when it is what will start;
        // warn while a running output still keeps the canvas it started on.
        let deferred = self.output_mode_deferred.is_some();
        row(StatusCell::label("output").group());
        row(StatusCell::value(
            format!(
                "{} · {}",
                crate::settings_ui::output_mode_name(self.settings.output),
                crate::settings_ui::output_sessions_text(&self.settings)
            ),
            if deferred {
                theme::warn()
            } else {
                theme::muted()
            },
        )
        .tip(if deferred {
            "The running output keeps the canvas it started on; this mode starts on the next start."
        } else {
            "Landscape, Vertical or Both: the same value as the canvas header and Settings → Stream."
        }));
        if !self.settings.ui.simple_mode {
            row(StatusCell::label("render").group());
            row(StatusCell::value(
                format!("{:.1} ms", st.render_ms),
                theme::text(),
            ));
            row(StatusCell::label("lagged").group());
            row(StatusCell::value(
                st.lagged_frames.to_string(),
                if st.lagged_frames == 0 {
                    theme::muted()
                } else {
                    theme::warn()
                },
            ));
        } else if st.lagged_frames > 0 {
            row(StatusCell::label("lagged").group());
            row(StatusCell::value(
                st.lagged_frames.to_string(),
                theme::warn(),
            ));
        }
        for (name, o) in [("stream", &st.streaming), ("rec", &st.recording)] {
            if o.active {
                let total = (o.frames_written + o.frames_skipped).max(1);
                let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                let speed_ink = if o.speed > 0.0 && o.speed < 0.97 {
                    theme::warn()
                } else {
                    theme::muted()
                };
                row(StatusCell::label(name).group());
                row(StatusCell::value(
                    format!("{:.0} kb/s", o.bitrate_kbps),
                    theme::text(),
                ));
                row(StatusCell::label(&format!(
                    "· skipped {} ({pct:.1}%)",
                    o.frames_skipped
                )));
                row(
                    StatusCell::value(format!("{:.2}x", o.speed), speed_ink).tip(
                        "Encoder speed vs real time. Below 1.0x means the encoder is overloaded.",
                    ),
                );
            }
        }
        // What is left is enough for loudness + dropped only, or for the whole
        // link/encoder pair as well. Measured from the width the fixed groups
        // actually take, so the decision is about the room that is really left.
        let head_line = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &head,
            leading_dot: false,
            run: 0,
        };
        let head_w = head_line.width(ui);
        let detail = status_detail(bar.width() - head_w);
        // Session health: the mixer's loudness verdict and the frames the
        // encoders could not take. Both are already polled by this frame (engine
        // status, the mixer's atomic loudness reading), so no new timer.
        let mut health: Vec<StatusCell> = Vec::new();
        if detail != StatusDetail::Minimal {
            let mixer = self.engine.mixer();
            let reading = mixer.master_loudness();
            let target = crate::mixer::loudness::LoudnessTarget::load(ui.ctx()).target();
            let verdict = crate::mixer::loudness::loudness_verdict(
                Some(&reading),
                target,
                mixer.loudness_clock_ms(),
            );
            // The verdict in words with its unit, never a bare second number: the
            // reading itself goes in the hover, where there is room to name it.
            use crate::mixer::loudness::LoudnessState;
            let short = match verdict.state {
                LoudnessState::Unknown => "no reading yet".to_string(),
                LoudnessState::OnTarget => "on target".to_string(),
                LoudnessState::Quiet => format!("{} LU under target", loudness_lu(verdict.delta)),
                LoudnessState::Loud => format!("{} LU over target", loudness_lu(verdict.delta)),
            };
            let ink = match verdict.state {
                LoudnessState::OnTarget => theme::ok(),
                LoudnessState::Quiet => theme::accent(),
                LoudnessState::Loud => theme::warn(),
                LoudnessState::Unknown => theme::muted(),
            };
            let reading = verdict.integrated.map_or_else(
                || "no reading".to_string(),
                |lufs| format!("{lufs:.1} LUFS"),
            );
            health.push(StatusCell::label("loudness").group());
            health.push(StatusCell::value(short.clone(), ink).tip(format!(
                "Integrated {reading} against a {target} LUFS target ({short}). The Audio Mixer has the meter, the target chip and the exact numbers."
            )));
            let dropped = st.recording.frames_skipped + st.streaming.frames_skipped;
            health.push(StatusCell::label("dropped").group());
            health.push(
                StatusCell::value(
                    dropped.to_string(),
                    // Zero is not an achievement: colour only means a problem.
                    if dropped == 0 {
                        theme::muted()
                    } else {
                        theme::warn()
                    },
                )
                .tip(format!(
                    "Frames an encoder could not take: recording {} · stream {}.{}",
                    st.recording.frames_skipped,
                    st.streaming.frames_skipped,
                    if detail == StatusDetail::Full {
                        ""
                    } else {
                        " Network and encoder appear when the window is wide enough."
                    }
                )),
            );
        }
        // The link and the encoder read as one pair, right-aligned to the bar's
        // edge instead of trailing the numbers wherever they happen to end.
        let mut tail: Vec<StatusCell> = Vec::new();
        if detail == StatusDetail::Full {
            if st.streaming.reconnecting {
                tail.push(StatusCell::label("network").group().tip(
                    "The stream dropped and is recovering. The encoder keeps running while it retries.",
                ));
                tail.push(StatusCell::value("reconnecting".into(), theme::warn()));
            } else if st.streaming.active {
                let slow = st.streaming.speed > 0.0 && st.streaming.speed < 0.97;
                tail.push(StatusCell::label("network").group().tip(format!(
                    "Streaming at {:.0} kb/s, {:.2}x real time. Change it in Settings → Stream.",
                    st.streaming.bitrate_kbps, st.streaming.speed
                )));
                tail.push(StatusCell::value(
                    format!("{:.0} kb/s", st.streaming.bitrate_kbps),
                    if slow { theme::warn() } else { theme::text() },
                ));
            } else {
                // Not streaming is a neutral state, not an error: faint.
                tail.push(
                    StatusCell::label("network")
                        .group()
                        .tip("Not streaming. The live bitrate appears here while you are on air."),
                );
                tail.push(StatusCell::value("offline".into(), theme::faint()));
            }
            let encoder = if st.streaming.active {
                self.settings.stream.encoder.encoder.clone()
            } else {
                self.settings.effective_record_encoder().encoder.clone()
            };
            tail.push(StatusCell::label("encoder").group().tip(
                "The encoder this session uses. Hardware encoders barely touch the CPU; x264 uses it instead.",
            ));
            tail.push(StatusCell::value(encoder, theme::text()));
        }

        // Paint: the head from the left edge, the health run after it, the tail
        // flush right — all on the one baseline.
        head_line.draw(ui, bar.left());
        if !health.is_empty() {
            StatusLine {
                font: &font,
                baseline,
                mid,
                cells: &health,
                leading_dot: true,
                run: 1,
            }
            .draw(ui, bar.left() + head_w);
        }
        if !tail.is_empty() {
            let tail_line = StatusLine {
                font: &font,
                baseline,
                mid,
                cells: &tail,
                leading_dot: true,
                run: 2,
            };
            let w = tail_line.width(ui);
            tail_line.draw(ui, bar.right() - w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status bar's rhythm is one function for measuring and painting: 4 pt
    /// between a label and its value, 12 pt between groups with the 4 pt dot
    /// centred in it (4 pt of air either side), nothing before the first group.
    #[test]
    fn status_groups_keep_one_rhythm() {
        let cells = vec![
            StatusCell::label("fps").group(),
            StatusCell::value("60.0".into(), eframe::egui::Color32::WHITE),
            StatusCell::label("render").group(),
            StatusCell::value("0.2 ms".into(), eframe::egui::Color32::WHITE),
        ];
        assert_eq!(status_gap_before(&cells, 0, false), 0.0);
        assert_eq!(status_gap_before(&cells, 1, false), crate::theme::SPACE_XS);
        assert_eq!(
            status_gap_before(&cells, 2, false),
            crate::theme::SPACE_S + crate::theme::SPACE_XS
        );
        // A run that follows another opens with the separator.
        assert_eq!(
            status_gap_before(&cells, 0, true),
            crate::theme::SPACE_S + crate::theme::SPACE_XS
        );
        // The dot (SPACE_XS wide) sits in the middle, so each side keeps
        // (12 - 4) / 2 = 4 pt of clearance.
        let between = status_gap_before(&cells, 2, false);
        assert_eq!(
            (between - crate::theme::SPACE_XS) / 2.0,
            crate::theme::SPACE_XS
        );
        // The whole bar is one face (UI), one size, one baseline: at one size the
        // mono face's cap and x-height are visibly larger, so a mono figure
        // outgrows the word beside it. Nothing in a flowing row needs tabular
        // figures; the mixer and Stats docks keep mono where digits line up.
        let font = crate::theme::font_ui(crate::theme::TYPE_MICRO);
        assert_eq!(font.size, crate::theme::TYPE_MICRO);
        assert_eq!(
            font.family,
            crate::fonts::family(crate::fonts::UI),
            "the bar uses the UI face for labels and figures alike"
        );
    }

    /// The status bar drops its advanced groups in two measured steps, and a
    /// non-finite room (an auto-sized row) collapses rather than panicking.
    #[test]
    fn the_status_bar_collapses_in_two_steps() {
        assert_eq!(status_detail(0.0), StatusDetail::Minimal);
        assert_eq!(
            status_detail(STATUS_SESSION_MIN),
            StatusDetail::Minimal,
            "exactly the minimum still collapses"
        );
        assert_eq!(
            status_detail(STATUS_SESSION_MIN + 1.0),
            StatusDetail::Session
        );
        assert_eq!(status_detail(STATUS_FULL_MIN), StatusDetail::Session);
        assert_eq!(status_detail(STATUS_FULL_MIN + 1.0), StatusDetail::Full);
        assert_eq!(status_detail(f32::NAN), StatusDetail::Minimal);
    }
}
