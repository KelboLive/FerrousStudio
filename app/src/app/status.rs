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

/// The head gives up whole cells as the bar narrows, in this order (first dropped first). Every
/// cell of one unit carries the same number, so a unit is never half painted. The live numbers are
/// what the bar is for: `render`/`lagged` are diagnostics the Stats dock also carries, the GPU
/// adapter string is the widest cell and is also in Settings → Advanced, and an output's speed and
/// skipped count are the finest detail of its group. `fps`, the output mode and the live bitrates
/// are never dropped by priority; if even they cannot fit (a bar narrower than the mandatory set),
/// the allocation stops at a whole-cell boundary instead of cutting a word.
const DROP_RENDER: u8 = 1;
const DROP_LAGGED: u8 = 2;
const DROP_ADAPTER: u8 = 3;
const DROP_SPEED: u8 = 4;
const DROP_SKIPPED: u8 = 5;
const DROP_OUTPUT_MODE: u8 = 6;
/// The last drop unit. A cell tagged `0` is never dropped by the priority pass.
const DROP_LAST: u8 = 6;

/// The status bar's width allocation: which head cells paint, and which of the two right-hand runs
/// are shown. `head_w` is measured from the bar's left edge; the health run starts there and the
/// tail is right-aligned, so `head_w + health_w + tail_w <= bar_w` is exactly "the runs are
/// disjoint".
#[derive(Clone, Debug, PartialEq)]
struct StatusLayout {
    /// Per head cell: painted or dropped. Same length as the head.
    head_keep: Vec<bool>,
    head_w: f32,
    /// The loudness/dropped run paints after the head.
    health: bool,
    /// The network/encoder run paints flush right.
    tail: bool,
}

/// Decides the status bar's collapse from measured widths, with no `Ui`: `widths[i]` is head cell
/// `i`, and `health_w`/`tail_w` are each run's full width including its leading 16 pt separator.
///
/// Whole cells only, in the order the `DROP_*` constants state. Two guarantees, both assertable: a
/// painted head never exceeds the bar (the last resort stops before a cell that would overrun, and
/// a group label is never painted without its value), and the three runs never overlap.
fn status_layout(
    bar_w: f32,
    head: &[StatusCell],
    widths: &[f32],
    health_w: f32,
    tail_w: f32,
) -> StatusLayout {
    debug_assert_eq!(head.len(), widths.len());
    let run_w = |keep: &[bool]| -> f32 {
        let mut w = 0.0;
        let mut n = 0;
        for (i, cell) in head.iter().enumerate() {
            if !keep.get(i).copied().unwrap_or(true) {
                continue;
            }
            w += run_gap(cell, n, false) + widths[i];
            n += 1;
        }
        w
    };
    let mut keep = vec![true; head.len()];
    // An auto-sized row has no width to fit: paint it all and let the panel clip, as before.
    if !bar_w.is_finite() {
        let head_w = run_w(&keep);
        return StatusLayout {
            head_keep: keep,
            head_w,
            health: false,
            tail: false,
        };
    }
    // One pass per unit, in order: a unit only goes once everything before it is already gone, so
    // the collapse is reproducible from the tags alone.
    for level in 1..=DROP_LAST {
        if run_w(&keep) <= bar_w {
            break;
        }
        for (i, cell) in head.iter().enumerate() {
            if cell.drop == level {
                keep[i] = false;
            }
        }
    }
    // Last resort: stop at a whole-cell boundary. A group label is taken out with its value, so a
    // narrow bar cannot end in a dangling "stream" with no figure.
    let mut w = 0.0;
    let mut n = 0;
    let mut cut = None;
    for (i, cell) in head.iter().enumerate() {
        if !keep[i] {
            continue;
        }
        let gap = run_gap(cell, n, false);
        let value = if i + 1 < head.len() && !head[i + 1].group_start && keep[i + 1] {
            theme::SPACE_XS + widths[i + 1]
        } else {
            0.0
        };
        if w + gap + widths[i] + value > bar_w + 0.01 {
            cut = Some(i);
            break;
        }
        w += gap + widths[i];
        n += 1;
    }
    if let Some(i) = cut {
        keep[i..].fill(false);
    }
    let head_w = run_w(&keep);
    // The loudness/dropped run comes first (it did before this split), then the network/encoder
    // tail: the tail is right-aligned, so it is only kept when all three runs are disjoint.
    let health = health_w > 0.0 && head_w + health_w <= bar_w + 0.01;
    let tail =
        tail_w > 0.0 && head_w + (if health { health_w } else { 0.0 }) + tail_w <= bar_w + 0.01;
    StatusLayout {
        head_keep: keep,
        head_w,
        health,
        tail,
    }
}

