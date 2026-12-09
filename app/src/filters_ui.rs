//! Editors for video and audio filter chains.
//!
//! # FILTERS-AB: comparing the original and the filtered picture
//!
//! The video chain has one extra control above its cards: a single comparison toggle
//! ("Compare the original and the filtered picture"), as `docs/wip/ui-parity/FILTERS-AB.md` §4.1
//! specifies. Click or Space/Enter turns the comparison on and off; a secondary click flips the
//! picture between **A** (the original) and **B** (the filtered result), which is the default on
//! every open.
//!
//! The engine draws the picture: `Engine::set_filter_preview` with the *staged* chain and an edit
//! serial, into the existing `preview` shared ring, and `Engine::filter_preview_status` says what it
//! composed. The app's one-line hook into that is [`preview_frame`], called once per frame from
//! `FerrousApp::update` (see its docs). **Without that call the toggle still works as a control but
//! there is no request and no picture**: the pane says so. The docks themselves never touch the
//! engine; they write the intent into [`COMPARE`] and read back what the engine last reported.
//! **A ring request is engine demand, not a hint** (`any_shared_wanted` -> `force_base` in
//! `crates/ferrous-engine/src/lib.rs`), so a shell requests one only while it can draw it:
//! [`SHELL_DRAWS_THE_PREVIEW_RING`] is this shell's answer, and it is `false` (see below).
//!
//! The serial rule (§4.3) lives in [`commit_chain`]: it advances only when the staged chain really
//! changed, so an edit that was not committed (the list is unchanged) can never make an older
//! picture look like the newest edit's result.
//!
//! The ring's picture cannot be sampled by egui (it is a shared D3D12 texture opened by a consumer
//! lease), so this shell is **not** a consumer of the `preview` ring and does not request it. The
//! pane draws the frame the window already uploads — the program preview — labelled as **not** the
//! comparison, and says the ring is unavailable; a shell that can sample the ring flips
//! [`SHELL_DRAWS_THE_PREVIEW_RING`]. Asking for a ring this window never reads would pin the
//! program compose at the full canvas (P0-6's `force_base`) and hold a 3-slot ring for a picture
//! nobody can see. The Qt shell is unaffected: its own bridge requests the ring through the FFI.

use std::time::{Duration, Instant};

use eframe::egui::{self, DragValue, RichText, Slider};
use ferrous_core::filters::{AudioFilter, AudioFilters, Filter, VideoFilter, VideoFilters};
use ferrous_engine::{
    CanvasTarget, Engine, FilterPreview, FilterPreviewSide, FilterPreviewStatus, SharedPreview,
    SharedPreviewConfig, SharedPreviewFormat,
};

use crate::theme;

/// Shared list UI: enable toggle, reorder, remove, and a body per filter.
fn chain_ui<T: Clone>(
    ui: &mut egui::Ui,
    id: &str,
    list: &mut Vec<Filter<T>>,
    label: impl Fn(&T) -> String,
    defaults: Vec<T>,
    mut body: impl FnMut(&mut egui::Ui, usize, &mut T),
    extra_add: impl FnOnce(&mut egui::Ui) -> Option<T>,
) {
    let mut remove = None;
    let mut swap = None;
    let n = list.len();
    for (i, f) in list.iter_mut().enumerate() {
        ui.push_id((id, i), |ui| {
            egui::Frame::new()
                .fill(theme::bg())
                .corner_radius(6)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut f.enabled, RichText::new(label(&f.filter)).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✖").clicked() {
                                remove = Some(i);
                            }
                            if i + 1 < n && ui.small_button("⬇").clicked() {
                                swap = Some((i, i + 1));
                            }
                            if i > 0 && ui.small_button("⬆").clicked() {
                                swap = Some((i, i - 1));
                            }
                        });
                    });
                    if f.enabled {
                        body(ui, i, &mut f.filter);
                    }
                });
        });
        ui.add_space(4.0);
    }
    if let Some(i) = remove {
        list.remove(i);
    }
    if let Some((a, b)) = swap {
        list.swap(a, b);
    }
    ui.horizontal(|ui| {
        ui.menu_button("+ Add filter", |ui| {
            for d in defaults {
                if ui.button(label(&d)).clicked() {
                    list.push(Filter::new(d));
                    ui.close();
                }
            }
        });
        if let Some(f) = extra_add(ui) {
            list.push(Filter::new(f));
        }
    });
}

fn plugin_settings(ui: &mut egui::Ui, plugin: &str, settings: &mut String) {
    ui.label(RichText::new(plugin).small().color(theme::muted()));
    ui.add(
        egui::TextEdit::multiline(settings)
            .desired_rows(2)
            .desired_width(f32::INFINITY)
            .hint_text("{ } settings JSON"),
    );
    if !settings.trim().is_empty() && serde_json::from_str::<serde_json::Value>(settings).is_err() {
        ui.colored_label(theme::warn(), "Settings aren't valid JSON");
    }
}

