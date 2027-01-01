//! Modular dock layout.
//!
//! Every card of the main window (preview, scenes, sources, mixer, …) is a
//! dock that can be dragged by its tab and snapped beside, above, below or
//! into (as a tab) any other dock, pulled out into a floating window, resized
//! with the splitters between docks, closed and reopened from View → Docks.
//! The whole arrangement is a tree that is saved with the profile, so it
//! comes back exactly as it was left; named layouts can be saved and recalled.

use std::collections::HashMap;

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke};
use egui_stack::{
    DockPainter, DockState, NodeIndex, OverlayType, PartState, Style, TabPaint, TabPath,
};
use ferrous_core::{DockState as LegacyDockState, UiSettings};
use serde::{Deserialize, Serialize};

use crate::theme;

/// A dockable panel in the main window.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Dock {
    Preview,
    Vertical,
    Scenes,
    Sources,
    Controls,
    Mixer,
    /// Scene transitions, their duration, and Studio Mode (as in OBS).
    Transitions,
    Properties,
    Stats,
    Performance,
    /// TikTok LIVE: sign in, room title and category, go live with a fresh key.
    TikTok,
    /// TikTok LIVE Chat: the room's chat, gifts, follows and live numbers.
    TikTokChat,
    /// Sound pads with configurable hotkeys.
    Soundboard,
    /// The marked moments of a recording.
    Markers,
    /// A custom browser dock, by `CustomDock::id`.
    Custom(u32),
}

/// All built-in docks.
pub const ALL: [Dock; 14] = [
    Dock::Preview,
    Dock::Vertical,
    Dock::Scenes,
    Dock::Sources,
    Dock::Controls,
    Dock::Mixer,
    Dock::Transitions,
    Dock::Properties,
    Dock::Stats,
    Dock::Performance,
    Dock::TikTok,
    Dock::TikTokChat,
    Dock::Soundboard,
    Dock::Markers,
];

impl Dock {
    /// Stable string id for this dock.
    pub fn id(self) -> &'static str {
        match self {
            Dock::Preview => "preview",
            Dock::Vertical => "vertical",
            Dock::Scenes => "scenes",
            Dock::Sources => "sources",
            Dock::Controls => "controls",
            Dock::Mixer => "mixer",
            Dock::Transitions => "transitions",
            Dock::Properties => "properties",
            Dock::Stats => "stats",
            Dock::Performance => "performance",
            Dock::TikTok => "tiktok",
            Dock::TikTokChat => "tiktok-chat",
            Dock::Soundboard => "soundboard",
            Dock::Markers => "markers",
            Dock::Custom(_) => "custom",
        }
    }
    /// Display title for this dock.
    pub fn title(self) -> &'static str {
        match self {
            Dock::Preview => "Preview",
            Dock::Vertical => "Vertical Canvas",
            Dock::Scenes => "Scenes",
            Dock::Sources => "Sources",
            Dock::Controls => "Controls",
            Dock::Mixer => "Audio Mixer",
            Dock::Transitions => "Scene Transitions",
            Dock::Properties => "Properties",
            Dock::Stats => "Stats",
            Dock::Performance => "Performance Monitor",
            Dock::TikTok => "TikTok LIVE",
            Dock::TikTokChat => "TikTok LIVE Chat",
            Dock::Soundboard => "Soundboard",
            Dock::Markers => "Markers",
            // Named from settings by the dock viewer.
            Dock::Custom(_) => "Custom Dock",
        }
    }

    /// Docks whose content fills them edge to edge: no scroll bars, no
    /// padding (the canvases, and web pages, which scroll themselves).
    pub fn is_canvas(self) -> bool {
        matches!(self, Dock::Preview | Dock::Vertical | Dock::Custom(_))
    }
    fn wide(self) -> bool {
        matches!(
            self,
            Dock::Stats | Dock::Performance | Dock::Vertical | Dock::Soundboard
        )
    }
}

// ------------------------------------------------------------------ presets

/// A saved dock arrangement preset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    /// OBS's arrangement: the picture on top, then Scenes, Sources, Audio Mixer, Scene Transitions
    /// and Controls along the bottom.
    Ferrous,
    /// Scenes/Sources on the left, Controls/Mixer on the right (the default before the redesign).
    Classic,
    /// Ferrous plus Stats and the Performance Monitor under the preview.
    Analytics,
    /// Ferrous with the 9:16 canvas beside the preview, for TikTok/Shorts.
    Vertical,
    /// Everything stacked at full width, for a monitor turned on its side: the picture on top, then
    /// Scenes beside Sources, the mixer, and Transitions beside Controls.
    Tall,
    /// The Simple mode: the Ferrous layout with room for the big buttons.
    /// Not offered in the presets menu.
    Simple,
    /// Ferrous with wider side columns and a narrower canvas, for windows below
    /// [`NARROW_LAYOUT_BELOW_W`]. Not offered in the presets menu.
    Narrow,
    /// [`Preset::Simple`] with the narrow side columns. Not offered either.
    SimpleNarrow,
}

/// Presets offered in the layout menu.
pub const PRESETS: [Preset; 5] = [
    Preset::Ferrous,
    Preset::Classic,
    Preset::Analytics,
    Preset::Vertical,
    Preset::Tall,
];

/// Whether a window is the shape [`Preset::Tall`] is for. Clearly taller than wide: a window a
/// little off square works with the row along the bottom.
pub fn is_tall(window: egui::Vec2) -> bool {
    window.y > window.x * 1.25
}

/// The window (content) width below which the built-in layout uses [`Preset::Narrow`].
///
/// Arithmetic, in points. The side columns hold fixed rows, so they have a real minimum; the canvas
/// does not (it is a picture).
///
/// * The left column is the wider one: the Sources toolbar is 6 buttons at the compact control
///   height plus 5 gaps (`6 × 24 + 5 × 4 = 164`), inside the dock body's two 12 pt paddings, so its
///   pane must be [`SIDE_COLUMN_MIN_W`]. The Scenes toolbar (5 buttons) needs 160.
/// * The right column holds the Controls stack and the Mixer: the widest Controls label at the
///   11 pt shrink floor is "Start Streaming" (≈ 120 pt with the icon gutter), the footer stacks
///   itself below 220, and the Mixer's one strip plus padding needs 109, so
///   `CONTROLS_COLUMN_MIN_W`.
/// * The Ferrous preset gives the left column 19 % of the dock area (the window minus the dock
///   area's two 12 pt paddings): `0.19 × (1014 − 24) = 188.1`, i.e. the toolbar's own minimum with
///   no margin. A 12 pt margin for sub-pixel rounding puts the breakpoint below where the normal
///   preset is still 200 pt wide on that column.
pub const NARROW_LAYOUT_BELOW_W: f32 =
    (SIDE_COLUMN_MIN_W + 12.0) / NORMAL_SIDE_FRAC + 2.0 * theme::SPACE_M;

/// The normal preset's left column share.
const NORMAL_SIDE_FRAC: f32 = 0.19;

/// The narrow preset's share for the left column. 0.26 × (853 − 24) = 215.5 pt at the smallest
/// supported window (150 % on 1280 × 800), above the 188 pt minimum; the right column keeps its
/// normal 26 % (159.5 pt here, above its 144 pt minimum) and the canvas takes what is left
/// (454 pt), which is a picture and can take it (`Both` stacks, below its own 2 × 260 threshold).
const NARROW_SIDE_FRAC: f32 = 0.26;

/// The right column's share in every built-in preset: 26 % of the centre, as the design has it.
const RIGHT_SIDE_FRAC: f32 = 0.26;