/// The values the head is built from: the engine snapshot and the profile, flattened so the
/// builder is pure and its drop order can be asserted without an engine.
struct StatusHead<'a> {
    renderer: &'a str,
    fps: f32,
    /// `output_mode_text(...)`, already formatted.
    output: String,
    output_deferred: bool,
    render_ms: f32,
    lagged: u64,
    simple: bool,
    /// The stream and the recording: (name, active, kbit/s, skipped, written, speed).
    outputs: [(&'a str, bool, f32, u64, u64, f32); 2],
}

/// The head's cells, in bar order, each tagged with the unit it belongs to (`DROP_*`).
fn status_head_cells(h: &StatusHead<'_>) -> Vec<StatusCell> {
    let mut head = Vec::with_capacity(16);
    head.push(StatusCell::label("GPU").group().dropping(DROP_ADAPTER));
    // `st.renderer` already reads "GPU: RTX …": the label above is the label.
    head.push(
        StatusCell::value(
            h.renderer
                .strip_prefix("GPU: ")
                .unwrap_or(h.renderer)
                .to_string(),
            theme::text(),
        )
        .dropping(DROP_ADAPTER),
    );
    head.push(StatusCell::label("fps").group());
    head.push(StatusCell::value(format!("{:.1}", h.fps), theme::text()));
    // The mode is the one value that decides what this pipeline is making, so it is answerable here
    // without opening a dock or Settings. Muted when it is what will start; warn while a running
    // output still keeps the canvas it started on.
    head.push(
        StatusCell::label("output")
            .group()
            .dropping(DROP_OUTPUT_MODE),
    );
    head.push(
        StatusCell::value(
            h.output.clone(),
            if h.output_deferred {
                theme::warn()
            } else {
                theme::muted()
            },
        )
        .tip(if h.output_deferred {
            "The running output keeps the canvas it started on; this mode starts on the next start."
        } else {
            "Landscape, Vertical or Both: the same value as the canvas header and Settings → Stream."
        })
        .dropping(DROP_OUTPUT_MODE),
    );
    if !h.simple {
        head.push(StatusCell::label("render").group().dropping(DROP_RENDER));
        head.push(
            StatusCell::value(format!("{:.1} ms", h.render_ms), theme::text())
                .dropping(DROP_RENDER),
        );
        head.push(StatusCell::label("lagged").group().dropping(DROP_LAGGED));
        head.push(
            StatusCell::value(
                h.lagged.to_string(),
                if h.lagged == 0 {
                    theme::muted()
                } else {
                    theme::warn()
                },
            )
            .dropping(DROP_LAGGED),
        );
    } else if h.lagged > 0 {
        head.push(StatusCell::label("lagged").group().dropping(DROP_LAGGED));
        head.push(StatusCell::value(h.lagged.to_string(), theme::warn()).dropping(DROP_LAGGED));
    }
    for (name, active, kbps, skipped, written, speed) in h.outputs {
        if !active {
            continue;
        }
        let total = (written + skipped).max(1);
        let pct = skipped as f32 * 100.0 / total as f32;
        head.push(StatusCell::label(name).group());
        head.push(StatusCell::value(format!("{kbps:.0} kb/s"), theme::text()));
        head.push(
            StatusCell::label(&format!("· skipped {skipped} ({pct:.1}%)")).dropping(DROP_SKIPPED),
        );
        head.push(
            StatusCell::value(
                format!("{speed:.2}x"),
                if speed > 0.0 && speed < 0.97 {
                    theme::warn()
                } else {
                    theme::muted()
                },
            )
            .tip("Encoder speed vs real time. Below 1.0x means the encoder is overloaded.")
            .dropping(DROP_SPEED),
        );
    }
    head
}

/// The status bar's `output` cell. When a live output keeps the canvas it started on, the deferred
/// state is in words as well as in warn ink ("colour is never the only cue"); otherwise the cell is
/// exactly the mode and the session count.
fn output_mode_text(mode: &str, sessions: &str, deferred: bool) -> String {
    if deferred {
        format!("{mode} · {sessions} · next start")
    } else {
        format!("{mode} · {sessions}")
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
    /// The drop unit this cell belongs to (`DROP_*`), or `0` for "never dropped by priority".
    /// Every cell of a unit carries the same number, so the allocation drops them together.
    drop: u8,
}

impl StatusCell {
    /// A group's name, in the muted ink.
    fn label(text: &str) -> Self {
        Self {
            text: text.to_string(),
            ink: theme::muted(),
            group_start: false,
            tip: None,
            drop: 0,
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
            drop: 0,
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

    /// Puts the cell in a drop unit: all cells with the same `level` are given up together, lowest
    /// level first (see the `DROP_*` constants).
    fn dropping(mut self, level: u8) -> Self {
        self.drop = level;
        self
    }
}

/// The gap before one painted cell: nothing before a run's first token (unless the run opens with
/// a separator dot), 4 pt inside a group and 12 pt between groups — the one rhythm the bar has
/// always had, now indexed by the *painted* position so dropping a cell closes its gap too.
fn run_gap(cell: &StatusCell, painted: usize, leading_dot: bool) -> f32 {
    if painted == 0 {
        if leading_dot && cell.group_start {
            theme::SPACE_S + theme::SPACE_XS
        } else {
            0.0
        }
    } else if cell.group_start {
        theme::SPACE_S + theme::SPACE_XS
    } else {
        theme::SPACE_XS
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
    /// Which cells paint. `None` paints every cell (the health and tail runs are all-or-nothing);
    /// the head passes [`StatusLayout::head_keep`], which may drop whole units.
    keep: Option<&'a [bool]>,
    leading_dot: bool,
    /// Distinguishes the tooltip ids of one run from another's.
    run: usize,
}

impl StatusLine<'_> {
    fn painted(&self, i: usize) -> bool {
        self.keep.is_none_or(|k| k.get(i).copied().unwrap_or(true))
    }

    /// How wide the run will be: its painted tokens plus the shared rhythm.
    fn width(&self, ui: &egui::Ui) -> f32 {
        let mut w = 0.0;
        let mut n = 0;
        for (i, c) in self.cells.iter().enumerate() {
            if !self.painted(i) {
                continue;
            }
            w += run_gap(c, n, self.leading_dot);
            w += status_token_width(ui, self.font, c);
            n += 1;
        }
        w
    }

    /// Paints the run from `x` on the one baseline; returns the x after it.
    fn draw(&self, ui: &egui::Ui, mut x: f32) -> f32 {
        let mut n = 0;
        for (i, c) in self.cells.iter().enumerate() {
            if !self.painted(i) {
                continue;
            }
            let gap = run_gap(c, n, self.leading_dot);
            if gap > 0.0 && c.group_start {
                // The dot lives inside the 12 pt gap, so it adds no width.
                status_dot(ui, egui::pos2(x + gap / 2.0, self.mid));
            }
            x += gap;
            let left = x;
            x = status_token(ui, x, self.baseline, &c.text, self.font, c.ink);
            // Every token is one hover node whose accessible name is its own text (the bar is
            // painted, so without this a screen reader would see one opaque row). The tip, when
            // there is one, adds the explanation; the state words are in `c.text`.
            let r = egui::Rect::from_min_max(
                egui::pos2(left, self.mid - theme::SPACE_S),
                egui::pos2(x, self.mid + theme::SPACE_S),
            );
            let resp = ui.interact(
                r,
                egui::Id::new(("status_tip", self.run, i)),
                Sense::hover(),
            );
            let text = c.text.clone();
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, text.clone()));
            if let Some(tip) = &c.tip {
                let _ = resp.on_hover_text(tip);
            }
            n += 1;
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
        // loudness · dropped · network · encoder. The head's cells are built by `status_head_cells`
        // (pure, tagged with their drop units) and the allocation below drops whole units when the
        // bar is too narrow instead of letting the panel cut a word.
        let deferred = self.output_mode_deferred.is_some();
        let head = status_head_cells(&StatusHead {
            renderer: &st.renderer,
            fps: st.fps,
            output: output_mode_text(
                crate::settings_ui::output_mode_name(self.settings.output),
                &crate::settings_ui::output_sessions_text(&self.settings),
                deferred,
            ),
            output_deferred: deferred,
            render_ms: st.render_ms,
            lagged: st.lagged_frames,
            simple: self.settings.ui.simple_mode,
            outputs: [
                (
                    "stream",
                    st.streaming.active,
                    st.streaming.bitrate_kbps,
                    st.streaming.frames_skipped,
                    st.streaming.frames_written,
                    st.streaming.speed,
                ),
                (
                    "rec",
                    st.recording.active,
                    st.recording.bitrate_kbps,
                    st.recording.frames_skipped,
                    st.recording.frames_written,
                    st.recording.speed,
                ),
            ],
        });
        let head_widths: Vec<f32> = head
            .iter()
            .map(|c| status_token_width(ui, &font, c))
            .collect();
        // Session health: the mixer's loudness verdict and the frames the
        // encoders could not take. Both are already polled by this frame (engine
        // status, the mixer's atomic loudness reading), so no new timer. Built
        // unconditionally: its measured width is what decides whether it is shown.
        let mut health: Vec<StatusCell> = Vec::new();
        {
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
                    "Frames an encoder could not take: recording {} · stream {}.",
                    st.recording.frames_skipped, st.streaming.frames_skipped,
                )),
            );
        }
        // The link and the encoder read as one pair, right-aligned to the bar's
        // edge instead of trailing the numbers wherever they happen to end.
        let mut tail: Vec<StatusCell> = Vec::new();
        {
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
        let health_w = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &health,
            keep: None,
            leading_dot: true,
            run: 1,
        }
        .width(ui);
        let tail_w = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &tail,
            keep: None,
            leading_dot: true,
            run: 2,
        }
        .width(ui);
        // The one allocation: whole head cells in priority order, then the two right-hand runs,
        // guaranteed disjoint from the head and from each other.
        let layout = status_layout(bar.width(), &head, &head_widths, health_w, tail_w);
        if !layout.tail {
            // The tail is the only run that can tell the user where network/encoder went; the
            // sentence is the one the bar had before the allocation existed.
            if let Some(tip) = health.last_mut().and_then(|c| c.tip.as_mut()) {
                tip.push_str(" Network and encoder appear when the window is wide enough.");
            }
        }
        let health_line = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &health,
            keep: None,
            leading_dot: true,
            run: 1,
        };
        let tail_line = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &tail,
            keep: None,
            leading_dot: true,
            run: 2,
        };
        let head_line = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &head,
            keep: Some(&layout.head_keep),
            leading_dot: false,
            run: 0,
        };

        // Paint: the head from the left edge, the health run after it, the tail
        // flush right — all on the one baseline, never overlapping.
        head_line.draw(ui, bar.left());
        if layout.health {
            health_line.draw(ui, bar.left() + layout.head_w);
        }
        if layout.tail {
            tail_line.draw(ui, bar.right() - tail_w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status bar's rhythm is one function for measuring and painting: 4 pt
    /// between a label and its value, 12 pt between groups with the 4 pt dot
    /// centred in it (4 pt of air either side), nothing before the first group, and a run's leading
    /// separator only when it opens a group.
    #[test]
    fn status_groups_keep_one_rhythm() {
        let cells = [
            StatusCell::label("fps").group(),
            StatusCell::value("60.0".into(), eframe::egui::Color32::WHITE),
            StatusCell::label("render").group(),
            StatusCell::value("0.2 ms".into(), eframe::egui::Color32::WHITE),
        ];
        assert_eq!(run_gap(&cells[0], 0, false), 0.0);
        assert_eq!(run_gap(&cells[1], 1, false), crate::theme::SPACE_XS);
        assert_eq!(
            run_gap(&cells[2], 2, false),
            crate::theme::SPACE_S + crate::theme::SPACE_XS
        );
        // A run that follows another opens with the separator…
        assert_eq!(
            run_gap(&cells[0], 0, true),
            crate::theme::SPACE_S + crate::theme::SPACE_XS
        );
        // …but only when its first painted cell starts a group; a value never gets a dot.
        assert_eq!(run_gap(&cells[1], 0, true), 0.0);
        // The dot (SPACE_XS wide) sits in the middle, so each side keeps
        // (12 - 4) / 2 = 4 pt of clearance.
        let between = run_gap(&cells[2], 2, false);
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

    /// The `output` cell says the deferred state in words; the healthy cell is unchanged.
    #[test]
    fn the_status_bar_says_when_a_mode_change_is_deferred() {
        assert_eq!(
            output_mode_text("Landscape", "1 session", false),
            "Landscape · 1 session"
        );
        assert_eq!(
            output_mode_text("Landscape", "1 session", true),
            "Landscape · 1 session · next start"
        );
        assert!(output_mode_text("Both", "2 sessions", true).contains("next start"));
    }

    /// The head the bar builds with a live stream and a live recording, through the real builder so
    /// the drop tags are the shipping ones (not a copy in the test).
    fn live_head() -> Vec<StatusCell> {
        status_head_cells(&StatusHead {
            renderer: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)",
            fps: 60.0,
            output: output_mode_text("Landscape", "2 sessions", false),
            output_deferred: false,
            render_ms: 0.2,
            lagged: 0,
            simple: false,
            outputs: [
                ("stream", true, 6000.0, 0, 216_000, 1.0),
                ("rec", true, 12000.0, 0, 216_000, 1.0),
            ],
        })
    }

    /// The real 11 pt widths of these cells, measured in a real `egui::Context` with the app's own
    /// font definitions (the same face the bar paints with). `fonts::install` is once per process, so
    /// a later test's context would otherwise measure egui's bundled face instead — install the
    /// definitions on this context directly. Font advances are the same in points at every ppp, so
    /// one measurement covers 100/125/150 % and the bar width is what changes.
    fn measured_widths(cells: &[StatusCell]) -> Vec<f32> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions());
        let font = crate::theme::font_ui(crate::theme::TYPE_MICRO);
        let mut widths = Vec::new();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            widths = cells
                .iter()
                .map(|c| status_token_width(ui, &font, c))
                .collect();
        });
        out.textures_delta.clear(); // no renderer in a test
        widths
    }

    /// A whole unit is the set of cells sharing one `DROP_*` tag: either every one of them paints
    /// or every one is gone. Also checks that a kept unit is never dropped while a later one stays
    /// (the "prefix-closed by priority" property the order exists for).
    fn assert_whole_units(head: &[StatusCell], layout: &StatusLayout) {
        for (i, a) in head.iter().enumerate() {
            if a.drop == 0 {
                continue;
            }
            for (j, b) in head.iter().enumerate() {
                if b.drop != a.drop {
                    continue;
                }
                assert_eq!(
                    layout.head_keep[i], layout.head_keep[j],
                    "unit {} is half painted",
                    a.drop
                );
            }
        }
        for (i, a) in head.iter().enumerate() {
            for (j, b) in head.iter().enumerate() {
                if a.drop != 0 && b.drop > a.drop && !layout.head_keep[j] {
                    assert!(
                        !layout.head_keep[i],
                        "unit {} stays while the later unit {} is gone",
                        a.drop, b.drop
                    );
                }
            }
        }
    }

    /// At 150 % on a 1280-wide display the bar is 853 pt, and a live stream + recording make the
    /// head wider than that. The whole units go in the stated order — render, lagged, then the GPU
    /// adapter — and the live data (`fps`, the output mode, both bitrates) is never dropped.
    #[test]
    fn the_head_gives_up_whole_units_in_the_stated_order() {
        let head = live_head();
        let widths = measured_widths(&head);

        // 100 %: a 1280-wide bar holds the whole head.
        let wide = status_layout(1280.0, &head, &widths, 0.0, 0.0);
        assert!(wide.head_keep.iter().all(|k| *k), "nothing drops at 100 %");
        for bar in [1280.0, 1024.0, 853.0, 829.0] {
            assert_whole_units(&head, &status_layout(bar, &head, &widths, 0.0, 0.0));
        }
        // 125 %: 1024 pt. Whatever it gives up, it gives up whole units and fits afterwards.
        let medium = status_layout(1024.0, &head, &widths, 0.0, 0.0);
        assert!(medium.head_w <= 1024.0 + 0.01);

        let dropped_in = |layout: &StatusLayout, level: u8| {
            head.iter()
                .enumerate()
                .filter(|(i, c)| c.drop == level && !layout.head_keep[*i])
                .count()
        };

        // 150 %: the bar is 853 pt wide, 829 inside the status bar's 12 pt insets. The diagnostics
        // go first, and every live figure stays.
        let narrow = status_layout(829.0, &head, &widths, 0.0, 0.0);
        assert!(narrow.head_w <= 829.0 + 0.01, "{}", narrow.head_w);
        for (i, c) in head.iter().enumerate() {
            if c.drop == 0 {
                assert!(narrow.head_keep[i], "{} is live data", c.text);
            }
            if (DROP_RENDER..=DROP_LAGGED).contains(&c.drop) {
                assert!(!narrow.head_keep[i], "{} is dropped at 150 %", c.text);
            }
        }
        // Narrower still (a 1024-wide display at 150 % is ~683 pt): the adapter is the next unit,
        // and its label and value still go together.
        let tiny = status_layout(700.0, &head, &widths, 0.0, 0.0);
        assert!(tiny.head_w <= 700.0 + 0.01, "{}", tiny.head_w);
        assert_eq!(
            dropped_in(&tiny, DROP_ADAPTER),
            2,
            "the adapter's label and value go together"
        );
    }

    /// The loudness/dropped run and the right-aligned network/encoder run never paint into each
    /// other (or into the head) at any width, including the 1050-1160 pt band the audit found.
    #[test]
    fn the_detail_and_tail_runs_never_overlap() {
        let head = live_head();
        let widths = measured_widths(&head);
        let (health_w, tail_w) = (240.0, 260.0);
        for bar in [
            400.0, 700.0, 829.0, 853.0, 1024.0, 1050.0, 1093.0, 1160.0, 1280.0, 1600.0,
        ] {
            let l = status_layout(bar, &head, &widths, health_w, tail_w);
            let mut used = l.head_w;
            if l.health {
                assert!(used + health_w <= bar + 0.01, "health overruns at {bar}");
                used += health_w;
            }
            if l.tail {
                assert!(
                    used + tail_w <= bar + 0.01,
                    "tail overlaps the health run at {bar}"
                );
            }
            assert!(l.head_w <= bar + 0.01);
        }
        // Both runs fit in a wide bar.
        let wide = status_layout(1600.0, &head, &widths, health_w, tail_w);
        assert!(wide.health && wide.tail);
    }

    /// The last resort never cuts a word: the painted head stops before the cell that would
    /// overrun, and a group label is not painted without its value. Synthetic widths keep this
    /// about the rule, not about a font.
    #[test]
    fn a_painted_head_never_ends_mid_word_or_without_a_value() {
        let cells = vec![
            StatusCell::label("GPU").group(),
            StatusCell::value("a rather long adapter name".into(), Color32::WHITE),
            StatusCell::label("fps").group(),
            StatusCell::value("60.0".into(), Color32::WHITE),
        ];
        let widths = vec![30.0, 150.0, 25.0, 22.0];
        for bar in [0.0f32, 40.0, 100.0, 184.0, 200.0, 400.0, 900.0] {
            let l = status_layout(bar, &cells, &widths, 0.0, 0.0);
            let mut painted = 0.0;
            let mut n = 0;
            for (i, c) in cells.iter().enumerate() {
                if !l.head_keep[i] {
                    continue;
                }
                painted += run_gap(c, n, false) + widths[i];
                n += 1;
            }
            assert!(painted <= bar + 0.01, "bar {bar}: painted {painted} pt");
            for (i, c) in cells.iter().enumerate() {
                if c.group_start && l.head_keep[i] {
                    assert!(
                        l.head_keep.get(i + 1).copied().unwrap_or(false),
                        "bar {bar}: a label is painted without its value"
                    );
                }
            }
        }
        // Everything fits at 900: nothing was dropped just because the rule exists.
        let all = status_layout(900.0, &cells, &widths, 0.0, 0.0);
        assert!(all.head_keep.iter().all(|k| *k));
        // An auto-sized row has no width to fit: everything paints and the extra runs stay off.
        let auto = status_layout(f32::INFINITY, &cells, &widths, 240.0, 260.0);
        assert!(auto.head_keep.iter().all(|k| *k));
        assert!(!auto.health && !auto.tail);
    }
}