fn with_plugins<T>(
    mut defaults: Vec<T>,
    kind: ferrous_plugins::Kind,
    make: impl Fn(String) -> T,
) -> Vec<T> {
    for (id, _, k) in ferrous_plugins::list() {
        if k == kind {
            defaults.push(make(id));
        }
    }
    defaults
}

pub fn video_filters(ui: &mut egui::Ui, id: &str, list: &mut VideoFilters) {
    let defaults = with_plugins(
        VideoFilter::defaults(),
        ferrous_plugins::Kind::VideoFilter,
        |plugin| VideoFilter::Plugin {
            plugin,
            settings: String::new(),
        },
    );
    // The comparison control sits above the cards, in the section's header (FILTERS-AB §4.1).
    compare_block(ui);
    chain_ui(
        ui,
        id,
        list,
        |f| f.label().to_string(),
        defaults,
        |ui, _, f| match f {
            VideoFilter::Plugin { plugin, settings } => plugin_settings(ui, plugin, settings),
            VideoFilter::ChromaKey {
                key_rgb,
                similarity,
                smoothness,
                spill,
            } => {
                ui.horizontal(|ui| {
                    crate::widgets::row_label(ui, "Key color");
                    ui.color_edit_button_srgb(key_rgb);
                    if ui.small_button("Green").clicked() {
                        *key_rgb = [0, 255, 0];
                    }
                    if ui.small_button("Blue").clicked() {
                        *key_rgb = [0, 0, 255];
                    }
                });
                ui.add(Slider::new(similarity, 1..=1000).text("Similarity"));
                ui.add(Slider::new(smoothness, 1..=1000).text("Smoothness"));
                ui.add(Slider::new(spill, 1..=1000).text("Spill reduction"));
            }
            VideoFilter::ColorCorrection {
                gamma,
                contrast,
                brightness,
                saturation,
                hue_shift,
                opacity,
            } => {
                ui.add(Slider::new(gamma, -3.0..=3.0).text("Gamma"));
                ui.add(Slider::new(contrast, -4.0..=4.0).text("Contrast"));
                ui.add(Slider::new(brightness, -1.0..=1.0).text("Brightness"));
                ui.add(Slider::new(saturation, -1.0..=5.0).text("Saturation"));
                ui.add(Slider::new(hue_shift, -180.0..=180.0).text("Hue shift"));
                ui.add(Slider::new(opacity, 0.0..=1.0).text("Opacity"));
            }
            VideoFilter::Scroll { speed_x, speed_y } => {
                ui.add(Slider::new(speed_x, -500.0..=500.0).text("Horizontal px/s"));
                ui.add(Slider::new(speed_y, -500.0..=500.0).text("Vertical px/s"));
            }
            VideoFilter::BackgroundRemoval {
                threshold,
                softness,
                smoothing,
                max_fps,
            } => {
                ui.label(RichText::new("Keeps the person and removes what's behind them, with no green screen. Runs a small model on a background thread, so it costs very little; lower \"Model rate\" if your CPU is busy.").small().color(crate::theme::muted()));
                ui.add(Slider::new(threshold, 0.1..=0.9).text("Threshold")).on_hover_text("How sure the model must be that a pixel is you. Raise it to cut more of the background, lower it if parts of you disappear.");
                ui.add(Slider::new(softness, 0.0..=0.4).text("Edge softness"))
                    .on_hover_text("Feathers the cut-out edge.");
                ui.add(Slider::new(smoothing, 0.0..=0.9).text("Smoothing"))
                    .on_hover_text(
                        "Steadies the edge over time. Higher is calmer but lags fast movement.",
                    );
                ui.add(Slider::new(max_fps, 5..=60).text("Model rate (per second)")).on_hover_text("How often the model runs. The mask follows between runs, so 15 to 20 looks smooth and keeps CPU use low.");
            }
            VideoFilter::Lut { path, amount } => {
                ui.horizontal(|ui| {
                    let shown = if path.as_os_str().is_empty() {
                        "No LUT".to_string()
                    } else {
                        path.display().to_string()
                    };
                    ui.label(RichText::new(shown).small());
                    if ui.small_button("Browse…").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Cube LUT", &["cube"])
                            .pick_file()
                        {
                            *path = p;
                        }
                    }
                });
                ui.add(Slider::new(amount, 0.0..=1.0).text("Amount"));
            }
        },
        |_| None,
    );
    // The edit serial: only a chain that really changed since the last pass advanced it.
    note_chain(list);
}

// ------------------------------------------------------------- FILTERS-AB pane

/// Which of the two pictures the comparison shows.
///
/// The toggle is the comparison itself; the side is flipped by a secondary click, exactly like the
/// Qt pane's compare pill (`FILTERS-AB.md` §10.6). Checked/on does not mean "original": the toggle
/// is "compare", and the default side is the filtered result, because the pane's job is to show the
/// effect being edited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompareSide {
    /// The item with no chain: the "before" picture.
    Original,
    /// The item through the staged chain: the "after" picture.
    #[default]
    Filtered,
}

impl CompareSide {
    fn flipped(self) -> Self {
        match self {
            Self::Original => Self::Filtered,
            Self::Filtered => Self::Original,
        }
    }