/// The left column's content minimum (see [`NARROW_LAYOUT_BELOW_W`]): the Sources toolbar
/// (`6 × 24` pt buttons plus `5 × 4` pt gaps) inside the dock body's two 12 pt paddings.
pub const SIDE_COLUMN_MIN_W: f32 =
    6.0 * theme::CONTROL_HEIGHT_COMPACT + 5.0 * theme::SPACE_XS + 2.0 * theme::SPACE_M;

/// The right column's content minimum: the Controls column's widest action label at the 11 pt floor
/// with its icon gutter and the body padding (the footer stacks itself below 220 pt).
#[cfg(test)]
pub const CONTROLS_COLUMN_MIN_W: f32 = 120.0 + 2.0 * theme::SPACE_M;

/// The mixer's one strip (`mixer::STRIP_MIN_W` 85) plus the body padding.
#[cfg(test)]
pub const MIXER_COLUMN_MIN_W: f32 = crate::mixer::STRIP_MIN_W + 2.0 * theme::SPACE_M;

/// What [`Layout::load_migrated`] files a pre-redesign arrangement under.
pub const OLD_LAYOUT_NAME: &str = "Before the redesign";

impl Preset {
    /// Menu label for this preset.
    pub fn label(self) -> &'static str {
        match self {
            Preset::Ferrous => "Ferrous Studio (default)",
            Preset::Classic => "Side columns",
            Preset::Analytics => "Analytics",
            Preset::Vertical => "Vertical / TikTok",
            Preset::Tall => "Vertical monitor",
            Preset::Simple => "Simple",
            Preset::Narrow => "Narrow",
            Preset::SimpleNarrow => "Simple (narrow)",
        }
    }

    /// Whether this is a narrow-window shape.
    fn is_narrow(self) -> bool {
        matches!(self, Preset::Narrow | Preset::SimpleNarrow)
    }

    /// Builds the dock tree for this preset.
    pub fn build(self) -> DockState<Dock> {
        let mut s = DockState::new(vec![Dock::Preview]);
        let t = s.main_surface_mut();
        let root = NodeIndex::root();
        let controls = if matches!(self, Preset::Simple | Preset::SimpleNarrow) {
            0.40
        } else {
            0.30
        };
        let side = if self.is_narrow() {
            NARROW_SIDE_FRAC
        } else {
            0.19
        };
        let ember = |t: &mut egui_stack::Tree<Dock>| -> NodeIndex {
            let [center, left] = t.split_left(root, side, vec![Dock::Scenes]);
            t.split_below(left, 0.42, vec![Dock::Sources]);
            let [center, right] =
                t.split_right(center, 1.0 - RIGHT_SIDE_FRAC, vec![Dock::Controls]);
            // Properties open from a source's right-click menu (as in OBS);
            // the dock is still in View → Docks for anyone who wants it.
            t.split_below(right, controls, vec![Dock::Mixer]);
            center
        };
        // OBS's bottom row, in OBS's order. The shares are the design's widths at 1600 pt:
        // 250, 282, 636, 184 and 248.
        let strip = |t: &mut egui_stack::Tree<Dock>| -> NodeIndex {
            let [top, row] = t.split_below(root, 0.585, vec![Dock::Scenes]);
            let [_, row] = t.split_right(row, 0.156, vec![Dock::Sources]);
            let [_, row] = t.split_right(row, 0.209, vec![Dock::Mixer]);
            let [_, row] = t.split_right(row, 0.595, vec![Dock::Transitions]);
            t.split_right(row, 0.426, vec![Dock::Controls]);
            top
        };
        match self {
            Preset::Ferrous => {
                strip(t);
            }
            Preset::Classic | Preset::Simple | Preset::Narrow | Preset::SimpleNarrow => {
                ember(t);
            }
            Preset::Analytics => {
                let top = strip(t);
                let [_, stats] = t.split_right(top, 0.62, vec![Dock::Stats]);
                t.split_below(stats, 0.50, vec![Dock::Performance]);
            }
            Preset::Tall => {
                let [_, lists] = t.split_below(root, 0.37, vec![Dock::Scenes]);
                let [lists, mixer] = t.split_below(lists, 0.28, vec![Dock::Mixer]);
                t.split_right(lists, 0.44, vec![Dock::Sources]);
                let [_, bottom] = t.split_below(mixer, 0.44, vec![Dock::Transitions]);
                t.split_right(bottom, 0.44, vec![Dock::Controls]);
            }
            Preset::Vertical => {
                // The name promises TikTok, so its chat (with the gifts and diamonds) and its LIVE
                // controls are part of it: a full-height column beside the two canvases.
                let top = strip(t);
                let [top, _] = t.split_right(top, 0.77, vec![Dock::TikTokChat, Dock::TikTok]);
                t.split_right(top, 0.74, vec![Dock::Vertical]);
            }
        }
        s
    }
}

// ------------------------------------------------------------------- layout

/// Dock layout: tree plus reopen anchors.
pub struct Layout {
    pub tree: DockState<Dock>,
    /// Where a closed dock goes back to: a dock it shared a panel with.
    anchors: HashMap<Dock, Dock>,
    /// Last serialized form, to avoid rewriting settings every frame.
    saved: Option<String>,
    /// Bumped by every change made through this type (see [`Layout::mark_dirty`]); `store` only
    /// serialises the tree when it differs from the revision last written.
    revision: u64,
    /// The revision `saved` was serialised from (`u64::MAX`: never).
    stored_revision: u64,
}

impl Layout {
    /// The saved layout, or the default one (honouring the old show/float
    /// switches of earlier versions).
    pub fn load(ui: &UiSettings) -> Self {
        if let Some(tree) = ui.layout.as_deref().and_then(parse) {
            return Self {
                tree,
                anchors: HashMap::new(),
                saved: ui.layout.clone(),
                revision: 0,
                stored_revision: u64::MAX,
            };
        }
        let mut l = Self::from_preset(if ui.simple_mode {
            Preset::Simple
        } else {
            Preset::Ferrous
        });
        // Docks that were never part of the old layout start closed.
        l.close(Dock::Vertical);
        for d in [
            Dock::Scenes,
            Dock::Sources,
            Dock::Controls,
            Dock::Mixer,
            Dock::Properties,
        ] {
            match ui.docks.get(d.id()) {
                Some(LegacyDockState::Hidden) => l.close(d),
                Some(LegacyDockState::Floating) => l.float(d, egui::pos2(200.0, 150.0)),
                _ => {}
            }
        }
        for d in [Dock::Stats, Dock::Performance] {
            match ui.docks.get(d.id()) {
                Some(LegacyDockState::Docked) => l.open(d),
                Some(LegacyDockState::Floating) => {
                    l.open(d);
                    l.float(d, egui::pos2(260.0, 200.0));
                }
                _ => {}
            }
        }
        l
    }

    /// [`Layout::load`], plus the preview guarantee and one-time updates to
    /// saved layouts (recorded in `ui.layout_rev`).
    pub fn load_migrated(ui: &mut UiSettings) -> Self {
        let mut l = Self::load(ui);
        l.ensure_preview();
        if ui.layout_rev < 1 {
            // Properties moved to the sources' right-click menu (as in OBS).
            l.close(Dock::Properties);
            ui.layout_rev = 1;
        }
        if ui.layout_rev < 2 {
            // Simple mode is new: anyone who already arranged their docks
            // keeps the full interface.
            if ui.layout.is_some() {
                ui.simple_mode = false;
            }
            ui.layout_rev = 2;
        }
        if ui.layout_rev < 3 {
            // The redesign: OBS's arrangement and the new style, once. An arrangement someone made
            // is kept under View, Saved layouts; the old styles are still in Settings.
            if !ui.simple_mode {
                let vertical = [Dock::Vertical, Dock::TikTok, Dock::TikTokChat]
                    .iter()
                    .any(|d| l.is_open(*d));
                if let Some(old) = ui.layout.take() {
                    ui.saved_layouts.insert(OLD_LAYOUT_NAME.into(), old);
                }
                l = Self::from_preset(if vertical {
                    Preset::Vertical
                } else {
                    Preset::Ferrous
                });
            }
            ui.theme = "graphite".into();
            ui.layout_rev = 3;
        }
        l
    }

    /// Creates a layout from a preset.
    pub fn from_preset(p: Preset) -> Self {
        Self {
            tree: p.build(),
            anchors: HashMap::new(),
            saved: None,
            revision: 0,
            stored_revision: u64::MAX,
        }
    }

    /// Marks the tree as changed, so the next [`Layout::store`] re-serialises it. The `Layout`
    /// helpers call this themselves; it is public for changes made to [`Layout::tree`] directly
    /// (the dock area hands the tree to `egui_stack`, which mutates it in place).
    pub fn mark_dirty(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Write the layout into settings if it changed.
    pub fn store(&mut self, ui: &mut UiSettings) {
        // Cheap check first: the expensive part is serialising the whole tree, which used to
        // happen every frame. `ui.layout` can differ from `saved` when another window handed the
        // whole settings back; that is caught here too.
        if self.revision == self.stored_revision && ui.layout.as_deref() == self.saved.as_deref() {
            return;
        }
        let s = serialize(&self.tree);
        self.stored_revision = self.revision;
        if self.saved.as_deref() != Some(&s) || ui.layout.as_deref() != Some(&s) {
            ui.layout = Some(s.clone());
            self.saved = Some(s);
        }
    }

    /// Test-only: replace the whole tree with exactly `docks` (empty = no dock at all). This is
    /// the `FERROUS_DOCK_SCRUB` startup affordance; no user-facing path calls it. It deliberately
    /// bypasses the one-canvas guarantee so a probe can measure the true empty floor.
    ///
    /// Narrow docks share **one** leaf as tabs (so the strip genuinely has several tabs and its
    /// labels are laid out by the tab bar), and each wide dock gets a row of its own below it.
    /// Splitting the same node repeatedly used to leave the narrow leaves' tab bars overlapping,
    /// which is what made the all-open capture read `Ce` / `Audio Mix`: the next leaf's plate
    /// covered the title, not a narrow tab.
    pub fn replace_with(&mut self, docks: &[Dock]) {
        let mut narrow = Vec::new();
        let mut wide = Vec::new();
        for d in docks {
            if d.wide() {
                wide.push(*d);
            } else {
                narrow.push(*d);
            }
        }
        // The root leaf must hold at least one dock; when the list starts with wide docks, the
        // first one takes that place and the rest stack below it.
        if narrow.is_empty() && !wide.is_empty() {
            narrow.push(wide.remove(0));
        }
        let mut state = DockState::new(narrow);
        if !wide.is_empty() {
            let t = state.main_surface_mut();
            let mut target = NodeIndex::root();
            for d in wide {
                // Split the last row, not the root: splitting a node that is already a linear
                // reallocates shares and can leave the previous children overlapping.
                let [_, below] = t.split_below(target, 0.5, vec![d]);
                target = below;
            }
        }
        self.tree = state;
        self.anchors.clear();
        self.saved = None;
        self.mark_dirty();
    }

    /// Where `d` is, if it is open.
    pub fn find(&self, d: Dock) -> Option<TabPath> {
        self.tree.find_tab(&d)
    }

    /// Whether `d` is currently open.
    pub fn is_open(&self, d: Dock) -> bool {
        self.find(d).is_some()
    }

    /// Whether `d` is in a floating window.
    pub fn is_floating(&self, d: Dock) -> bool {
        self.find(d).is_some_and(|p| !p.surface.is_main())
    }

    /// Remember which dock `d` shares a panel with, so reopening puts it back.
    pub fn remferrous_anchor(&mut self, d: Dock) {
        if let Some(mate) = self.mate_of(d) {
            self.anchors.insert(d, mate);
        }
    }

    fn mate_of(&self, d: Dock) -> Option<Dock> {
        let path = self.find(d)?;
        let leaf = self
            .tree
            .leaf(egui_stack::NodePath {
                surface: path.surface,
                node: path.node,
            })
            .ok()?;
        leaf.tabs().iter().copied().find(|t| *t != d)
    }

    /// Snapshot of every dock's panel-mate (taken before a frame, so that a
    /// dock closed from its tab still knows where it lived).
    pub fn mates(&self) -> HashMap<Dock, Dock> {
        let open: Vec<Dock> = self.tree.iter_all_tabs().map(|(_, d)| *d).collect();
        open.into_iter()
            .filter_map(|d| self.mate_of(d).map(|m| (d, m)))
            .collect()
    }

    /// Records which dock `d` reopens beside.
    pub fn set_anchor(&mut self, d: Dock, mate: Dock) {
        if self.anchors.insert(d, mate) != Some(mate) {
            self.mark_dirty();
        }
    }

    /// Whether `d` may be closed now: any dock but a canvas, and either canvas while the other one is
    /// open (so a vertical-only streamer can close the main preview, but there is always a preview).
    pub fn can_close(&self, d: Dock) -> bool {
        match d {
            Dock::Preview => self.is_open(Dock::Vertical),
            Dock::Vertical => self.is_open(Dock::Preview),
            _ => true,
        }
    }

    /// Closes `d` if it may be closed.
    pub fn close(&mut self, d: Dock) {
        if !self.can_close(d) {
            return;
        }
        self.remferrous_anchor(d);
        if let Some(p) = self.find(d) {
            self.tree.remove_tab(p);
            self.mark_dirty();
        }
    }

    /// Show a dock: back in the panel it was closed from if that panel still
    /// exists, otherwise as a new column (or a new row for wide docks).
    pub fn open(&mut self, d: Dock) {
        if let Some(p) = self.find(d) {
            let _ = self.tree.set_active_tab(p);
            self.mark_dirty();
            return;
        }
        if let Some(anchor) = self.anchors.get(&d).copied() {
            if let Some(p) = self.find(anchor) {
                if let Ok(leaf) = self.tree.leaf_mut(egui_stack::NodePath {
                    surface: p.surface,
                    node: p.node,
                }) {
                    leaf.append_tab(d);
                    if let Some(p) = self.find(d) {
                        let _ = self.tree.set_active_tab(p);
                    }
                    self.mark_dirty();
                    return;
                }
            }
        }
        let t = self.tree.main_surface_mut();
        if t.is_empty() {
            *t = egui_stack::Tree::new(vec![d]);
        } else if d.wide() {
            if d == Dock::Vertical {
                // Next to the preview, so both canvases are visible together.
                if let Some((node, _)) = t.find_tab(&Dock::Preview) {
                    t.split_right(node, 0.66, vec![d]);
                    self.mark_dirty();
                    return;
                }
            }
            t.split_below(NodeIndex::root(), 0.70, vec![d]);
        } else {
            t.split_right(NodeIndex::root(), 0.80, vec![d]);
        }
        self.mark_dirty();
    }

    /// Pull a dock out into its own floating window.
    pub fn float(&mut self, d: Dock, at: egui::Pos2) {
        if self.is_floating(d) {
            return;
        }
        self.remferrous_anchor(d);
        if let Some(p) = self.find(d) {
            self.tree.remove_tab(p);
        }
        let size = if d == Dock::TikTokChat {
            // Tall enough for the supporters and a good stretch of chat.
            egui::vec2(420.0, 760.0)
        } else if d.wide() {
            egui::vec2(640.0, 380.0)
        } else {
            egui::vec2(340.0, 380.0)
        };
        let s = self.tree.add_window(vec![d]);
        if let Some(w) = self.tree.get_window_state_mut(s) {
            w.set_position(at).set_size(size);
        }
        self.mark_dirty();
    }

    /// Put a floating dock back into the main window.
    pub fn dock_back(&mut self, d: Dock) {
        if !self.is_floating(d) {
            return;
        }
        if let Some(p) = self.find(d) {
            self.tree.remove_tab(p);
        }
        self.open(d);
        self.mark_dirty();
    }

    /// A canvas must always exist somewhere; a layout that lost both (an old or hand-edited file)
    /// gets the preview back. The vertical canvas alone is fine: that's the vertical-only setup.
    pub fn ensure_preview(&mut self) {
        if !self.is_open(Dock::Preview) && !self.is_open(Dock::Vertical) {
            let t = self.tree.main_surface_mut();
            if t.is_empty() {
                *t = egui_stack::Tree::new(vec![Dock::Preview]);
            } else {
                t.split_left(NodeIndex::root(), 0.6, vec![Dock::Preview]);
            }
            self.mark_dirty();
        }
    }

    /// Number of floating windows with a dock.
    #[cfg(test)]
    pub fn window_count(&self) -> usize {
        self.tree
            .iter_surfaces_indexed()
            .filter(|(i, s)| !i.is_main() && s.iter_all_tabs().next().is_some())
            .count()
    }
}

/// Copy the layout fields of `old` into `new` (used when another window
/// hands back a whole Settings it copied before the layout changed).
pub fn keep_layout(old: &UiSettings, new: &mut UiSettings) {
    new.layout = old.layout.clone();
    new.saved_layouts = old.saved_layouts.clone();
    new.lock_layout = old.lock_layout;
    new.custom_docks = old.custom_docks.clone();
    new.preview_enabled = old.preview_enabled;
    new.preview_max_fps = old.preview_max_fps;
    new.vertical_preview_detail = old.vertical_preview_detail;
    new.preview_detail = old.preview_detail;
    new.layout_rev = old.layout_rev;
    new.tall_layout = old.tall_layout;
    new.simple_mode = old.simple_mode;
    new.advanced_layout = old.advanced_layout.clone();
    new.tour_done = old.tour_done;
}

/// RON rather than JSON: panel rects that haven't been laid out yet are
/// infinite, which JSON can't represent.
pub fn serialize(tree: &DockState<Dock>) -> String {
    ron::to_string(tree).unwrap_or_default()
}

/// Parses a serialized dock tree.
pub fn parse(s: &str) -> Option<DockState<Dock>> {
    ron::from_str(s).ok()
}

// -------------------------------------------------------------------- style

/// Dock chrome matched to the Ferrous theme, with accent-coloured snap guides.
///
/// Every style shares this one tab header: the same
/// 34px bar, a clean active label marked by a 2px accent underline rather than a
/// pill, muted inactive labels and a tinted hover. Only the radii and colours
/// differ per shell, because the theme tokens they come from do; the tab body
/// beneath the header is a hairline-bordered tile using the theme's radius.
pub fn style(egui_style: &egui::Style) -> Style {
    let mut s = Style::from_egui(egui_style);
    let accent = theme::accent();
    // Tight, so tiles use the screen rather than gaps (tabs only where a tile holds several docks).
    s.dock_area_padding = Some(Margin::ZERO);
    s.main_surface_border_stroke = Stroke::NONE;

    // Docks are one surface divided by hairlines, not boxes with gaps between them.
    s.separator.width = 1.0;
    s.separator.extra_interact_width = 8.0;
    s.separator.color_idle = theme::line_soft();
    s.separator.color_hovered = accent.linear_multiply(0.55);
    s.separator.color_dragged = accent;

    s.tab_bar.bg_fill = theme::chrome();
    s.tab_bar.height = theme::tab_height();
    s.tab_bar.hline_color = Color32::TRANSPARENT;
    // Tabs share the bar equally, so a dock whose title changes length (Properties with a source
    // kind, the vertical canvas with its size) does not move its neighbours while the title fits its
    // share; a longer one widens its tab (the crate keeps the measured width) and is clipped.
    s.tab_bar.fill_tab_bar = true;
    s.tab_bar.corner_radius = CornerRadius {
        nw: theme::radius_control() as u8,
        ne: theme::radius_control() as u8,
        sw: 0,
        se: 0,
    };

    // The active tab is the body's own fill and joins it; `TabPainter` marks it with the 2 pt
    // accent underline and the shared hover fill is what a pointer over an inactive tab gets.
    let (active_bg, hover_bg) = (theme::panel_fill(), theme::hover_fill());

    let tab = |bg: Color32, text: Color32, outline: Color32| egui_stack::TabInteractionStyle {
        outline_color: outline,
        corner_radius: CornerRadius {
            nw: theme::radius_control() as u8,
            ne: theme::radius_control() as u8,
            sw: 0,
            se: 0,
        },
        bg_fill: bg,
        text_color: text,
    };
    // The title is set by `TabPainter` (12 pt inset, clipped to its room), so only the inks here
    // matter. Outlines stay transparent: the painter draws `theme::focus_ring()` instead.
    s.tab.active = tab(active_bg, theme::text(), Color32::TRANSPARENT);
    s.tab.focused = tab(active_bg, theme::text(), Color32::TRANSPARENT);
    s.tab.hovered = tab(hover_bg, theme::text(), Color32::TRANSPARENT);
    s.tab.inactive = tab(Color32::TRANSPARENT, theme::muted(), Color32::TRANSPARENT);
    s.tab.active_with_kb_focus = s.tab.active.clone();
    s.tab.focused_with_kb_focus = s.tab.focused.clone();
    s.tab.inactive_with_kb_focus = s.tab.inactive.clone();
    // The painter replaces the bar's hairline under the active tab with the accent underline, so
    // the crate's own "line under the active tab's name" would be a second separator.
    s.tab.hline_below_active_tab_name = false;
    // Room on each side of a title; the painter puts the title itself at `SPACE_M`.
    s.tab.padding = theme::SPACE_M;
    s.tab.minimum_width = Some(theme::SPACE_M * 2.0 + theme::icon_column());
    s.tab.tab_body.inner_margin = Margin {
        top: BODY_TOP as i8,
        ..Margin::same(theme::pad() as i8)
    };
    // Only the Preview in a locked layout has no tab bar; a strip along its top stands in for it.
    s.tab.tab_body.hidden_tab_bar_drag_height = Some(crate::app::DRAG_STRIP_H);
    s.tab.tab_body.stroke = Stroke::NONE;
    // One radius on all four corners: the body reads as the same tile as a
    // floating card. (egui_stack squares the top corners itself when the tab bar
    // is attached, so multi-tab tiles still join their header cleanly.)
    s.tab.tab_body.corner_radius = CornerRadius::ZERO;
    s.tab.tab_body.bg_fill = theme::panel_fill();

    // The dock library's own "show tab bar" triangle would sit on a tile's corner title; tab bars
    // are shown and hidden by the app (only tiles holding several docks have one), so it goes.
    s.buttons.show_tab_bar_size = 0.0;
    s.buttons.show_tab_bar_hover_expand = 0.0;
    s.buttons.show_tab_bar_color = Color32::TRANSPARENT;
    s.buttons.show_tab_bar_active_color = Color32::TRANSPARENT;
    // The header's action icons: muted at rest, text ink when pointed at, on the shared hover fill.
    s.buttons.close_tab_color = theme::muted();
    s.buttons.close_tab_active_color = theme::text();
    s.buttons.close_tab_bg_fill = theme::hover_fill();
    s.buttons.add_tab_color = theme::muted();
    s.buttons.add_tab_active_color = theme::text();
    s.buttons.add_tab_bg_fill = theme::hover_fill();
    s.buttons.group_grip_color = theme::line_soft();
    s.buttons.group_grip_active_color = theme::text();
    s.buttons.group_grip_bg_fill = theme::hover_fill();

    // Snap guides.
    let o = &mut s.overlay;
    o.overlay_type = OverlayType::Zones;
    o.selection_color = accent.linear_multiply(0.35);
    o.selection_stroke_width = 2.0;
    o.zone_fill = accent.linear_multiply(0.18);
    o.zone_stroke = Stroke::new(2.0, accent);
    o.zone_corner_radius = CornerRadius::same(8);
    o.button_color = theme::surface();
    o.button_border_stroke = Stroke::new(1.0, accent);
    o.hovered_leaf_highlight = egui_stack::LeafHighlighting {
        color: accent.linear_multiply(0.06),
        corner_radius: CornerRadius::same(8),
        stroke: Stroke::new(1.0, accent.linear_multiply(0.6)),
        expansion: 0.0,
    };
    o.surface_fade_opacity = 0.35;
    // A generous edge band: dropping near an edge splits, the middle tabs.
    o.feel.zone_edge_coverage = 0.30;
    o.feel.fade_hold_time = 0.15;
    s
}

/// The gap between a dock's header and its content. The header is already air.
pub const BODY_TOP: f32 = 4.0;

// ---------------------------------------------------------------- tab painter

/// `egui_stack`'s default tab centres its title, paints its close button flush at the tab's edge
/// and has no accent underline, so the dock header of `docs/archive/UI-POLISH.md` §6.6 needs three
/// replacements. This overrides exactly the tab; the bar, body, drag ghosts, separators, sections
/// and tool rows keep the crate's default painting.
///
/// One canvas dock's header carries the output switch at its right end. The painter cannot draw an
/// interactive control, so it only keeps the title clear of it.
pub struct TabPainter {
    /// Whether the Preview has the switch (else the Vertical Canvas), and how wide the switch is.
    pub switch: Option<(bool, crate::app::SwitchWidths)>,
}

impl TabPainter {
    /// What the switch takes from this title, if this is the header it is in.
    fn switch_width(&self, tab: &TabPaint<'_>) -> Option<f32> {
        let (preview, widths) = self.switch?;
        let name = if preview {
            "Preview"
        } else {
            "Vertical Canvas"
        };
        // Only a dock alone in its tile has it: its tab fills the bar.
        let alone = tab.rect.width() > tab.bar.width() * 0.75;
        (alone && tab.title.text().starts_with(name))
            .then(|| widths.fit_header(tab.bar.width()))
            .flatten()
    }
}

/// The tab's title, elided with `…` when it does not fit its share of the bar. The galley's own
/// job is reused (same face, colour and text), so only the wrap changes; a title that fits is
/// returned untouched. `elided` is what turns the full name into the hover text.
fn fit_tab_title(
    painter: &egui::Painter,
    title: &std::sync::Arc<egui::Galley>,
    available: f32,
) -> (std::sync::Arc<egui::Galley>, bool) {
    if title.size().x <= available {
        return (title.clone(), false);
    }
    let mut job = (*title.job).clone();
    job.wrap.max_width = available.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = painter.layout_job(job);
    let elided = galley.elided;
    (galley, elided)
}

impl DockPainter for TabPainter {
    fn tab_width(&self, tab: &egui_stack::TabMeasure<'_>) -> f32 {
        // The bar shares its width equally (`fill_tab_bar`), so a tab's floor is the style's
        // minimum, not its title's measured width: a long title ellipsises inside its share
        // (see `tab`) instead of widening its tab and squeezing its neighbours. One tab in a
        // bar still fills the bar, because the crate takes the equal share when it is larger.
        tab.tab_style.minimum_width.unwrap_or(0.0)
    }