    /// One caption, naming the picture on screen — never both (§4.1).
    fn caption(self) -> &'static str {
        match self {
            Self::Original => "A · original",
            Self::Filtered => "B · filtered",
        }
    }
}

impl From<CompareSide> for FilterPreviewSide {
    fn from(side: CompareSide) -> Self {
        match side {
            CompareSide::Original => Self::Original,
            CompareSide::Filtered => Self::Filtered,
        }
    }
}

impl From<FilterPreviewSide> for CompareSide {
    fn from(side: FilterPreviewSide) -> Self {
        match side {
            FilterPreviewSide::Original => Self::Original,
            FilterPreviewSide::Filtered => Self::Filtered,
        }
    }
}

/// One interaction with the single control, in one place so the state machine is testable without
/// a UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToggleInput {
    /// The control is now on/off (a click, or Space/Enter while it has focus).
    Set(bool),
    /// A secondary click: flip A ⇄ B without changing whether the comparison is on.
    Flip,
    None,
}

/// The comparison's state. One comparison at a time for the whole shell, like the Qt pane: the
/// filter list that drew last is the compared chain, and the app's selected item is the compared
/// item (the Properties dock and both source windows select the item they edit).
#[derive(Debug, Default)]
struct Compare {
    /// The control is on: the engine is asked for the A/B picture.
    on: bool,
    side: CompareSide,
    /// THE edit serial (FILTERS-AB §4.3): bumped only when the staged chain really changed.
    serial: u64,
    /// The staged chain the next request carries.
    chain: VideoFilters,
    /// When the control was last drawn: a closed dock, a collapsed section or an item switch must
    /// withdraw the request and let the engine disable the ring (§4.5).
    drawn: Option<Instant>,
    /// The item the app's hook offered last frame.
    item: Option<u64>,
    /// The app's hook has run at least once.
    hosted: bool,
    /// What the engine last composed, and the ring it published.
    status: FilterPreviewStatus,
    ring: Option<SharedPreview>,
    /// The window's program-preview texture (the frame the app already uploads) and its size.
    program: Option<(egui::TextureId, Option<(u32, u32)>)>,
    /// We enabled the preview ring, so the comparison (and only it) may disable it again.
    ring_owned: bool,
    /// The last request sent, so an unchanged one does not touch the engine every frame.
    sent: Option<FilterPreview>,
}

static COMPARE: parking_lot::Mutex<Option<Compare>> = parking_lot::Mutex::new(None);

/// Runs `f` on the one comparison, creating it on first use. The UI thread is the only caller, and
/// nothing here re-enters it, so this cannot deadlock.
fn compare<R>(f: impl FnOnce(&mut Compare) -> R) -> R {
    let mut slot = COMPARE.lock();
    f(slot.get_or_insert_with(Compare::default))
}

/// How long after its last draw the control still counts as on screen. One slow frame must not
/// read as a closed dock; a few published frames of grace keep the ring from thrashing.
const DOCK_STALE: Duration = Duration::from_millis(400);

/// The `preview` ring the comparison uses: one consumer, the pane's 30 fps (FILTERS-AB §10.3).
/// The size is the composing renderer's canvas, as for every shared target.
const AB_RING: SharedPreviewConfig = SharedPreviewConfig {
    width: 0,
    height: 0,
    format: SharedPreviewFormat::Bgra8,
    max_fps: 30,
    consumers: 1,
};

const NO_HOST_REASON: &str = "this window has not connected the engine preview";

/// Whether **this** shell can draw a `preview` ring's picture, i.e. whether it is a consumer.
///
/// The egui window cannot: the pane would have to sample a lease's shared D3D12 texture and egui
/// has no path to one. So the shell must not request the ring either — the request is the engine's
/// demand signal (`Engine::set_shared_target` puts the target into `compose_size`'s `force_base`
/// list, `any_shared_wanted`), so it keeps the program composing at the full canvas and allocates a
/// 3-slot ring (23.7 MB at 1080p) for a picture this window never reads. That silently defeats
/// P0-6's "compose at the consumer's size" for the one pane that asks for it.
///
/// Flip this to `true` when the pane can sample the ring: the request, the staged-chain send and
/// the `Live` pane state are all still here behind it. The Qt shell has its own bridge and is not
/// affected by this flag.
const SHELL_DRAWS_THE_PREVIEW_RING: bool = false;

/// FILTERS-AB: the app's one-line hook into the comparison.
///
/// `FerrousApp::update` calls this once per frame, before the docks draw (right after
/// `self.engine.set_scenes(&self.scenes)`):
///
/// ```ignore
/// crate::filters_ui::preview_frame(&self.engine, self.selected, self.settings.ui.preview_enabled, self.program_texture());
/// ```
///
/// `program_texture()` is the app's existing preview texture path (the compositor's own texture when
/// it shares the window's device, else the uploaded copy), so nothing here duplicates it.
///
/// It is the only place that talks to the engine. The docks write the intent (toggle, side, staged
/// chain, serial) and read back what the engine last composed, so a closed dock costs one stale
/// timestamp and the engine clears the request and frees the ring.
///
/// `preview_enabled` is the app's live-preview switch. With it off there is no programme picture to
/// compare against (and the pane already says the ring is not shown), so the request is withdrawn:
/// the ring was composing and reading back the selected item at 30 fps behind a preview that was
/// deliberately switched off.
///
/// Without this call the toggle still appears (it is a real control) but there is no request and no
/// picture, and the pane says exactly that. Nothing else in the egui shell can reach the engine from
/// a filter editor: `Engine` lives in `FerrousApp` and is not a global.
#[allow(dead_code)] // the app.rs hook above; the dock and its tests compile without it.
pub fn preview_frame(
    engine: &Engine,
    selected: Option<u64>,
    preview_enabled: bool,
    program_preview: Option<egui::TextureId>,
) {
    compare(|c| {
        c.hosted = true;
        // The picture the window already uploads. It is the *program* frame, not the A/B picture;
        // the pane labels it, and only draws it so a dead ring is not a blank rectangle.
        c.program = program_preview.map(|tex| (tex, engine.preview().map(|p| (p.width, p.height))));

        note_item(c, selected);
        // A ring this window cannot sample is not demand: see `SHELL_DRAWS_THE_PREVIEW_RING`.
        // With the flag false, `live` is false, so neither the shared target nor a staged-chain
        // request is sent and the pane reports the ring as unavailable (the program picture is
        // still drawn as context).
        let live = SHELL_DRAWS_THE_PREVIEW_RING
            && c.on
            && preview_enabled
            && selected.is_some()
            && c.drawn.is_some_and(|at| at.elapsed() < DOCK_STALE);
        let request = request_for(c, live);

        // Ring first: a request the target cannot serve yet would wait one more frame.
        let already = engine.shared_preview_config_for(CanvasTarget::Preview);
        if live {
            if already.is_none() && !c.ring_owned {
                engine.set_shared_target(CanvasTarget::Preview, Some(AB_RING));
                c.ring_owned = true;
            }
        } else if c.ring_owned {
            // Withdraw the request first, then the ring (the engine drops the publication).
            engine.set_filter_preview(None);
            c.sent = None;
            engine.set_shared_target(CanvasTarget::Preview, None);
            c.ring_owned = false;
        }
        if c.sent != request {
            engine.set_filter_preview(request.clone());
            c.sent = request;
        }
        c.status = engine.filter_preview_status();
        c.ring = engine.shared_target(CanvasTarget::Preview);
    });
}

/// A new item is a new comparison: default side, and the previous item's request is replaced on
/// the next pump (a cleared picture, never the old item's under the new one's name).
fn note_item(c: &mut Compare, selected: Option<u64>) {
    if c.item != selected {
        c.item = selected;
        c.side = CompareSide::Filtered;
    }
}

/// The request the pump sends this frame: `None` unless the control is on, the dock drew this pass
/// and an item is selected. The serial is the last committed edit's, never a newer one.
fn request_for(c: &Compare, live: bool) -> Option<FilterPreview> {
    if !c.on || !live {
        return None;
    }
    Some(FilterPreview {
        item_id: c.item?,
        chain: c.chain.clone(),
        side: c.side.into(),
        serial: c.serial,
    })
}

/// The edit serial's one rule (FILTERS-AB §4.3): the counter advances **only** when the staged chain
/// really changed. The docks commit an edit by writing the list; an edit that was refused (or that
/// changed nothing) leaves the list equal and must not advance the serial, or an older picture would
/// be presented as the newest edit's result.
fn commit_chain(c: &mut Compare, list: &VideoFilters, at: Instant) {
    if c.chain != *list {
        c.serial = c.serial.wrapping_add(1);
        c.chain = list.clone();
    }
    c.drawn = Some(at);
}

/// Called by the video section after its cards have written the list (the commit point).
fn note_chain(list: &VideoFilters) {
    compare(|c| commit_chain(c, list, Instant::now()));
}

/// What the single control does with one interaction. Turned on, the comparison starts on the
/// filtered picture; flipped, only the side changes and the toggle keeps its state.
fn apply_toggle(c: &mut Compare, input: ToggleInput) {
    match input {
        ToggleInput::Set(on) => {
            c.on = on;
            if on {
                c.side = CompareSide::Filtered;
            }
        }
        ToggleInput::Flip => c.side = c.side.flipped(),
        ToggleInput::None => {}
    }
}

/// What the pane can say about the request right now.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PaneState {
    /// The comparison is off.
    Off,
    /// The app never called [`preview_frame`]: no request, no picture.
    NoHost,
    /// This shell cannot draw a `preview` ring, so there is no request and nothing to wait for.
    CannotDraw,
    /// The engine has not composed this request yet.
    NotComposed,
    /// The engine holds the request but cannot show this chain's result, and says why.
    Unavailable(String),
    /// The ring holds the requested picture (this shell can draw it:
    /// [`SHELL_DRAWS_THE_PREVIEW_RING`]).
    Live { side: CompareSide, serial: u64 },
}