    fn tab(&self, painter: &egui::Painter, tab: &TabPaint<'_>) {
        let state = tab.state;
        let selected = state.contains(PartState::SELECTED) || state.contains(PartState::DRAGGED);
        let dragged = state.contains(PartState::DRAGGED);
        let kb_focus = state.contains(PartState::FOCUSED);
        let tab_style = tab.tab_style;
        // The crate's own state selection, so the palette still lives in `style()`.
        let look = if (selected && state.contains(PartState::LEAF_FOCUSED)) || dragged {
            if kb_focus {
                &tab_style.focused_with_kb_focus
            } else {
                &tab_style.focused
            }
        } else if selected {
            if kb_focus {
                &tab_style.active_with_kb_focus
            } else {
                &tab_style.active
            }
        } else if state.contains(PartState::HOVERED) {
            &tab_style.hovered
        } else if kb_focus {
            &tab_style.inactive_with_kb_focus
        } else {
            &tab_style.inactive
        };

        let rect = tab.rect;
        // A tab joins the body below it (square bottom corners); a dragged tab or a folded leaf
        // has nothing below it and keeps its top corners at the bottom, as the crate does.
        let radius = if dragged || tab.folded {
            CornerRadius {
                sw: look.corner_radius.nw.max(look.corner_radius.sw),
                se: look.corner_radius.ne.max(look.corner_radius.se),
                ..look.corner_radius
            }
        } else {
            CornerRadius {
                sw: 0,
                se: 0,
                ..look.corner_radius
            }
        };
        painter.rect_filled(rect, radius, look.bg_fill);

        // The action column: `theme::icon_column()` wide, centred in the crate's 24 pt close hit
        // square at the tab's right end, so the icon lines up down a bar and stays a real hit area.
        let action = tab.close.map(|close| {
            egui::Rect::from_center_size(
                close.rect.center(),
                egui::Vec2::splat(theme::icon_column()),
            )
        });
        let lit = tab.close.is_some_and(|close| {
            close.state.contains(PartState::HOVERED) || close.state.contains(PartState::FOCUSED)
        });
        if let (Some(action), true) = (action, lit) {
            painter.rect_filled(
                action,
                CornerRadius::same(theme::radius_control() as u8),
                tab.style.buttons.close_tab_bg_fill,
            );
        }

        // The title on the 12 pt inset, one line. It ellipsises (never clips mid-glyph) inside the
        // room left by the action column and, on a canvas dock, by the output switch, and
        // the full name is the hover text when it had to.
        let mut text_right = match action {
            Some(a) => a.left() - theme::SPACE_XS,
            None => rect.right() - theme::SPACE_M,
        };
        if let Some(w) = self.switch_width(tab) {
            text_right -= w + theme::SPACE_XS;
        }
        let title = egui::Rect::from_min_max(
            egui::pos2(rect.left() + theme::SPACE_M, rect.top()),
            egui::pos2(text_right.max(rect.left() + theme::SPACE_M), rect.bottom()),
        );
        let available = title.width().max(0.0);
        let (galley, elided) = fit_tab_title(painter, tab.title, available);
        let title_pos = egui::pos2(title.left(), rect.center().y - galley.size().y / 2.0);
        painter
            .with_clip_rect(title.intersect(painter.clip_rect()))
            .galley(title_pos, galley, look.text_color);
        // The elided title says its full name on hover. The tab itself is painted, not a widget,
        // so it has no `Response` to hang a tooltip on: an always-open tooltip gated on the tab's
        // hover state is the equivalent, and only exists while the pointer is on the tab.
        if elided && state.contains(PartState::HOVERED) && !dragged {
            let id = egui::Id::new((
                "ferrous-tab-tooltip",
                rect.left().round() as i32,
                rect.top().round() as i32,
                tab.title.text(),
            ));
            egui::Tooltip::always_open(
                painter.ctx().clone(),
                painter.layer_id(),
                id,
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(tab.title.text());
            });
        }