/// [`pane_state`] with the shell's one extra fact: whether it can draw the ring at all. With
/// [`SHELL_DRAWS_THE_PREVIEW_RING`] false no request is sent, so the pane must say that rather than
/// "Not composed yet" (which would promise a picture that is never coming).
fn pane_state_for(
    drawable: bool,
    on: bool,
    hosted: bool,
    item: Option<u64>,
    serial: u64,
    status: &FilterPreviewStatus,
) -> PaneState {
    if on && !drawable {
        return PaneState::CannotDraw;
    }
    pane_state(on, hosted, item, serial, status)
}

/// The states FILTERS-AB §4.4/§10.3 define, in one place: never a picture older than the request,
/// never a stale one presented as current.
fn pane_state(
    on: bool,
    hosted: bool,
    item: Option<u64>,
    serial: u64,
    status: &FilterPreviewStatus,
) -> PaneState {
    if !on {
        return PaneState::Off;
    }
    if !hosted {
        return PaneState::NoHost;
    }
    let Some(item) = item else {
        return PaneState::NotComposed;
    };
    // `item_id == 0` is "nothing composed" (a withdrawn request resets the status), and any other
    // id is another item's picture: neither may be shown under this chain.
    if status.item_id == 0 || status.item_id != item {
        return PaneState::NotComposed;
    }
    if status.stale {
        return PaneState::Unavailable(
            status
                .reason
                .clone()
                .unwrap_or_else(|| "the engine did not say why the picture is stale".to_string()),
        );
    }
    if !status.active {
        return PaneState::Unavailable(
            status.reason.clone().unwrap_or_else(|| {
                "the preview target is not composing the comparison".to_string()
            }),
        );
    }
    if status.serial < serial {
        // The ring holds an older edit's picture: say so instead of showing it as this one's.
        return PaneState::NotComposed;
    }
    PaneState::Live {
        side: status.side.into(),
        serial: status.serial,
    }
}

/// The status line under the control: the side the engine actually composed, the engine's reason,
/// or "Not composed yet" (FILTERS-AB §10.3).
fn status_line(state: &PaneState) -> String {
    match state {
        PaneState::Off => "Comparison off".to_string(),
        PaneState::NoHost => format!("live comparison unavailable: {NO_HOST_REASON}"),
        PaneState::CannotDraw => {
            "live comparison unavailable: this window cannot draw the shared preview ring"
                .to_string()
        }
        PaneState::NotComposed => "Not composed yet".to_string(),
        PaneState::Unavailable(reason) => format!("live comparison unavailable: {reason}"),
        PaneState::Live { side, serial } => format!("{} · edit {serial}", side.caption()),
    }
}

/// The comparison control and its pane: one toggle, one caption, one status line (§4.1, §4.2).
fn compare_block(ui: &mut egui::Ui) {
    let mut checked = compare(|c| c.on);
    let mut input = ToggleInput::None;
    ui.horizontal(|ui| {
        let resp = ui.checkbox(&mut checked, "Compare the original and the filtered picture");
        let resp = resp.on_hover_text("Click or press Space/Enter to turn the comparison on and off. Right-click flips between A (the original) and B (the filtered picture).");
        let keys = ui.input(|i| i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter));
        input = if resp.clicked() {
            // The checkbox already flipped `checked`.
            ToggleInput::Set(checked)
        } else if resp.has_focus() && keys {
            ToggleInput::Set(!checked)
        } else if resp.secondary_clicked() {
            ToggleInput::Flip
        } else {
            ToggleInput::None
        };
        if resp.has_focus() {
            ui.painter().rect_stroke(
                resp.rect.expand(2.0),
                4.0,
                egui::Stroke::new(1.0, theme::accent()),
                egui::StrokeKind::Outside,
            );
        }
        let (side, on) = compare(|c| (c.side, c.on));
        ui.label(
            RichText::new(side.caption())
                .small()
                .color(if on { theme::accent() } else { theme::muted() }),
        )
        .on_hover_text("The picture the engine composed. A is the original, B the filtered result. Right-click the toggle to flip.");
    });
    compare(|c| apply_toggle(c, input));

    let (on, hosted, item, serial, status, ring, program) = compare(|c| {
        (
            c.on,
            c.hosted,
            c.item,
            c.serial,
            c.status.clone(),
            c.ring.clone(),
            c.program,
        )
    });
    let state = pane_state_for(
        SHELL_DRAWS_THE_PREVIEW_RING,
        on,
        hosted,
        item,
        serial,
        &status,
    );
    if on {
        // The frame the window already uploads. It is the program's picture, not the comparison's,
        // and the caption below says so: the ring's texture needs app.rs (see `preview_frame`).
        picture(ui, program);
        ui.label(
            RichText::new("Program preview · not the comparison")
                .small()
                .color(theme::muted()),
        );
    }
    let tone = match &state {
        PaneState::Off | PaneState::NotComposed | PaneState::CannotDraw => theme::muted(),
        PaneState::NoHost | PaneState::Unavailable(_) => theme::warn(),
        PaneState::Live { .. } => theme::ok(),
    };
    ui.label(RichText::new(status_line(&state)).small().color(tone));
    if let PaneState::Live { .. } = state {
        let facts = ring.map_or_else(
            || "no ring facts".to_string(),
            |r| format!("{}×{}, generation {}", r.width, r.height, r.generation),
        );
        ui.label(
            RichText::new(format!(
                "The comparison is live in the preview ring ({facts})."
            ))
            .small()
            .color(theme::muted()),
        );
    }
    ui.add_space(4.0);
}

/// Draws a frame of the window's program preview, letterboxed into a 16:9 pane.
fn picture(ui: &mut egui::Ui, frame: Option<(egui::TextureId, Option<(u32, u32)>)>) {
    let width = ui.available_width().max(120.0);
    let height = (width * 9.0 / 16.0).clamp(64.0, 260.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, egui::Color32::from_rgb(8, 12, 18));
    let Some((tex, size)) = frame else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "no preview frame yet",
            theme::font_ui(10.0),
            theme::muted(),
        );
        return;
    };
    let aspect = size.map_or(16.0 / 9.0, |(w, h)| {
        if h == 0 {
            16.0 / 9.0
        } else {
            w as f32 / h as f32
        }
    });
    painter.image(
        tex,
        fit(rect, aspect),
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        // Dimmed: it is context, not the picture the control promises.
        egui::Color32::from_white_alpha(190),
    );
}

/// The largest rect of `aspect` centred in `rect` (letterbox/pillarbox).
fn fit(rect: egui::Rect, aspect: f32) -> egui::Rect {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        16.0 / 9.0
    };
    let (mut w, mut h) = (rect.width(), rect.height());
    if w / h > aspect {
        w = h * aspect;
    } else {
        h = w / aspect;
    }
    egui::Rect::from_center_size(rect.center(), egui::vec2(w, h))
}