        // The close cross appears with the pointer: nine crosses on screen all the time are noise.
        let pointed = lit || state.contains(PartState::HOVERED);
        if let (Some(action), Some(_), true) = (action, tab.close, pointed) {
            let color = if lit {
                tab.style.buttons.close_tab_active_color
            } else {
                tab.style.buttons.close_tab_color
            };
            // The crate's 9 pt cross, proportioned to whatever the action column is.
            let cross = egui::Rect::from_center_size(
                action.center(),
                egui::Vec2::splat(action.width() * 0.45),
            );
            painter.line_segment(
                [cross.left_top(), cross.right_bottom()],
                Stroke::new(1.0, color),
            );
            painter.line_segment(
                [cross.right_top(), cross.left_bottom()],
                Stroke::new(1.0, color),
            );
        }

        // One separator: where tabs share a bar the active one carries the 2 pt accent underline;
        // every other tab has the bar's hairline. The bar never shows both under the same tab.
        if !dragged && !tab.folded {
            let line_y = tab.bar.bottom();
            // The bar shares its width equally, so a tab wider than half of it is alone in it. Its
            // underline would mark a choice between one thing, under every panel in the window.
            let alone = rect.width() > tab.bar.width() * 0.55;
            if selected && !alone {
                let rail = theme::SELECTED_RAIL;
                let inset = f32::from(radius.nw);
                painter.hline(
                    (rect.left() + inset)..=(rect.right() - inset),
                    line_y - rail / 2.0,
                    (rail, theme::accent()),
                );
            } else {
                let px = painter.pixels_per_point().recip();
                painter.hline(
                    rect.x_range(),
                    line_y - px,
                    (px, tab.style.tab_bar.hline_color),
                );
            }
        }