/// `live`: the channel's running filter chain, for VST3 parameters and editors.
pub fn audio_filters(
    ui: &mut egui::Ui,
    id: &str,
    list: &mut AudioFilters,
    live: Option<&parking_lot::Mutex<ferrous_audio::filters::FilterChain>>,
) {
    let defaults = with_plugins(
        AudioFilter::defaults(),
        ferrous_plugins::Kind::AudioFilter,
        |plugin| AudioFilter::Plugin {
            plugin,
            settings: String::new(),
        },
    );
    let label = |f: &AudioFilter| match f {
        AudioFilter::Vst3 { name, .. } => format!("VST3 · {name}"),
        other => other.label().to_string(),
    };
    chain_ui(
        ui,
        id,
        list,
        label,
        defaults,
        |ui, i, f| match f {
            AudioFilter::Plugin { plugin, settings } => plugin_settings(ui, plugin, settings),
            AudioFilter::Vst3 { .. } => crate::vst3_ui::filter_body(ui, (id, i), i, f, live),
            AudioFilter::Gain { db } => {
                ui.add(Slider::new(db, -30.0..=30.0).text("dB"));
            }
            AudioFilter::NoiseSuppression => {
                ui.label(
                    RichText::new("RNNoise: removes fans, hum and keyboard noise.")
                        .small()
                        .color(theme::muted()),
                );
            }
            AudioFilter::NoiseGate {
                open_db,
                close_db,
                attack_ms,
                hold_ms,
                release_ms,
            } => {
                ui.add(Slider::new(close_db, -96.0..=0.0).text("Close threshold dB"));
                ui.add(Slider::new(open_db, -96.0..=0.0).text("Open threshold dB"));
                ui.horizontal(|ui| {
                    ui.add(
                        DragValue::new(attack_ms)
                            .range(0.0..=1000.0)
                            .suffix(" ms attack"),
                    );
                    ui.add(
                        DragValue::new(hold_ms)
                            .range(0.0..=5000.0)
                            .suffix(" ms hold"),
                    );
                    ui.add(
                        DragValue::new(release_ms)
                            .range(0.0..=5000.0)
                            .suffix(" ms release"),
                    );
                });
            }
            AudioFilter::Compressor {
                ratio,
                threshold_db,
                attack_ms,
                release_ms,
                makeup_db,
            } => {
                ui.add(Slider::new(ratio, 1.0..=32.0).text("Ratio"));
                ui.add(Slider::new(threshold_db, -60.0..=0.0).text("Threshold dB"));
                ui.horizontal(|ui| {
                    ui.add(
                        DragValue::new(attack_ms)
                            .range(1.0..=500.0)
                            .suffix(" ms attack"),
                    );
                    ui.add(
                        DragValue::new(release_ms)
                            .range(1.0..=1000.0)
                            .suffix(" ms release"),
                    );
                });
                ui.add(Slider::new(makeup_db, 0.0..=32.0).text("Output gain dB"));
            }
            AudioFilter::Limiter {
                threshold_db,
                release_ms,
            } => {
                ui.add(Slider::new(threshold_db, -60.0..=0.0).text("Threshold dB"));
                ui.add(
                    DragValue::new(release_ms)
                        .range(1.0..=1000.0)
                        .suffix(" ms release"),
                );
            }
        },
        crate::vst3_ui::add_menu,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(gamma: f32) -> VideoFilters {
        vec![Filter::new(VideoFilter::ColorCorrection {
            gamma,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        })]
    }

    fn status(item: u64, side: FilterPreviewSide, serial: u64) -> FilterPreviewStatus {
        FilterPreviewStatus {
            item_id: item,
            side,
            serial,
            active: true,
            stale: false,
            reason: None,
        }
    }

    fn comparing(at: Instant) -> Compare {
        Compare {
            on: true,
            item: Some(7),
            drawn: Some(at),
            ..Compare::default()
        }
    }

    // ------------------------------------------------------------ the serial rule

    #[test]
    fn an_accepted_edit_advances_the_serial_once() {
        let at = Instant::now();
        let mut c = Compare::default();
        commit_chain(&mut c, &chain(0.1), at);
        assert_eq!(c.serial, 1);
        commit_chain(&mut c, &chain(0.2), at);
        assert_eq!(c.serial, 2);
    }

    #[test]
    fn a_refused_edit_does_not_advance_the_serial() {
        let at = Instant::now();
        let mut c = Compare::default();
        commit_chain(&mut c, &chain(0.1), at);
        let committed = c.chain.clone();
        // The crate refused the edit: the list is exactly what was last committed.
        commit_chain(&mut c, &committed, at);
        commit_chain(&mut c, &committed, at);
        assert_eq!(c.serial, 1);
        assert_eq!(c.chain, committed);
    }

    #[test]
    fn drawing_the_chain_without_editing_it_still_marks_the_dock_on_screen() {
        let at = Instant::now();
        let mut later = at;
        let mut c = Compare::default();
        commit_chain(&mut c, &chain(0.0), at);
        later += Duration::from_millis(100);
        let unchanged = c.chain.clone();
        commit_chain(&mut c, &unchanged, later);
        assert_eq!(c.serial, 1, "no edit, no new serial");
        assert_eq!(c.drawn, Some(later), "but the dock did draw");
    }

    // ------------------------------------------------------------ the state machine

    #[test]
    fn the_control_opens_on_the_filtered_picture_and_closes_cleanly() {
        let mut c = Compare::default();
        assert!(!c.on);

        apply_toggle(&mut c, ToggleInput::Set(true));
        assert!(c.on);
        assert_eq!(c.side, CompareSide::Filtered);

        apply_toggle(&mut c, ToggleInput::Set(false));
        assert!(!c.on, "the same stop turns it off");
    }

    #[test]
    fn the_side_flips_on_a_secondary_click_without_changing_the_toggle() {
        let mut c = comparing(Instant::now());
        assert!(c.on);
        apply_toggle(&mut c, ToggleInput::Flip);
        assert!(c.on);
        assert_eq!(c.side, CompareSide::Original);
        apply_toggle(&mut c, ToggleInput::Flip);
        assert!(c.on);
        assert_eq!(c.side, CompareSide::Filtered);
    }

    #[test]
    fn reopening_the_comparison_starts_on_b() {
        let mut c = comparing(Instant::now());
        apply_toggle(&mut c, ToggleInput::Flip);
        assert_eq!(c.side, CompareSide::Original);
        apply_toggle(&mut c, ToggleInput::Set(false));
        apply_toggle(&mut c, ToggleInput::Set(true));
        assert_eq!(c.side, CompareSide::Filtered);
    }

    #[test]
    fn a_new_item_starts_the_comparison_on_b() {
        let mut c = comparing(Instant::now());
        apply_toggle(&mut c, ToggleInput::Flip);
        assert_eq!(c.side, CompareSide::Original);
        note_item(&mut c, Some(8));
        assert_eq!(c.item, Some(8));
        assert_eq!(c.side, CompareSide::Filtered);
        assert!(c.on, "the toggle is not flipped by an item change");
    }

    // ------------------------------------------------------------ the request

    #[test]
    fn the_request_carries_the_staged_chain_side_and_serial() {
        let at = Instant::now();
        let mut c = comparing(at);
        commit_chain(&mut c, &chain(0.4), at);
        let request = request_for(&c, true).expect("on, drawn and selected");
        assert_eq!(request.item_id, 7);
        assert_eq!(request.chain, chain(0.4));
        assert_eq!(request.side, FilterPreviewSide::Filtered);
        assert_eq!(request.serial, c.serial);

        apply_toggle(&mut c, ToggleInput::Flip);
        assert_eq!(
            request_for(&c, true).unwrap().side,
            FilterPreviewSide::Original
        );
    }

    #[test]
    fn no_request_while_off_or_when_the_dock_is_not_drawn() {
        let mut c = comparing(Instant::now());
        assert!(request_for(&c, true).is_some());
        assert!(request_for(&c, false).is_none(), "a closed dock withdraws");

        c.on = false;
        assert!(request_for(&c, true).is_none(), "the toggle off clears it");

        c.on = true;
        c.item = None;
        assert!(
            request_for(&c, true).is_none(),
            "nothing selected, no request"
        );
    }

    #[test]
    fn the_side_mapping_round_trips() {
        for side in [CompareSide::Original, CompareSide::Filtered] {
            let abi: FilterPreviewSide = side.into();
            assert_eq!(CompareSide::from(abi), side);
        }
        assert_eq!(CompareSide::Original.caption(), "A · original");
        assert_eq!(CompareSide::Filtered.caption(), "B · filtered");
    }

    // ------------------------------------------------------------ the pane

    #[test]
    fn the_pane_says_not_composed_before_a_picture_exists() {
        let state = pane_state(true, true, Some(7), 2, &FilterPreviewStatus::default());
        assert_eq!(state, PaneState::NotComposed);
        assert_eq!(status_line(&state), "Not composed yet");
    }

    #[test]
    fn without_the_app_hook_the_pane_says_why() {
        let state = pane_state(true, false, Some(7), 0, &FilterPreviewStatus::default());
        assert_eq!(state, PaneState::NoHost);
        assert_eq!(
            status_line(&state),
            "live comparison unavailable: this window has not connected the engine preview"
        );
    }

    /// A shell that cannot draw the ring sends no request (see `SHELL_DRAWS_THE_PREVIEW_RING`), so
    /// the pane says that instead of "Not composed yet" - which would promise a picture that is not
    /// coming. The expected state is what pins the flag: `pane_state_for(true, ..)` is never
    /// `CannotDraw`, so flipping `SHELL_DRAWS_THE_PREVIEW_RING` fails here and has to bring this
    /// test with it. The request itself is gated in `preview_frame`.
    #[test]
    fn a_shell_that_cannot_draw_the_ring_says_so() {
        let state = pane_state_for(
            SHELL_DRAWS_THE_PREVIEW_RING,
            true,
            true,
            Some(7),
            1,
            &status(7, FilterPreviewSide::Filtered, 1),
        );
        assert_eq!(state, PaneState::CannotDraw);
        assert_eq!(
            status_line(&state),
            "live comparison unavailable: this window cannot draw the shared preview ring"
        );
        // Off still reads off (the toggle is a real control), and a shell that can draw keeps the
        // engine states. No request is sent in either case here: this test only pins the wording.
        assert_eq!(
            pane_state_for(
                false,
                false,
                true,
                Some(7),
                1,
                &status(7, FilterPreviewSide::Filtered, 1)
            ),
            PaneState::Off
        );
        assert_eq!(
            pane_state_for(
                true,
                true,
                true,
                Some(7),
                1,
                &status(7, FilterPreviewSide::Filtered, 1)
            ),
            PaneState::Live {
                side: CompareSide::Filtered,
                serial: 1
            }
        );
    }

    #[test]
    fn a_stale_engine_reason_replaces_the_side() {
        let stale = FilterPreviewStatus {
            stale: true,
            reason: Some("a plugin step runs on the CPU".to_string()),
            ..status(7, FilterPreviewSide::Filtered, 3)
        };
        let state = pane_state(true, true, Some(7), 3, &stale);
        assert_eq!(
            state,
            PaneState::Unavailable("a plugin step runs on the CPU".to_string())
        );
        assert_eq!(
            status_line(&state),
            "live comparison unavailable: a plugin step runs on the CPU"
        );
    }

    #[test]
    fn a_live_picture_names_the_side_the_engine_composed() {
        let state = pane_state(
            true,
            true,
            Some(7),
            3,
            &status(7, FilterPreviewSide::Original, 3),
        );
        assert_eq!(
            state,
            PaneState::Live {
                side: CompareSide::Original,
                serial: 3
            }
        );
        assert_eq!(status_line(&state), "A · original · edit 3");

        let state = pane_state(
            true,
            true,
            Some(7),
            4,
            &status(7, FilterPreviewSide::Filtered, 4),
        );
        assert_eq!(status_line(&state), "B · filtered · edit 4");
    }

    #[test]
    fn a_picture_for_an_older_edit_is_never_current() {
        // The engine composed edit 3; the dock has committed edit 4.
        let state = pane_state(
            true,
            true,
            Some(7),
            4,
            &status(7, FilterPreviewSide::Filtered, 3),
        );
        assert_eq!(state, PaneState::NotComposed);
        assert_ne!(status_line(&state), "B · filtered · edit 3");
    }

    #[test]
    fn another_items_picture_is_not_shown_under_this_chain() {
        let state = pane_state(
            true,
            true,
            Some(7),
            3,
            &status(9, FilterPreviewSide::Filtered, 3),
        );
        assert_eq!(state, PaneState::NotComposed);
    }

    #[test]
    fn a_target_that_is_not_composing_is_unavailable_with_its_reason() {
        let idle = FilterPreviewStatus {
            active: false,
            reason: Some("the studio preview is showing the staging scene".to_string()),
            ..status(7, FilterPreviewSide::Filtered, 3)
        };
        let state = pane_state(true, true, Some(7), 3, &idle);
        assert_eq!(
            status_line(&state),
            "live comparison unavailable: the studio preview is showing the staging scene"
        );
        assert_eq!(status_line(&PaneState::Off), "Comparison off");
    }
}