        if kb_focus {
            painter.rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
        }
    }
}

// ------------------------------------------------------------ simple/advanced

impl Layout {
    /// Switch between the Simple and Advanced interfaces. The layout of the
    /// mode being left is parked in `ui.advanced_layout` (Advanced only), and
    /// the other one comes back.
    pub fn set_simple(&mut self, ui: &mut UiSettings, simple: bool) {
        if ui.simple_mode == simple {
            return;
        }
        ui.simple_mode = simple;
        if simple {
            ui.advanced_layout = Some(serialize(&self.tree));
            *self = Self::from_preset(Preset::Simple);
        } else {
            let back = ui.advanced_layout.take().as_deref().and_then(parse);
            self.tree = back.unwrap_or_else(|| Preset::Ferrous.build());
            self.ensure_preview();
        }
        self.mark_dirty();
    }

    /// The built-in layout for this window width: the normal preset above
    /// [`NARROW_LAYOUT_BELOW_W`], the narrow one below (the constant has the arithmetic). Replaces
    /// the whole tree; the caller re-applies the canvas docks the output mode needs.
    pub fn fit_width(&mut self, width: f32, simple: bool, tall: bool) {
        let narrow = width < NARROW_LAYOUT_BELOW_W;
        *self = Self::from_preset(match (simple, narrow) {
            _ if tall => Preset::Tall,
            (true, true) => Preset::SimpleNarrow,
            (true, false) => Preset::Simple,
            (false, true) => Preset::Narrow,
            (false, false) => Preset::Ferrous,
        });
    }

    /// Whether the open docks are the built-in five (plus a vertical canvas), one per pane and none
    /// floating: an arrangement the built-in presets also make, so reflowing its widths cannot lose
    /// a custom placement. A layout with docks tabbed together, closed, added or floated is the
    /// user's own and is left alone.
    pub fn is_builtin_shape(&self) -> bool {
        let mut docks: Vec<Dock> = self.tree.iter_all_tabs().map(|(_, d)| *d).collect();
        docks.sort();
        let mut want = vec![
            Dock::Preview,
            Dock::Scenes,
            Dock::Sources,
            Dock::Controls,
            Dock::Mixer,
        ];
        for d in [Dock::Vertical, Dock::Transitions] {
            if self.is_open(d) {
                want.push(d);
            }
        }
        want.sort();
        let floating = self
            .tree
            .iter_surfaces_indexed()
            .any(|(i, s)| !i.is_main() && s.iter_all_tabs().next().is_some());
        docks == want && !floating && self.tree.iter_leaves().count() == docks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tab strip's one geometry, so a later restyle cannot quietly give the header a second
    /// height, pad the title off the 12 pt inset, or reintroduce the crate's double separator.
    #[test]
    fn a_tab_title_that_does_not_fit_is_elided_not_clipped() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut got = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let title = ui.painter().layout_no_wrap(
                "Performance Monitor".into(),
                theme::font_ui(theme::TYPE_MICRO),
                egui::Color32::WHITE,
            );
            let (galley, elided) = fit_tab_title(ui.painter(), &title, 60.0);
            got = Some((galley.elided, galley.size().x, elided));
        });
        out.textures_delta.clear();
        let (laid_out_elided, width, elided) = got.expect("a painter pass");
        assert!(elided, "a 60 pt tab cannot hold the full title");
        assert!(laid_out_elided, "the galley carries the overflow character");
        assert!(width <= 61.0, "{width}");
    }

    #[test]
    fn the_tab_strip_keeps_its_one_geometry() {
        let s = style(&egui::Style::default());
        assert_eq!(s.tab_bar.height, theme::tab_height());
        // Equal shares: a title that changes length inside its share moves nothing next to it.
        assert!(s.tab_bar.fill_tab_bar);
        assert_eq!(s.tab.padding, theme::SPACE_M);
        assert_eq!(
            s.tab.minimum_width,
            Some(theme::SPACE_M * 2.0 + theme::icon_column())
        );
        // A header is not ruled off from its own dock: the hairlines are between docks.
        assert!(!s.tab.hline_below_active_tab_name);
        assert_eq!(s.tab_bar.hline_color, Color32::TRANSPARENT);
        // Every state's plate is the control radius, never the old per-shell one.
        assert_eq!(s.tab.active.corner_radius.nw, theme::radius_control() as u8);
        assert_eq!(
            s.tab.hovered.corner_radius.nw,
            theme::radius_control() as u8
        );
    }

    fn docks(l: &Layout) -> Vec<Dock> {
        let mut v: Vec<Dock> = l.tree.iter_all_tabs().map(|(_, d)| *d).collect();
        v.sort();
        v
    }

    #[test]
    fn presets_contain_expected_docks() {
        for p in PRESETS {
            let l = Layout::from_preset(p);
            let d = docks(&l);
            assert!(d.contains(&Dock::Preview), "{p:?}");
            assert!(
                d.contains(&Dock::Scenes) && d.contains(&Dock::Sources) && d.contains(&Dock::Mixer),
                "{p:?}"
            );
            // No duplicates.
            let mut u = d.clone();
            u.dedup();
            assert_eq!(u, d, "{p:?}");
        }
        assert!(docks(&Layout::from_preset(Preset::Analytics)).contains(&Dock::Performance));
        let vertical = docks(&Layout::from_preset(Preset::Vertical));
        for d in [Dock::Vertical, Dock::TikTok, Dock::TikTokChat] {
            assert!(vertical.contains(&d), "{d:?}");
        }
    }

    #[test]
    fn the_scrub_layout_keeps_narrow_docks_in_one_tab_strip() {
        let mut l = Layout::from_preset(Preset::Ferrous);
        l.replace_with(&[
            Dock::Scenes,
            Dock::Sources,
            Dock::Controls,
            Dock::Stats,
            Dock::Performance,
        ]);
        let scenes = l.find(Dock::Scenes).unwrap();
        let sources = l.find(Dock::Sources).unwrap();
        let controls = l.find(Dock::Controls).unwrap();
        assert_eq!(
            (scenes.surface, scenes.node),
            (sources.surface, sources.node)
        );
        assert_eq!(
            (scenes.surface, scenes.node),
            (controls.surface, controls.node)
        );
        let stats = l.find(Dock::Stats).unwrap();
        let perf = l.find(Dock::Performance).unwrap();
        assert_ne!(scenes.node, stats.node);
        assert_ne!(stats.node, perf.node);
    }

    #[test]
    fn layout_round_trips_through_settings() {
        let mut l = Layout::from_preset(Preset::Classic);
        l.float(Dock::Mixer, egui::pos2(50.0, 60.0));
        let mut ui = UiSettings::default();
        l.store(&mut ui);
        assert!(parse(ui.layout.as_deref().unwrap()).is_some());
        let back = Layout::load(&ui);
        assert_eq!(docks(&back), docks(&l));
        assert!(back.is_floating(Dock::Mixer));
        assert!(!back.is_floating(Dock::Scenes));
    }

    #[test]
    fn store_serialises_only_when_the_layout_changed() {
        let mut ui = UiSettings::default();
        let mut l = Layout::from_preset(Preset::Ferrous);
        l.store(&mut ui);
        let saved = ui.layout.clone().unwrap();
        assert_eq!(l.revision, l.stored_revision);
        // Nothing changed: no new serialisation, and the settings are untouched.
        l.store(&mut ui);
        assert_eq!(l.stored_revision, l.revision);
        assert_eq!(ui.layout.as_deref(), Some(saved.as_str()));
        // Closing an already closed dock isn't a change either.
        let revision = l.revision;
        l.close(Dock::Stats);
        assert_eq!(l.revision, revision);
        // Opening one is, and `store` picks it up.
        l.open(Dock::Stats);
        assert_ne!(l.revision, revision);
        l.store(&mut ui);
        assert_ne!(ui.layout.as_deref(), Some(saved.as_str()));
        // Settings handed back by another window are noticed even with no layout change.
        ui.layout = Some(String::new());
        l.store(&mut ui);
        assert_ne!(ui.layout.as_deref(), Some(""));
    }

    #[test]
    fn closing_and_reopening_returns_to_the_same_panel() {
        let mut l = Layout::from_preset(Preset::Ferrous);
        // Put Stats as a tab next to Sources, then close and reopen it.
        l.open(Dock::Stats);
        l.close(Dock::Stats);
        let src = l.find(Dock::Sources).unwrap();
        let leaf = l
            .tree
            .leaf_mut(egui_stack::NodePath {
                surface: src.surface,
                node: src.node,
            })
            .unwrap();
        leaf.append_tab(Dock::Stats);
        l.close(Dock::Stats);
        assert!(!l.is_open(Dock::Stats));
        l.open(Dock::Stats);
        let a = l.find(Dock::Stats).unwrap();
        let b = l.find(Dock::Sources).unwrap();
        assert_eq!((a.surface, a.node), (b.surface, b.node));
    }

    #[test]
    fn float_and_dock_back() {
        let mut l = Layout::from_preset(Preset::Ferrous);
        l.float(Dock::Controls, egui::pos2(10.0, 10.0));
        assert!(l.is_floating(Dock::Controls));
        assert_eq!(l.window_count(), 1);
        l.dock_back(Dock::Controls);
        assert!(l.is_open(Dock::Controls) && !l.is_floating(Dock::Controls));
        assert_eq!(l.window_count(), 0);
    }

    #[test]
    fn vertical_only_keeps_the_preview_closed() {
        let mut l = Layout::from_preset(Preset::Vertical);
        assert!(l.is_open(Dock::Vertical));
        l.close(Dock::Preview);
        l.ensure_preview();
        assert!(!l.is_open(Dock::Preview) && l.is_open(Dock::Vertical));
    }

    #[test]
    fn preview_cannot_be_closed_and_is_restored() {
        let mut l = Layout::from_preset(Preset::Ferrous);
        l.close(Dock::Preview);
        assert!(l.is_open(Dock::Preview));
        let p = l.find(Dock::Preview).unwrap();
        l.tree.remove_tab(p);
        l.ensure_preview();
        assert!(l.is_open(Dock::Preview));
    }

    #[test]
    fn legacy_dock_switches_are_honoured() {
        let mut ui = UiSettings::default();
        ui.docks.insert("mixer".into(), LegacyDockState::Hidden);
        ui.docks.insert("stats".into(), LegacyDockState::Docked);
        ui.docks
            .insert("controls".into(), LegacyDockState::Floating);
        let l = Layout::load(&ui);
        assert!(!l.is_open(Dock::Mixer));
        assert!(l.is_open(Dock::Stats));
        assert!(l.is_floating(Dock::Controls));
        assert!(!l.is_open(Dock::Vertical));
    }

    #[test]
    fn corrupt_layout_falls_back_to_default() {
        let ui = UiSettings {
            layout: Some("{not json".into()),
            ..Default::default()
        };
        let l = Layout::load(&ui);
        assert!(l.is_open(Dock::Preview) && l.is_open(Dock::Scenes));
    }

    #[test]
    fn properties_dock_closes_once_for_old_layouts_and_reopening_sticks() {
        // A layout saved before properties moved to the right-click menu.
        let mut ui = UiSettings::default();
        let mut old = Layout::from_preset(Preset::Ferrous);
        old.open(Dock::Properties);
        old.store(&mut ui);
        assert!(Layout::load(&ui).is_open(Dock::Properties));

        let mut l = Layout::load_migrated(&mut ui);
        assert!(
            !l.is_open(Dock::Properties),
            "closed by the one-time update"
        );
        assert_eq!(ui.layout_rev, 3);
        // The redesign's own one-time change: OBS's arrangement, with the old one kept by name.
        assert!(l.is_open(Dock::Transitions));
        assert!(ui.saved_layouts.contains_key(OLD_LAYOUT_NAME));
        assert!(
            !ui.simple_mode,
            "an existing, customised layout keeps the full interface"
        );

        // Re-opened by hand: stays open on the next load.
        l.open(Dock::Properties);
        l.store(&mut ui);
        assert!(Layout::load_migrated(&mut ui).is_open(Dock::Properties));
    }

    #[test]
    fn fresh_profiles_start_simple_and_modes_swap_layouts() {
        let mut ui = UiSettings::default();
        let mut l = Layout::load_migrated(&mut ui);
        assert!(ui.simple_mode && ui.layout_rev == 3);
        // Advanced: arrange something, go Simple and back; it comes back.
        l.set_simple(&mut ui, false);
        l.open(Dock::Stats);
        let advanced = serialize(&l.tree);
        l.set_simple(&mut ui, true);
        assert!(!l.is_open(Dock::Stats) && ui.advanced_layout.is_some());
        l.set_simple(&mut ui, false);
        assert!(l.is_open(Dock::Stats));
        // Loading merges nested splits of one direction, so compare the arrangement as loaded.
        let as_loaded = serialize(&parse(&advanced).expect("it was just saved"));
        assert_eq!(serialize(&l.tree), as_loaded);
        assert!(ui.advanced_layout.is_none());
    }

    #[test]
    fn garbage_layouts_fall_back_instead_of_crashing() {
        assert!(parse("").is_none() && parse("(((").is_none() && parse("{\"a\":1}").is_none());
        let mut ui = UiSettings {
            layout: Some("not a layout".into()),
            advanced_layout: Some("???".into()),
            simple_mode: true,
            layout_rev: 2,
            ..Default::default()
        };
        let l = Layout::load_migrated(&mut ui);
        assert!(l.is_open(Dock::Preview) && l.is_open(Dock::Scenes));
        // Leaving Simple mode with a damaged parked layout gives the default one.
        let mut l = l;
        l.set_simple(&mut ui, false);
        assert!(l.is_open(Dock::Preview) && l.is_open(Dock::Controls));
    }

    #[test]
    fn presets_leave_properties_to_the_right_click_menu() {
        for p in PRESETS {
            assert!(
                !Layout::from_preset(p).is_open(Dock::Properties),
                "{}",
                p.label()
            );
        }
    }

    // ------------------------------------------------- the small-window layout fit

    /// A minimal `TabViewer`: real tab bars and bodies, no engine.
    struct PlainDocks;

    impl egui_stack::TabViewer for PlainDocks {
        type Tab = Dock;

        fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
            egui::Id::new(("plain-dock", tab.id()))
        }

        fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
            tab.title().into()
        }

        fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
            ui.label(format!("{} body", tab.title()));
        }
    }

    /// Runs the dock area at the envelope the app gives it for a `width × height` window: the top
    /// bar (46), status bar (30) and the dock area's own 12 pt padding are reserved, as in `ui()`.
    /// Returns the last pass and the laid-out tree.
    fn dock_area_at(
        preset: Preset,
        width: f32,
        height: f32,
    ) -> (egui::FullOutput, DockState<Dock>, egui::Rect) {
        let ctx = egui::Context::default();
        let mut tree = preset.build();
        let dock_rect = egui::Rect::from_min_size(
            egui::pos2(theme::SPACE_M, theme::top_bar_height() + theme::SPACE_M),
            egui::vec2(
                width - 2.0 * theme::SPACE_M,
                height
                    - theme::top_bar_height()
                    - theme::status_bar_height()
                    - 2.0 * theme::SPACE_M,
            ),
        );
        let mut last = None;
        for _ in 0..3 {
            let style = style(&egui::Style::default());
            let mut viewer = PlainDocks;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, height),
                    )),
                    ..Default::default()
                },
                |ui| {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(dock_rect), |ui| {
                        egui_stack::DockArea::new(&mut tree)
                            .id(egui::Id::new(("dpi-layout", width as i32, height as i32)))
                            .style(style.clone())
                            .show_inside(ui, &mut viewer);
                    });
                },
            );
            out.textures_delta.clear();
            last = Some(out);
        }
        (last.expect("three passes"), tree, dock_rect)
    }

    /// At the three gate sizes the built-in layout keeps every side column at the width its fixed
    /// rows need (the sidebar's toolbar, the Controls stack, the mixer's strip), measured from the
    /// laid-out panes rather than the fractions. This is the case that forced the narrow preset:
    /// at 150 % on 1280 × 800 the window is 853 pt wide, and the Ferrous preset's 19 % left column
    /// (157 pt) is below the Sources toolbar's 188 pt.
    #[test]
    fn the_builtin_layout_keeps_each_pane_at_its_docks_minimum() {
        // Pane width minus the dock body's 2 × 12 pt padding and its 1 pt border on each side.
        let body = |w: f32| w - 2.0 * theme::SPACE_M - 2.0;
        for (width, height) in [(853.0, 501.0), (1024.0, 600.0), (1280.0, 800.0)] {
            let preset = if width < NARROW_LAYOUT_BELOW_W {
                Preset::Narrow
            } else {
                Preset::Ferrous
            };
            let (_, tree, _) = dock_area_at(preset, width, height);
            let pane = |dock: Dock| {
                let path = tree
                    .find_tab(&dock)
                    .unwrap_or_else(|| panic!("{dock:?} missing"));
                tree.leaf(path.node_path()).expect("a leaf").rect().width()
            };
            let sources = body(pane(Dock::Sources));
            let scenes = body(pane(Dock::Scenes));
            let controls = body(pane(Dock::Controls));
            let mixer = body(pane(Dock::Mixer));
            assert!(
                sources >= 6.0 * theme::CONTROL_HEIGHT_COMPACT + 5.0 * theme::SPACE_XS,
                "{width}: Sources body {sources} pt cannot hold its 6-button toolbar"
            );
            assert!(
                scenes >= 5.0 * theme::CONTROL_HEIGHT_COMPACT + 4.0 * theme::SPACE_XS,
                "{width}: Scenes body {scenes} pt cannot hold its 5-button toolbar"
            );
            assert!(controls >= 120.0, "{width}: Controls body {controls} pt");
            assert!(
                mixer >= crate::mixer::STRIP_MIN_W,
                "{width}: Mixer body {mixer} pt"
            );
            assert!(
                pane(Dock::Preview) >= 300.0,
                "{width}: the canvas is a sliver"
            );
        }
    }

    /// Every painted shape (tab strips, bodies, splitter grips) lies inside the dock area the app
    /// gives it at each gate size, and the area is inside the screen. A widget laid out past the
    /// window would show up as a shape whose rect leaves the envelope.
    #[test]
    fn the_builtin_layout_paints_inside_its_envelope_at_the_gate_sizes() {
        for (width, height) in [(853.0, 501.0), (1024.0, 600.0), (1280.0, 800.0)] {
            let preset = if width < NARROW_LAYOUT_BELOW_W {
                Preset::Narrow
            } else {
                Preset::Ferrous
            };
            let (out, _, dock_rect) = dock_area_at(preset, width, height);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            assert!(screen.contains_rect(dock_rect));
            for clipped in &out.shapes {
                let rect = clipped.shape.visual_bounding_rect();
                if !rect.is_finite() || rect.is_negative() {
                    continue;
                }
                assert!(
                    // A 1 pt separator is centred on the edge it draws.
                    dock_rect.expand(0.5).contains_rect(rect),
                    "{width}×{height}: {rect:?} is outside the layout envelope {dock_rect:?} \
                     (clip {:?})",
                    clipped.clip_rect
                );
            }
        }
    }

    /// The narrow preset's breakpoint: the normal one reaches the left column's minimum only with
    /// margin, and the narrow one holds it at the smallest supported window.
    #[test]
    fn the_narrow_preset_is_where_the_normal_one_stops_fitting() {
        let body = |w: f32| w - 2.0 * theme::SPACE_M;
        // The breakpoint leaves the normal left column its minimum plus the rounding margin.
        assert!(0.19 * body(NARROW_LAYOUT_BELOW_W) >= SIDE_COLUMN_MIN_W + 11.99);
        // The Ferrous preset's 19 % left column is what the narrow one replaces…
        assert!(0.19 * body(853.0) < SIDE_COLUMN_MIN_W);
        // …and the narrow fraction holds it, with the right column and a usable canvas left over.
        let left = NARROW_SIDE_FRAC * body(853.0);
        assert!(left >= SIDE_COLUMN_MIN_W, "{left}");
        let centre = body(853.0) - left;
        let right = centre * RIGHT_SIDE_FRAC;
        assert!(right >= CONTROLS_COLUMN_MIN_W, "{right}");
        assert!(right >= MIXER_COLUMN_MIN_W, "{right}");
        assert!(centre - right >= 300.0);
    }

    #[test]
    fn the_narrow_preset_is_the_same_arrangement_as_ferrous() {
        // The same docks but one: a narrow window has no room for the Scene Transitions tile, and
        // Studio Mode's button moves to Controls. A width reflow cannot lose anything else.
        let mut f = Layout::from_preset(Preset::Ferrous);
        let mut n = Layout::from_preset(Preset::Narrow);
        f.close(Dock::Vertical);
        f.close(Dock::Transitions);
        n.close(Dock::Vertical);
        assert_eq!(docks(&f), docks(&n));
        assert_eq!(f.tree.iter_leaves().count(), n.tree.iter_leaves().count());
    }
}
