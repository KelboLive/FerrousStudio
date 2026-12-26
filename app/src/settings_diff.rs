//! The pending-changes model behind Settings' summary bar.
//!
//! Settings is a draft: the dialog edits a [`Settings`] clone and the app applies it only when
//! Apply/OK is pressed (`SettingsWindow::show` returns `SettingsAction::Apply`, `app.rs` calls
//! `Engine::apply_settings` and writes the profile once). This module answers the operator's
//! question, "what will change if I press Apply?", by diffing a JSON snapshot taken when the dialog
//! opened against the live draft.
//!
//! It is pure: no egui, no engine, no file I/O. The tree is `serde_json::Value`, so a field added
//! to [`Settings`] later appears in the list without new code here; only the label table, the cost
//! table and the value rules below are hand-written, and every one has a readable fallback.
//!
//! Values are formatted as a person would say them: `4,500 kbps`, `60 fps`, `1920 × 1080 (1080p)`,
//! `CBR`, `On`, `Ctrl + F9`, `3 entries`. A key with no rule falls back to `key: value` rather than
//! guessing a unit.
//!
//! The cost table is derived from what `Engine::apply_settings` (and the two follow-ups in
//! `app.rs`) actually do, not from what a settings window usually does:
//!
//! * `video.renderer` rebuilds the device: the render thread is stopped, the compositor and every
//!   capture are rebuilt, and the apply is refused outright while an output is live;
//! * `video.fps`, the canvas size, `vertical`, Link frames and GPU priority are handed to the running
//!   loop and applied at its next frame boundary (R7f): nothing is stopped and the apply is not
//!   refused. Output size and zero-copy are next-start values (encoder cost), not loop state;
//! * a device-shape change under `audio.*` also recreates the audio engine and the Soundboard, and
//!   triggers the same compositor rebuild;
//! * stream/record encoder settings are snapshotted into `OutputConfig` when an output starts, so a
//!   running output keeps its encoder: the cost is "the next start", not a live recreation;
//! * `links.*` is applied to the running sender when only the JPEG quality or the audio on/off flag
//!   changed (receivers stay connected); every session fact (codec, size, fps, port, PIN, name,
//!   encoder source, target, track) stops and starts the sender, which reconnects its receivers;
//! * `remote.*` makes `app.rs::tick_remote` restart the obs-websocket server immediately;
//! * `video.gpu_preview` only changes the window's shared device at launch (`share_window_device`),
//!   so it needs an app restart even though the compositor is also rebuilt.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use ferrous_core::Settings;
use serde_json::Value;

/// Floats closer than this count as the same value: an f32 that round-trips through JSON, or a
/// slider that lands back on the value it started from, must not show as a change.
pub const EPSILON: f64 = 1e-6;

/// Longest free-text value shown in one row; long URLs and file-name patterns are cut with an
/// ellipsis. Paths are not cut (they show their last two parts instead).
const MAX_VALUE_CHARS: usize = 48;

/// The tab a change belongs to. Matches the dialog's tabs, not the JSON roots: `ui` is General,
/// `destinations` is Stream, `replay` is Recording, `links` is Ferrous Link, `remote` is Advanced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Stream,
    Recording,
    Video,
    Audio,
    Hotkeys,
    Link,
    Advanced,
    /// A root this build does not know (a field added later). Named from the root.
    Other(String),
}

impl Section {
    pub fn label(&self) -> &str {
        match self {
            Self::General => "General",
            Self::Stream => "Stream",
            Self::Recording => "Recording",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Hotkeys => "Hotkeys",
            Self::Link => "Ferrous Link",
            Self::Advanced => "Advanced",
            Self::Other(name) => name.as_str(),
        }
    }

    /// The key `SettingsWindow`'s tab enum uses, for a row click.
    pub fn tab_key(&self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Stream => "stream",
            Self::Recording => "recording",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Hotkeys => "hotkeys",
            Self::Link => "link",
            Self::Advanced => "advanced",
            Self::Other(_) => "general",
        }
    }

    /// Tab order, so the summary reads like the dialog.
    fn rank(&self) -> u8 {
        match self {
            Self::General => 0,
            Self::Stream => 1,
            Self::Recording => 2,
            Self::Video => 3,
            Self::Audio => 4,
            Self::Hotkeys => 5,
            Self::Link => 6,
            Self::Advanced => 7,
            Self::Other(_) => 8,
        }
    }

    fn from_root(root: &str) -> Self {
        match root {
            "ui" => Self::General,
            "stream" | "destinations" => Self::Stream,
            "record" | "replay" | "recording_presets" => Self::Recording,
            "video" | "cpu_mode" => Self::Video,
            "audio" | "soundboard" => Self::Audio,
            // The output mode is chosen on Stream and read by Recording, so its one row belongs
            // to the page that owns the control.
            "output" => Self::Stream,
            "hotkeys" => Self::Hotkeys,
            "links" => Self::Link,
            "remote" | "ffmpeg_path" => Self::Advanced,
            "" => Self::Other("Settings".into()),
            other => Self::Other(humanise_segment(other)),
        }
    }
}

/// What applying a change costs, beyond writing the value. `interrupts` says whether it stops or
/// restarts something; a change that is applied in place still carries a [`Cost`] so the row can say
/// what will happen, but it is not counted as a side effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    /// `Engine::apply_settings` stops and respawns the render thread (`video.renderer`).
    Compositor,
    /// The running render loop takes the change at its next frame (`video.fps`, canvas, vertical).
    VideoInPlace,
    /// The next stream/recording start builds a new FFmpeg or NVENC encoder.
    Encoder,
    /// `AudioEngine::start` runs again (all devices reopen) and the Soundboard is rebuilt.
    AudioDevices,
    /// `sync_links` stops and starts the Ferrous Link sender: its receivers reconnect.
    Links,
    /// `LinkSender::apply` takes it on the running sender: receivers stay connected.
    LinkHot,
    /// The obs-websocket server is stopped and started again.
    Remote,
    /// The window's shared GPU device is only chosen at launch.
    Restart,
}

impl Cost {
    /// Whether applying the change stops or restarts something (the "side effects" the header
    /// counts and the warn chip marks). The two in-place costs answer `false`: they are shown so the
    /// operator knows the change lands immediately, not to warn them off.
    pub fn interrupts(self) -> bool {
        !matches!(self, Self::VideoInPlace | Self::LinkHot)
    }

    /// One-line text for the row.
    pub fn label(self) -> &'static str {
        match self {
            Self::Compositor => "re-initialises the compositor",
            Self::VideoInPlace => "applies at the next frame",
            Self::Encoder => "recreates the encoder on the next start",
            Self::AudioDevices => "reopens the audio devices",
            Self::Links => "restarts Ferrous Link outputs",
            Self::LinkHot => "applies to the live sender",
            Self::Remote => "restarts remote control",
            Self::Restart => "takes effect after a restart",
        }
    }

    /// The hover text: what will actually happen, and what the operator can do about it.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Compositor => {
                "The engine stops the render thread, rebuilds the compositor and restarts every \
                 source's capture. Apply is refused while streaming or recording is live: stop them \
                 first."
            }
            Self::VideoInPlace => {
                "The running render loop takes the new frame rate or canvas at its next frame \
                 boundary. A stream or recording keeps running: nothing is stopped and Apply is not \
                 refused. A live preview ring or an in-process encoder can hold the change until it \
                 releases the old surfaces, and turning GPU scheduling priority off takes effect at \
                 the next launch."
            }
            Self::Encoder => {
                "A stream or recording that is already running keeps the encoder it started with; \
                 the next start uses this value. Nothing is interrupted now."
            }
            Self::AudioDevices => {
                "Desktop, microphone, monitoring and extra channels are reopened, which can drop a \
                 moment of sound, and the compositor is rebuilt. Apply is refused while streaming \
                 or recording is live: stop them first."
            }
            Self::Links => {
                "The Link sender is stopped and started again on the new settings, so its receivers \
                 reconnect. A codec, size, frame rate, port, PIN, name, encoder source, target or \
                 track change is one of these. A live stream or recording is not touched."
            }
            Self::LinkHot => {
                "JPEG quality and the audio on/off flag are applied to the running Ferrous Link \
                 sender; its receivers stay connected. A live stream or recording is not touched."
            }
            Self::Remote => {
                "The obs-websocket server restarts; connected remote clients (Stream Deck, Touch \
                 Portal, Streamer.bot) disconnect and reconnect."
            }
            Self::Restart => {
                "The window either shares its GPU device with the compositor or does not, and that \
                 is decided when the app starts. The change also rebuilds the compositor, so Apply \
                 is refused while streaming or recording is live: stop them first, then restart \
                 the app."
            }
        }
    }
}

/// One side of a row: the value as it reads, plus what the panel needs to draw it nicely.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldValue {
    /// The whole value, e.g. `4,500 kbps`, `1920 × 1080 (1080p)`, `CBR`, `On`.
    pub text: String,
    /// The trailing unit, kept separate so the pill can draw it a weight smaller.
    pub unit: Option<String>,
    /// A subtle aside, e.g. `back to default`. Only the new value carries one.
    pub hint: Option<String>,
    /// Hover text: the full path for a path value, or the names behind a list count.
    pub detail: Option<String>,
    /// Hotkey keycaps, e.g. `["Ctrl", "F9"]`. `text` is the same chord as one string.
    pub keys: Option<Vec<String>>,
}

impl std::fmt::Display for FieldValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

fn plain(text: impl Into<String>) -> FieldValue {
    FieldValue {
        text: text.into(),
        ..FieldValue::default()
    }
}

fn with_unit(text: String, unit: &str) -> FieldValue {
    FieldValue {
        text,
        unit: Some(unit.to_string()),
        ..FieldValue::default()
    }
}

/// One row: a leaf (or a resolution pair, or a list whose members changed) that differs from the
/// snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub section: Section,
    /// JSON path into the settings document, e.g. `stream.encoder.preset`. Array indices are
    /// 0-based here (they address the document); labels show 1-based `#n`.
    pub key_path: String,
    /// Human label: from the label table, else derived from the path.
    pub label: String,
    /// The value when the dialog opened.
    pub before: FieldValue,
    /// The value in the draft now.
    pub after: FieldValue,
    pub cost: Option<Cost>,
    /// What a list row added or removed, e.g. `added F9 (Start/Stop Recording)`.
    pub note: Option<String>,
    /// Every leaf this row restores: two paths for a resolution pair, one otherwise.
    pub paths: Vec<String>,
}

/// The settings document as it was when the dialog opened.
///
/// Kept for as long as the dialog stays open: tab switches do not touch it, closing the dialog or
/// applying drops it, and `open_with` captures a fresh one, so reopening after a real change shows
/// nothing.
#[derive(Clone, Debug)]
pub struct Baseline {
    /// A serial, so a cached diff can tell "the same baseline" from a re-captured one without
    /// comparing the whole document.
    id: u64,
    value: Value,
    settings: Settings,
}

static BASELINE_IDS: AtomicU64 = AtomicU64::new(1);

impl Baseline {
    pub fn capture(settings: &Settings) -> Self {
        Self {
            id: BASELINE_IDS.fetch_add(1, Ordering::Relaxed),
            value: serde_json::to_value(settings).unwrap_or(Value::Null),
            settings: settings.clone(),
        }
    }

    /// Identifies this snapshot; a new capture gets a new id.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn value(&self) -> &Value {
        &self.value
    }

    /// The snapshot as typed settings (used by Revert all).
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn value_at(&self, path: &str) -> Option<&Value> {
        value_at(&self.value, path)
    }
}

/// Diffs the snapshot against the live draft.
pub fn diff(baseline: &Baseline, live: &Settings) -> Vec<Change> {
    if !baseline.value().is_object() {
        return Vec::new();
    }
    // The schema-default document is process-wide and immutable: serialize it once, not on every
    // pass (the window diffs while open, and this was two whole-document serializations per frame).
    static DEFAULTS: OnceLock<Option<Value>> = OnceLock::new();
    let defaults = DEFAULTS.get_or_init(|| serde_json::to_value(Settings::default()).ok());
    match serde_json::to_value(live) {
        Ok(live) => diff_with(
            baseline.value(),
            &live,
            defaults.as_ref().filter(|d| d.is_object()),
        ),
        Err(_) => Vec::new(),
    }
}

/// A diff that is only recomputed when the draft or the baseline actually moved.
///
/// `SettingsWindow::show` used to serialize and diff the whole document every visible frame. The
/// draft is a typed `Settings` (PartialEq), so the unchanged case is a structural compare; only a
/// touched widget (or a fresh baseline) pays the serialization + tree walk. `take` moves the cached
/// list out for the frame and `restore` puts it back, so an idle frame allocates nothing.
#[derive(Default)]
pub struct CachedDiff {
    baseline_id: Option<u64>,
    diffed: Option<Settings>,
    changes: Vec<Change>,
    #[cfg(test)]
    rebuilds: u64,
}

impl CachedDiff {
    /// The pending changes for this frame; recomputed only when `live` or the baseline changed.
    pub fn take(&mut self, baseline: &Baseline, live: &Settings) -> Vec<Change> {
        if self.baseline_id != Some(baseline.id()) || self.diffed.as_ref() != Some(live) {
            self.changes = diff(baseline, live);
            self.diffed = Some(live.clone());
            self.baseline_id = Some(baseline.id());
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        std::mem::take(&mut self.changes)
    }

    /// Puts the frame's list back after the caller is done with it (no clone on the common path).
    pub fn restore(&mut self, changes: Vec<Change>) {
        self.changes = changes;
    }

    #[cfg(test)]
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds
    }
}

/// Diffs two documents. Used by the tests to exercise the epsilon, ordered-array, set, label and
/// cost rules without building a `Settings`.
#[allow(dead_code)] // the panel consumes `diff`, which is this with the schema defaults added
pub fn diff_values(baseline: &Value, live: &Value) -> Vec<Change> {
    diff_with(baseline, live, None)
}

fn diff_with(baseline: &Value, live: &Value, defaults: Option<&Value>) -> Vec<Change> {
    let mut out = Vec::new();
    walk(baseline, live, defaults, &mut Vec::new(), &mut out);
    label_hotkey_rows(&mut out, baseline, live);
    out.sort_by(|a, b| {
        a.section
            .rank()
            .cmp(&b.section.rank())
            .then_with(|| a.key_path.cmp(&b.key_path))
    });
    out
}

/// A hotkey row is named by its action, not by its array index: a keys change at `hotkeys.2.keys`
/// reads `Start/Stop Recording`, so the pending row is
/// `Hotkeys · Start/Stop Recording · Ctrl + F9 → F9`.
fn label_hotkey_rows(changes: &mut [Change], baseline: &Value, live: &Value) {
    for change in changes {
        let segments = split_path(&change.key_path);
        if segments.len() != 3 || segments[0] != "hotkeys" || segments[2] != "keys" {
            continue;
        }
        let Ok(index) = segments[1].parse::<usize>() else {
            continue;
        };
        let path = format!("hotkeys.{index}.action");
        let action = value_at(live, &path)
            .and_then(Value::as_str)
            .or_else(|| value_at(baseline, &path).and_then(Value::as_str));
        if let Some(action) = action {
            change.label = hotkey_action_label(action);
        }
    }
}

/// Total plus per-section counts, in tab order. `Display` gives the bar's text:
/// `5 changes · Video (2) · Audio (1) · Output (2)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub total: usize,
    pub sections: Vec<(Section, usize)>,
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} change{}",
            self.total,
            if self.total == 1 { "" } else { "s" }
        )?;
        for (section, count) in &self.sections {
            write!(f, " · {} ({count})", section.label())?;
        }
        Ok(())
    }
}

pub fn summary(changes: &[Change]) -> Summary {
    let mut sections: Vec<(Section, usize)> = Vec::new();
    for change in changes {
        match sections.iter_mut().find(|(s, _)| *s == change.section) {
            Some((_, count)) => *count += 1,
            None => sections.push((change.section.clone(), 1)),
        }
    }
    sections.sort_by_key(|(section, _)| section.rank());
    Summary {
        total: changes.len(),
        sections,
    }
}

/// The rows that are not free, in the same order.
pub fn expensive(changes: &[Change]) -> Vec<&Change> {
    changes
        .iter()
        .filter(|c| c.cost.is_some_and(Cost::interrupts))
        .collect()
}

/// Rows grouped by section, in tab order, each with its index in `changes` (for revert).
pub fn grouped(changes: &[Change]) -> Vec<(Section, Vec<(usize, &Change)>)> {
    let mut out: Vec<(Section, Vec<(usize, &Change)>)> = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        match out.iter_mut().find(|(s, _)| s == &change.section) {
            Some((_, rows)) => rows.push((index, change)),
            None => out.push((change.section.clone(), vec![(index, change)])),
        }
    }
    out.sort_by_key(|(section, _)| section.rank());
    out
}

/// Restores one path from the snapshot. Returns false when the path cannot be put back (the
/// draft no longer has the shape the snapshot had).
#[allow(dead_code)] // kept for single-leaf reverts; the panel uses `revert_change`
pub fn revert_one(draft: &mut Settings, baseline: &Baseline, path: &str) -> bool {
    let Ok(mut tree) = serde_json::to_value(&*draft) else {
        return false;
    };
    let applied = match baseline.value_at(path) {
        Some(old) => set_at(&mut tree, path, old.clone()),
        // A key the draft gained since the snapshot: put the document back by removing it.
        None => remove_at(&mut tree, path),
    };
    applied && apply_tree(draft, &tree)
}

/// Restores every leaf a row covers (a resolution pair is two leaves).
pub fn revert_change(draft: &mut Settings, baseline: &Baseline, change: &Change) -> bool {
    let Ok(mut tree) = serde_json::to_value(&*draft) else {
        return false;
    };
    for path in &change.paths {
        let applied = match baseline.value_at(path) {
            Some(old) => set_at(&mut tree, path, old.clone()),
            None => remove_at(&mut tree, path),
        };
        if !applied {
            return false;
        }
    }
    apply_tree(draft, &tree)
}

/// Restores the whole document, byte for byte.
pub fn revert_all(draft: &mut Settings, baseline: &Baseline) -> bool {
    // The snapshot's typed settings are exactly what a saved profile would rebuild, including the
    // `#[serde(skip)]` runtime fields.
    *draft = baseline.settings().clone();
    true
}

/// The cost of changing `path`, if any. Public for the tests and for the documentation table.
#[allow(dead_code)] // the panel reads `Change::cost`; tests and the docs table use this directly
pub fn cost_for(path: &str) -> Option<Cost> {
    cost_for_segments(&split_path(path))
}

// ---------------------------------------------------------------------------------------------
// Walking

fn walk(
    base: &Value,
    live: &Value,
    defaults: Option<&Value>,
    path: &mut Vec<String>,
    out: &mut Vec<Change>,
) {
    if values_equal(path, base, live) {
        return;
    }
    match (base, live) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort_unstable();
            keys.dedup();
            let mut consumed: Vec<String> = Vec::new();
            for key in keys {
                if consumed.iter().any(|c| c == key) {
                    continue;
                }
                // Resolution pairs: `base_width`/`base_height`, a destination's output, a Link's
                // size. One row, because "1920 × 1080 → 2560 × 1440" is what the operator reads.
                if let Some((width_key, height_key)) = width_pair(key) {
                    let values = (
                        a.get(&width_key),
                        a.get(&height_key),
                        b.get(&width_key),
                        b.get(&height_key),
                    );
                    if let (Some(bw), Some(bh), Some(lw), Some(lh)) = values {
                        if let (Some(before), Some(after)) =
                            (resolution(bw, bh), resolution(lw, lh))
                        {
                            if before != after {
                                path.push(width_key.clone());
                                let width_path = join_path(path);
                                path.pop();
                                path.push(height_key.clone());
                                let height_path = join_path(path);
                                path.pop();
                                build_resolution(
                                    &width_path,
                                    &height_path,
                                    before,
                                    after,
                                    defaults,
                                    out,
                                );
                                consumed.push(width_key);
                                consumed.push(height_key);
                                continue;
                            }
                        }
                    }
                }
                path.push(key.clone());
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => walk(x, y, defaults, path, out),
                    (Some(x), None) => {
                        let paths = vec![join_path(path)];
                        build_change(&paths, Some(x), None, defaults, None, out);
                    }
                    (None, Some(y)) => {
                        let paths = vec![join_path(path)];
                        build_change(&paths, None, Some(y), defaults, None, out);
                    }
                    (None, None) => {}
                }
                path.pop();
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if is_set_path(path) || a.len() != b.len() {
                // One row for the list: element-by-index rows after an insertion or removal
                // would report every later element as changed (and could not be reverted one
                // by one anyway).
                let note = list_note(a, b);
                let paths = vec![join_path(path)];
                build_change(&paths, Some(base), Some(live), defaults, note, out);
            } else {
                for (index, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    path.push(index.to_string());
                    walk(x, y, defaults, path, out);
                    path.pop();
                }
            }
        }
        _ => {
            let paths = vec![join_path(path)];
            build_change(&paths, Some(base), Some(live), defaults, None, out);
        }
    }
}

/// If `key` is one side of a `*_width`/`*_height` pair, returns `(width_key, height_key)`.
fn width_pair(key: &str) -> Option<(String, String)> {
    if let Some(stem) = key.strip_suffix("_width") {
        return Some((key.to_string(), format!("{stem}_height")));
    }
    if let Some(stem) = key.strip_suffix("_height") {
        return Some((format!("{stem}_width"), key.to_string()));
    }
    None
}

fn resolution(base: &Value, other: &Value) -> Option<(u64, u64)> {
    match (base, other) {
        (Value::Number(w), Value::Number(h)) => Some((w.as_u64()?, h.as_u64()?)),
        _ => None,
    }
}

fn build_change(
    paths: &[String],
    before: Option<&Value>,
    after: Option<&Value>,
    defaults: Option<&Value>,
    note: Option<String>,
    out: &mut Vec<Change>,
) {
    let primary = paths
        .first()
        .cloned()
        .unwrap_or_else(|| "settings".to_string());
    let mut after_value = value_parts(&primary, after);
    if back_to_default(
        std::slice::from_ref(&primary),
        &[before],
        &[after],
        defaults,
    ) {
        after_value.hint = Some("back to default".to_string());
    }

    let segments = split_path(&primary);
    out.push(Change {
        section: Section::from_root(segments.first().map(String::as_str).unwrap_or("")),
        key_path: primary.clone(),
        label: label_for(&segments),
        before: value_parts(&primary, before),
        after: after_value,
        cost: cost_for_change(&segments, before, after),
        note,
        paths: paths.to_vec(),
    });
}

fn build_resolution(
    width_path: &str,
    height_path: &str,
    before: (u64, u64),
    after: (u64, u64),
    defaults: Option<&Value>,
    out: &mut Vec<Change>,
) {
    let mut after_value = plain(resolution_text(after.0, after.1));
    if back_to_default(
        &[width_path.to_string(), height_path.to_string()],
        &[Some(&Value::from(before.0)), Some(&Value::from(before.1))],
        &[Some(&Value::from(after.0)), Some(&Value::from(after.1))],
        defaults,
    ) {
        after_value.hint = Some("back to default".to_string());
    }
    let segments = split_path(width_path);
    out.push(Change {
        section: Section::from_root(segments.first().map(String::as_str).unwrap_or("")),
        key_path: width_path.to_string(),
        label: pair_label(&segments),
        before: plain(resolution_text(before.0, before.1)),
        after: after_value,
        cost: cost_for_segments(&segments),
        note: None,
        paths: vec![width_path.to_string(), height_path.to_string()],
    });
}

/// True when every new value equals the schema default and at least one old value did not.
fn back_to_default(
    paths: &[String],
    before: &[Option<&Value>],
    after: &[Option<&Value>],
    defaults: Option<&Value>,
) -> bool {
    let Some(defaults) = defaults else {
        return false;
    };
    let mut before_changed = false;
    for (index, path) in paths.iter().enumerate() {
        let Some(default) = value_at(defaults, path) else {
            return false;
        };
        let Some(after) = after.get(index).and_then(|v| *v) else {
            return false;
        };
        if !same_leaf(default, after) {
            return false;
        }
        if let Some(before) = before.get(index).and_then(|v| *v) {
            if !same_leaf(before, default) {
                before_changed = true;
            }
        } else {
            before_changed = true;
        }
    }
    before_changed
}

fn same_leaf(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => numbers_equal(x, y),
        _ => a == b,
    }
}

fn values_equal(path: &[String], a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => numbers_equal(x, y),
        // Ordered lists compare element by element; the three Vecs that are really sets compare
        // as multisets, so a pure reorder is not a change.
        (Value::Array(x), Value::Array(y)) if is_set_path(path) => multiset_equal(x, y),
        _ => a == b,
    }
}

fn numbers_equal(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    if a == b {
        return true;
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() <= EPSILON,
        _ => false,
    }
}

fn multiset_equal(a: &[Value], b: &[Value]) -> bool {
    let mut a: Vec<String> = a.iter().map(value_key).collect();
    let mut b: Vec<String> = b.iter().map(value_key).collect();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

fn value_key(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Paths

/// Splits `a.b.0.c` on dots. A backslash escapes a literal dot, so a layout name that contains a
/// dot (`ui.saved_layouts.My\.Layout`) stays one segment. Array indices stay decimal strings.
fn split_path(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for c in path.chars() {
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '.' {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    out.push(current);
    out
}

fn join_path(segments: &[String]) -> String {
    let mut out = String::new();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            out.push('.');
        }
        for c in segment.chars() {
            if c == '\\' || c == '.' {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

fn value_at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = root;
    for segment in split_path(path) {
        current = match current {
            Value::Object(map) => map.get(&segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn set_at(root: &mut Value, path: &str, new: Value) -> bool {
    let segments = split_path(path);
    let Some((last, parents)) = segments.split_last() else {
        return false;
    };
    let mut current = root;
    for segment in parents {
        current = match current {
            Value::Object(map) => match map.get_mut(segment) {
                Some(value) => value,
                None => return false,
            },
            Value::Array(items) => {
                match segment
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| items.get_mut(index))
                {
                    Some(value) => value,
                    None => return false,
                }
            }
            _ => return false,
        };
    }
    match current {
        Value::Object(map) => {
            map.insert(last.clone(), new);
            true
        }
        Value::Array(items) => match last.parse::<usize>() {
            Ok(index) if index < items.len() => {
                items[index] = new;
                true
            }
            Ok(index) if index == items.len() => {
                items.push(new);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

fn remove_at(root: &mut Value, path: &str) -> bool {
    let segments = split_path(path);
    let Some((last, parents)) = segments.split_last() else {
        return false;
    };
    let mut current = root;
    for segment in parents {
        current = match current {
            Value::Object(map) => match map.get_mut(segment) {
                Some(value) => value,
                None => return false,
            },
            Value::Array(items) => {
                match segment
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| items.get_mut(index))
                {
                    Some(value) => value,
                    None => return false,
                }
            }
            _ => return false,
        };
    }
    match current {
        Value::Object(map) => map.remove(last).is_some(),
        Value::Array(items) => match last.parse::<usize>() {
            Ok(index) if index < items.len() => {
                items.remove(index);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

fn apply_tree(draft: &mut Settings, tree: &Value) -> bool {
    let Ok(mut next) = serde_json::from_value::<Settings>(tree.clone()) else {
        return false;
    };
    // `#[serde(skip)]` fields are not in the tree at all; keep the draft's runtime values.
    next.video.conversion = draft.video.conversion;
    next.ui.reduce_motion = draft.ui.reduce_motion;
    *draft = next;
    true
}

// ---------------------------------------------------------------------------------------------
// Labels

/// The fields worth naming. Everything else gets the readable path fallback
/// (`video.base_width` → "Video · Base width"), which is why a new field needs no code here.
const LABELS: &[(&str, &str)] = &[
    ("audio.desktop_device", "Desktop audio device"),
    ("audio.desktop_delay_ms", "Desktop sync offset"),
    ("audio.desktop_enabled", "Desktop audio"),
    ("audio.desktop_filters", "Desktop filters"),
    ("audio.desktop_monitor", "Desktop monitoring"),
    ("audio.desktop_muted", "Desktop muted"),
    ("audio.desktop_name", "Desktop channel name"),
    ("audio.desktop_tracks", "Desktop tracks"),
    ("audio.desktop_volume", "Desktop volume"),
    ("audio.mic_delay_ms", "Mic sync offset"),
    ("audio.mic_device", "Microphone device"),
    ("audio.mic_enabled", "Microphone"),
    ("audio.mic_filters", "Mic filters"),
    ("audio.mic_monitor", "Mic monitoring"),
    ("audio.mic_muted", "Mic muted"),
    ("audio.mic_name", "Mic channel name"),
    ("audio.mic_tracks", "Mic tracks"),
    ("audio.mic_volume", "Mic volume"),
    ("audio.monitor_device", "Monitoring device"),
    ("cpu_mode", "CPU placement"),
    ("destinations", "Stream destinations"),
    ("ffmpeg_path", "FFmpeg path"),
    ("hotkeys", "Hotkeys"),
    ("links", "Ferrous Link outputs"),
    ("output", "Output mode"),
    ("record.audio_bitrate_kbps", "Recording audio bitrate"),
    ("record.audio_codec", "Recording audio codec"),
    ("record.audio_tracks", "Recording audio tracks"),
    ("record.encoder.b_frames", "Recording B-frames"),
    ("record.encoder.bitrate_kbps", "Recording bitrate"),
    (
        "record.encoder.custom_args",
        "Recording custom FFmpeg arguments",
    ),
    ("record.encoder.effort", "Recording encoder effort"),
    ("record.encoder.encoder", "Recording encoder"),
    (
        "record.encoder.keyframe_interval_secs",
        "Recording keyframe interval",
    ),
    ("record.encoder.preset", "Recording preset"),
    ("record.encoder.quality", "Recording quality"),
    ("record.encoder.rate_control", "Recording rate control"),
    ("record.filename_format", "File name format"),
    ("record.folder", "Recording folder"),
    ("record.format", "Recording format"),
    ("record.join_recovered_segments", "Join recovered segments"),
    ("record.output_size", "Recording size"),
    ("record.same_as_stream", "Use the streaming encoder"),
    ("record.vertical_too", "Also record the vertical canvas"),
    ("recording_presets", "Recording presets"),
    ("remote.allow_network", "Remote network access"),
    ("remote.enabled", "Remote control"),
    ("remote.password", "Remote password"),
    ("remote.port", "Remote port"),
    ("replay.format", "Replay clip format"),
    ("replay.seconds", "Replay buffer length"),
    ("replay.vertical_too", "Also save vertical clips"),
    (
        "replay.with_stream",
        "Start the replay buffer with the stream",
    ),
    (
        "replay.keep_after_stream",
        "Keep the replay buffer after the stream",
    ),
    ("soundboard.duck_channels", "Soundboard ducked channels"),
    ("soundboard.duck_db", "Soundboard ducking"),
    ("soundboard.pads", "Soundboard pads"),
    ("stream.audio_bitrate_kbps", "Stream audio bitrate"),
    ("stream.audio_track", "Stream audio track"),
    ("stream.encoder.b_frames", "Stream B-frames"),
    ("stream.encoder.bitrate_kbps", "Stream bitrate"),
    (
        "stream.encoder.custom_args",
        "Stream custom FFmpeg arguments",
    ),
    ("stream.encoder.effort", "Stream encoder effort"),
    ("stream.encoder.encoder", "Stream encoder"),
    (
        "stream.encoder.keyframe_interval_secs",
        "Stream keyframe interval",
    ),
    ("stream.encoder.preset", "Stream preset"),
    ("stream.encoder.quality", "Stream quality"),
    ("stream.encoder.rate_control", "Stream rate control"),
    ("stream.key", "Stream key"),
    ("stream.server", "Stream server"),
    ("stream.service", "Stream service"),
    ("ui.check_updates", "Check for updates"),
    ("ui.eric_animated", "Animate Eric"),
    ("ui.eric_dismissed", "Eric's warnings and tips"),
    ("ui.eric_quips", "Eric's quips"),
    ("ui.glass", "Panel style"),
    ("ui.high_contrast", "High-contrast colours"),
    ("ui.max_fps", "Window frame rate"),
    ("ui.meter_patterns", "Colour-blind-friendly meters"),
    ("ui.animations", "Animations"),
    ("ui.one_bar", "One top bar"),
    ("ui.preflight", "Pre-flight checks"),
    ("ui.confirm_stop", "Ask before stopping a stream"),
    ("ui.theme", "Interface style"),
    ("ui.ui_scale", "Interface size"),
    ("video.base_width", "Canvas resolution"),
    ("video.fps", "Frame rate"),
    ("video.gpu_link_frames", "Link pictures on the GPU"),
    ("video.gpu_preview", "GPU preview"),
    ("video.gpu_priority", "GPU priority"),
    ("video.output_width", "Output resolution"),
    ("video.renderer", "Compositor"),
    ("video.vertical", "Vertical canvas"),
    ("video.zero_copy_encoding", "Zero-copy encoding"),
];

fn label_for(path: &[String]) -> String {
    let joined = join_path(path);
    if let Some((_, label)) = LABELS.iter().find(|(known, _)| *known == joined) {
        return (*label).to_string();
    }
    let Some((root, rest)) = path.split_first() else {
        return "Settings".to_string();
    };
    let section = Section::from_root(root);
    if rest.is_empty() {
        return section.label().to_string();
    }
    let parts: Vec<String> = rest.iter().map(|s| humanise_segment(s)).collect();
    format!("{} · {}", section.label(), parts.join(" · "))
}

/// A resolution pair's label. `video.base_width` and friends have explicit names above; a Link's
/// dynamic pair falls back to "Ferrous Link · #1 · Size".
fn pair_label(path: &[String]) -> String {
    let label = label_for(path);
    if let Some(stem) = label.strip_suffix(" width") {
        format!("{stem} size")
    } else if let Some(stem) = label.strip_suffix(" Width") {
        format!("{stem} size")
    } else {
        label
    }
}

fn humanise_segment(segment: &str) -> String {
    if let Ok(index) = segment.parse::<usize>() {
        return format!("#{}", index + 1);
    }
    let words = segment.replace(['_', '-'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => words,
    }
}

/// A snake_case tag as a sentence word: `noise_gate` → "Noise gate".
fn humanise_tag(tag: &str) -> String {
    humanise_segment(tag)
}

// ---------------------------------------------------------------------------------------------
// Search index

/// One searchable setting. Built from [`LABELS`] (so a new label is searchable without new code)
/// plus any default-settings leaf the table does not name (reachable by its key path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub key_path: String,
    pub label: String,
    pub section: Section,
    /// Every JSON path this field covers: a resolution pair has its width and height.
    pub paths: Vec<String>,
    /// Value synonyms: enum labels, encoder names, standard resolutions. This is what makes
    /// `nvenc`, `x264`, `mkv` and `1440p` find the right fields.
    pub keywords: Vec<String>,
}

impl Field {
    /// `"Stream bitrate"` in Stream reads `"Bitrate"`, so a result row is
    /// `Stream · Bitrate` instead of `Stream · Stream bitrate`.
    pub fn short_label(&self) -> String {
        let section = self.section.label();
        if let Some(rest) = self.label.strip_prefix(section) {
            let rest = rest.trim_start_matches([' ', '·', '-']).trim();
            if !rest.is_empty() {
                return capitalise(rest);
            }
        }
        self.label.clone()
    }
}

/// The index every Settings search uses. Built once; `OnceLock` keeps the static lifetime.
pub fn index() -> &'static [Field] {
    static INDEX: std::sync::OnceLock<Vec<Field>> = std::sync::OnceLock::new();
    INDEX.get_or_init(build_index)
}

fn build_index() -> Vec<Field> {
    let mut fields: Vec<Field> = LABELS
        .iter()
        .map(|(path, label)| {
            let segments = split_path(path);
            Field {
                key_path: (*path).to_string(),
                label: (*label).to_string(),
                section: Section::from_root(segments.first().map(String::as_str).unwrap_or("")),
                paths: field_paths(path),
                keywords: keywords_for(path),
            }
        })
        .collect();

    // Unlabelled fields: still searchable by their key path (and by the readable fallback label).
    let defaults = serde_json::to_value(Settings::default()).unwrap_or(Value::Null);
    let mut leaves = Vec::new();
    collect_leaves(&defaults, &mut Vec::new(), &mut leaves);
    for path in leaves {
        if fields
            .iter()
            .any(|field| field.paths.iter().any(|known| known == &path))
        {
            continue;
        }
        let segments = split_path(&path);
        fields.push(Field {
            key_path: path.clone(),
            label: label_for(&segments),
            section: Section::from_root(segments.first().map(String::as_str).unwrap_or("")),
            paths: field_paths(&path),
            keywords: keywords_for(&path),
        });
    }
    fields
}

/// `video.base_width` also covers `video.base_height`: one row, one search result.
fn field_paths(path: &str) -> Vec<String> {
    let mut paths = vec![path.to_string()];
    let mut segments = split_path(path);
    if let Some(last) = segments.last().cloned() {
        if let Some(stem) = last.strip_suffix("_width") {
            segments.pop();
            segments.push(format!("{stem}_height"));
            paths.push(join_path(&segments));
        }
    }
    paths
}

fn collect_leaves(value: &Value, path: &mut Vec<String>, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                path.push(key.clone());
                collect_leaves(child, path, out);
                path.pop();
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, child) in items.iter().enumerate() {
                path.push(index.to_string());
                collect_leaves(child, path, out);
                path.pop();
            }
        }
        Value::Array(_) => {}
        _ => out.push(join_path(path)),
    }
}

/// A result row's value, formatted with the panel's formatter. A resolution pair shows the pair,
/// not just its width.
pub fn field_value(field: &Field, settings: &Value) -> String {
    if field.paths.len() >= 2 {
        let width = value_at(settings, &field.paths[0]).and_then(Value::as_u64);
        let height = value_at(settings, &field.paths[1]).and_then(Value::as_u64);
        if let (Some(width), Some(height)) = (width, height) {
            return resolution_text(width, height);
        }
    }
    match value_at(settings, &field.key_path) {
        Some(value) => format_value(&field.key_path, value),
        None => "not set".to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit<'a> {
    pub field: &'a Field,
    /// The current value in the draft, already formatted.
    pub value: String,
    /// Ranking bucket: 0 exact label, 1 label prefix, 2 word prefix, 3 label substring,
    /// 4 section, 5 value synonym, 6 key path.
    pub score: u8,
}

#[derive(Clone, Debug)]
pub struct SearchResults<'a> {
    pub hits: Vec<Hit<'a>>,
    /// The closest label when nothing matched and the edit distance is small.
    pub suggestion: Option<&'a Field>,
}

/// Case- and accent-insensitive search over the index, formatting each hit's current value.
///
/// Ranking, best first: label equals the query; label starts with it; a label word starts with it;
/// label contains it; section contains it; a value synonym (enum/encoder/resolution) contains it;
/// key path contains it. Ties: shorter label, then tab order, then label.
pub fn search<'a>(fields: &'a [Field], query: &str, settings: &Value) -> SearchResults<'a> {
    let query = fold(query.trim());
    if query.is_empty() {
        return SearchResults {
            hits: Vec::new(),
            suggestion: None,
        };
    }
    let mut scored: Vec<(u8, &Field)> = fields
        .iter()
        .filter_map(|field| match_score(field, &query).map(|score| (score, field)))
        .collect();
    scored.sort_by(|(score_a, field_a), (score_b, field_b)| {
        score_a
            .cmp(score_b)
            .then_with(|| field_a.label.len().cmp(&field_b.label.len()))
            .then_with(|| field_a.section.rank().cmp(&field_b.section.rank()))
            .then_with(|| field_a.label.cmp(&field_b.label))
    });

    let mut seen: Vec<String> = Vec::new();
    let mut hits = Vec::new();
    for (score, field) in scored {
        if seen.iter().any(|path| path == &field.key_path) {
            continue;
        }
        seen.push(field.key_path.clone());
        hits.push(Hit {
            field,
            value: field_value(field, settings),
            score,
        });
    }
    let suggestion = if hits.is_empty() {
        suggest(fields, &query)
    } else {
        None
    };
    SearchResults { hits, suggestion }
}

fn match_score(field: &Field, query: &str) -> Option<u8> {
    let label = fold(&field.label);
    if label == query {
        return Some(0);
    }
    if label.starts_with(query) {
        return Some(1);
    }
    if label.split_whitespace().any(|word| word.starts_with(query)) {
        return Some(2);
    }
    if label.contains(query) {
        return Some(3);
    }
    if fold(field.section.label()).contains(query) {
        return Some(4);
    }
    if field
        .keywords
        .iter()
        .any(|keyword| fold(keyword).contains(query))
    {
        return Some(5);
    }
    if field.paths.iter().any(|path| fold(path).contains(query)) {
        return Some(6);
    }
    None
}

/// The closest label to a miss, if a word or the whole label is within a small edit distance.
fn suggest<'a>(fields: &'a [Field], query: &str) -> Option<&'a Field> {
    let limit = if query.chars().count() <= 3 { 1 } else { 2 };
    let mut best: Option<(usize, usize, &Field)> = None;
    for field in fields {
        let mut candidates = vec![fold(&field.label)];
        candidates.extend(field.label.split_whitespace().map(fold));
        for candidate in candidates {
            let distance = levenshtein(query, &candidate);
            if distance > limit {
                continue;
            }
            let better = best.as_ref().is_none_or(|(best_distance, best_len, _)| {
                distance < *best_distance
                    || (distance == *best_distance && field.label.len() < *best_len)
            });
            if better {
                best = Some((distance, field.label.len(), field));
            }
        }
    }
    best.map(|(_, _, field)| field)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// Case- and accent-insensitive form: `É`/`é` → `e`, `Ü` → `u`, …
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => {
                'a'
            }
            'ç' | 'Ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
            'ñ' | 'Ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => {
                'o'
            }
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
            'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
            'ß' => 's',
            other => other,
        };
        out.extend(c.to_lowercase());
    }
    out
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn add_keyword(out: &mut Vec<String>, text: &str) {
    let text = text.trim();
    if !text.is_empty() && !out.iter().any(|known| known.eq_ignore_ascii_case(text)) {
        out.push(text.to_string());
    }
}

/// Value synonyms for a key. Deliberately not another label table: these are the words a person
/// types when they mean the value, e.g. `x264` for an encoder, `mkv` for a container.
fn keywords_for(path: &str) -> Vec<String> {
    use ferrous_core::{AudioCodec, EncoderEffort, RateControl, RecordingFormat};

    let segments = split_path(path);
    let last = segments.last().map(String::as_str).unwrap_or("");
    let mut out = Vec::new();

    if last == "encoder" {
        for info in ferrous_encode::catalog::ENCODERS {
            add_keyword(&mut out, info.name);
            add_keyword(&mut out, &info.display_name());
            add_keyword(&mut out, info.vendor.label());
            add_keyword(&mut out, info.codec.label());
        }
        for word in [
            "hardware", "software", "nvenc", "amf", "qsv", "x264", "x265", "h264", "hevc", "av1",
        ] {
            add_keyword(&mut out, word);
        }
    }
    if last == "rate_control" {
        for rate in RateControl::ALL {
            add_keyword(&mut out, rate.label());
        }
        for word in [
            "rate control",
            "bitrate",
            "quality",
            "crf",
            "cq",
            "cqp",
            "cbr",
            "vbr",
        ] {
            add_keyword(&mut out, word);
        }
    }
    if last == "effort" {
        for effort in EncoderEffort::ALL {
            add_keyword(&mut out, effort.label());
        }
        for word in ["effort", "gpu load", "look ahead", "multipass"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "audio_codec" {
        for codec in AudioCodec::ALL {
            add_keyword(&mut out, codec.label());
        }
        for word in ["aac", "opus", "flac", "pcm", "lossless"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "format" {
        for format in RecordingFormat::ALL {
            add_keyword(&mut out, format.label());
            add_keyword(&mut out, format.extension());
        }
        for word in ["container", "mkv", "mp4", "mov", "video file"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "renderer" {
        for word in ["gpu", "cpu", "compositor", "hardware", "software"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "output" {
        for word in [
            "landscape",
            "vertical",
            "both",
            "9:16",
            "16:9",
            "portrait",
            "canvas",
            "sessions",
            "tiktok",
            "shorts",
            "reels",
            "multistream",
        ] {
            add_keyword(&mut out, word);
        }
    }
    if last.ends_with("_width") || last.ends_with("_height") {
        for word in [
            "resolution",
            "canvas",
            "output",
            "4k",
            "8k",
            "480p",
            "720p",
            "1080p",
            "1440p",
            "2160p",
            "4320p",
            "portrait",
            "vertical",
        ] {
            add_keyword(&mut out, word);
        }
    }
    if matches!(last, "fps" | "max_fps" | "preview_max_fps") {
        for word in [
            "fps",
            "frame rate",
            "24",
            "25",
            "30",
            "48",
            "50",
            "60",
            "120",
            "144",
        ] {
            add_keyword(&mut out, word);
        }
    }
    if last == "theme" {
        for palette in crate::theme::PALETTES {
            add_keyword(&mut out, palette.name);
        }
        for word in ["style", "appearance", "theme", "colour", "color"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "glass" {
        for word in ["solid", "frosted", "full", "glass", "panel"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "motion" {
        for word in ["off", "reduced", "full", "animations", "motion"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "canvas" {
        for word in ["main", "vertical", "canvas"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "cpu_mode" {
        for word in ["auto", "always", "off", "x3d", "affinity", "cpu placement"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "preset" && segments.iter().any(|segment| segment == "codec") {
        for preset in 1..=7 {
            add_keyword(&mut out, &link_preset_label(preset));
        }
    }
    if last == "action" && segments.first().map(String::as_str) == Some("hotkeys") {
        for action in ferrous_core::HotkeyAction::all() {
            add_keyword(&mut out, action.label());
        }
    }
    if last == "mode" && segments.first().map(String::as_str) == Some("soundboard") {
        for word in ["one shot", "loop", "hold", "play mode"] {
            add_keyword(&mut out, word);
        }
    }
    if last == "retrigger" {
        for word in ["restart", "overlap", "stop if playing", "retrigger"] {
            add_keyword(&mut out, word);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Values (the part the operator reads)

/// The value as one string: `4,500 kbps`, `1920 × 1080 (1080p)`, `CBR`, `On`, `Ctrl + F9`.
/// Unknown numeric keys fall back to `key: value` rather than guessing a unit.
#[allow(dead_code)] // the formatter table in docs/archive/SETTINGS-DIFF.md and the tests call this directly
pub fn format_value(key_path: &str, value: &Value) -> String {
    value_parts(key_path, Some(value)).text
}

/// The keycap presentation of a hotkey chord, for the Hotkeys tab's rebind rows. `text` is
/// `Ctrl + F9`; `keys` is `["Ctrl", "F9"]` so the caller can draw keycaps.
#[cfg(test)]
pub fn hotkey_value(keys: &str) -> FieldValue {
    format_keys(keys)
}

fn value_parts(key_path: &str, value: Option<&Value>) -> FieldValue {
    let path = split_path(key_path);
    let Some(value) = value else {
        return plain("not set");
    };
    let last = path.last().map(String::as_str).unwrap_or("");

    if value.is_null() {
        return match last {
            "vertical" => plain("Off"),
            "output_size" => plain("Same as output"),
            _ if last.ends_with("_device") => plain("Default"),
            _ => plain("none"),
        };
    }

    if let Value::Array(items) = value {
        if is_resolution_array(&path) {
            if let Some((width, height)) = resolution_pair(items) {
                return plain(resolution_text(width, height));
            }
        }
        if is_set_path(&path) {
            let names: Vec<String> = items.iter().map(entry_name).collect();
            return plain(if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            });
        }
        return plain(format!(
            "{} {}",
            items.len(),
            if items.len() == 1 { "entry" } else { "entries" }
        ));
    }

    if let Some(formatted) = enum_value(&path, value) {
        return formatted;
    }

    if is_secret(&path) {
        return plain(match value {
            Value::String(text) if text.is_empty() => "not set",
            _ => "set (hidden)",
        });
    }

    if let Value::String(text) = value {
        if last == "keys" || last == "hotkey" {
            return format_keys(text);
        }
        if is_path_key(&path) {
            return format_path(text);
        }
        if last == "state" {
            return plain(format!("plugin state ({} bytes)", text.len()));
        }
        if last == "layout" || path.iter().any(|s| s == "saved_layouts") {
            return plain("custom layout");
        }
        if last == "color" && text.starts_with('#') {
            return plain(text.to_uppercase());
        }
        return plain(truncate(text));
    }

    match value {
        Value::Bool(on) => plain(if *on { "On" } else { "Off" }),
        Value::Number(number) => number_value(&path, number),
        Value::Object(map) => plain(format!(
            "{} {}",
            map.len(),
            if map.len() == 1 { "field" } else { "fields" }
        )),
        _ => plain("value"),
    }
}

/// The enum and format tables. These return the exact strings the dialog's dropdowns show.
fn enum_value(path: &[String], value: &Value) -> Option<FieldValue> {
    let last = path.last().map(String::as_str)?;
    let parent = path
        .len()
        .checked_sub(2)
        .and_then(|index| path.get(index))
        .map(String::as_str)
        .unwrap_or("");
    let root = path.first().map(String::as_str).unwrap_or("");
    let text = match value {
        Value::String(tag) => tag.as_str(),
        _ => return None,
    };
    if last == "encoder" {
        return Some(plain(encoder_label(text)));
    }
    if last == "rate_control" {
        return Some(plain(rate_control_label(text)));
    }
    if last == "effort" {
        return Some(plain(effort_label(text)));
    }
    if last == "audio_codec" {
        return Some(plain(audio_codec_label(text)));
    }
    if last == "format" {
        return Some(plain(recording_format_label(text)));
    }
    if last == "renderer" {
        return Some(plain(match text {
            "Auto" => "GPU (fall back to CPU)",
            "Cpu" => "CPU only",
            other => return Some(plain(humanise_segment(other))),
        }));
    }
    if last == "canvas" {
        return Some(plain(match text {
            "Main" => "Main canvas",
            "Vertical" => "Vertical canvas",
            other => return Some(plain(humanise_segment(other))),
        }));
    }
    // `Settings::output`: the strings the segmented control's pending row shows.
    if last == "output" && path.len() == 1 {
        return Some(plain(match text {
            "landscape" => "Landscape (16:9)",
            "vertical" => "Vertical (9:16)",
            "both" => "Both (one of each)",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    if last == "cpu_mode" {
        return Some(plain(match text {
            "auto" => "Auto (while a game is focused)",
            "always" => "Always",
            "off" => "Off",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    if last == "theme" {
        return Some(plain(theme_name(text)));
    }
    if last == "action" && root == "hotkeys" {
        return Some(plain(hotkey_action_label(text)));
    }
    if last == "mode" && root == "soundboard" {
        return Some(plain(match text {
            "OneShot" => "One shot",
            "Loop" => "Loop",
            "Hold" => "Hold",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    if last == "retrigger" && root == "soundboard" {
        return Some(plain(match text {
            "Restart" => "Restart",
            "Overlap" => "Overlap",
            "StopIfPlaying" => "Stop if playing",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    if last == "kind" && parent == "target" {
        return Some(plain(match text {
            "program" => "Program output",
            "scene" => "Scene",
            "source" => "Source",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    if last == "codec" && parent == "codec" {
        return Some(plain(match text {
            "jpeg" => "JPEG (lowest latency)",
            "lossless" => "Lossless + alpha",
            "hardware" => "Hardware (lowest bandwidth)",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    // `ui.docks.<id>` holds a DockState; it is not edited by this dialog, but a diff made
    // elsewhere would still show it.
    if parent == "docks" {
        return Some(plain(match text {
            "Docked" => "Docked",
            "Floating" => "Floating",
            "Hidden" => "Hidden",
            other => return Some(plain(humanise_tag(other))),
        }));
    }
    None
}

fn number_value(path: &[String], number: &serde_json::Number) -> FieldValue {
    let last = path.last().map(String::as_str).unwrap_or("");
    let root = path.first().map(String::as_str).unwrap_or("");
    let value = number.as_f64().unwrap_or(0.0);
    let whole = trim_number(value);

    if last.ends_with("_kbps") || last == "bitrate_kbps" {
        return with_unit(format!("{} kbps", group_number(value)), "kbps");
    }
    if last.ends_with("_fps") || last == "fps" {
        if last == "max_fps" {
            return if value == 0.0 {
                plain("Unlimited")
            } else {
                with_unit(format!("{whole} fps"), "fps")
            };
        }
        if last == "preview_max_fps" && value == 0.0 {
            return plain("Canvas rate");
        }
        if root == "links" && value == 0.0 {
            return plain("Canvas rate");
        }
        return with_unit(format!("{whole} fps"), "fps");
    }
    if last.ends_with("_ms") {
        return with_unit(format!("{whole} ms"), "ms");
    }
    if last.ends_with("_secs") || last.ends_with("_seconds") {
        return with_unit(format!("{whole} s"), "s");
    }
    if last.ends_with("_db") {
        return with_unit(format!("{value:.1} dB"), "dB");
    }
    if last.ends_with("_percent") || last.ends_with("_pct") {
        return with_unit(format!("{whole} %"), "%");
    }
    if last == "volume" || last.ends_with("_volume") {
        return with_unit(format!("{:.0} %", value * 100.0), "%");
    }
    if last == "quality" && path.iter().any(|s| s == "codec") {
        return with_unit(format!("{whole} %"), "%");
    }
    if last == "ratio" {
        return plain(format!("{whole}:1"));
    }
    if last == "ui_scale" {
        return plain(format!("{whole}×"));
    }
    if last == "port" {
        if value == 0.0 && root == "links" {
            return plain("Automatic");
        }
        return plain(whole);
    }
    if last == "audio_track" || last == "track" {
        return plain(format!("Track {}", to_index(value) + 1));
    }
    if last == "tracks" || last.ends_with("_tracks") {
        return plain(track_mask(number));
    }
    if last == "b_frames" || last == "quality" || last == "layout_rev" {
        return plain(whole);
    }
    if last == "monitor" {
        return plain(match value as i64 {
            1 => "Monitor only",
            2 => "Monitor and output",
            _ => "Off",
        });
    }
    if last == "glass" {
        return plain(match value as i64 {
            1 => "Frosted",
            2 => "Full",
            _ => "Solid",
        });
    }
    if last == "motion" {
        return plain(match value as i64 {
            1 => "Reduced",
            2 => "Full",
            _ => "Off",
        });
    }
    if last == "vertical_preview_detail" || last == "preview_detail" {
        return plain(match value as i64 {
            1 => "Half width",
            2 => "Quarter width",
            _ => "As sharp as the dock",
        });
    }
    if last.ends_with("_width") || last.ends_with("_height") {
        if value == 0.0 && root == "links" {
            return plain("Canvas");
        }
        return with_unit(format!("{whole} px"), "px");
    }
    if last == "preset" && path.iter().any(|s| s == "codec") {
        return plain(link_preset_label(value as i64));
    }
    plain(format!("{last}: {whole}"))
}

fn is_resolution_array(path: &[String]) -> bool {
    matches!(
        path.last().map(String::as_str),
        Some("vertical" | "output_size")
    )
}

fn resolution_pair(items: &[Value]) -> Option<(u64, u64)> {
    match items {
        [Value::Number(w), Value::Number(h)] => Some((w.as_u64()?, h.as_u64()?)),
        _ => None,
    }
}

/// `1920 × 1080 (1080p)`, `1080 × 1920 (vertical 1080p)`, or just the pair for a non-standard size.
fn resolution_text(width: u64, height: u64) -> String {
    if width == 0 && height == 0 {
        return "Canvas size".to_string();
    }
    let base = format!("{width} × {height}");
    match standard_resolution(width, height) {
        Some(name) => format!("{base} ({name})"),
        None => base,
    }
}

fn standard_resolution(width: u64, height: u64) -> Option<String> {
    const HEIGHTS: [u64; 8] = [480, 576, 720, 768, 1080, 1440, 2160, 4320];
    let landscape = (width as i64 * 9 - height as i64 * 16).abs() <= 16;
    if landscape && HEIGHTS.contains(&height) {
        return Some(format!("{height}p"));
    }
    let portrait = (height as i64 * 9 - width as i64 * 16).abs() <= 16;
    if portrait && HEIGHTS.contains(&width) {
        return Some(format!("vertical {width}p"));
    }
    None
}

fn format_keys(text: &str) -> FieldValue {
    if text.trim().is_empty() {
        return plain("not set");
    }
    let keys: Vec<String> = text.split('+').map(keycap).collect();
    FieldValue {
        text: keys.join(" + "),
        keys: Some(keys),
        ..FieldValue::default()
    }
}

fn keycap(key: &str) -> String {
    let key = key.trim();
    let lower = key.to_ascii_lowercase();
    match lower.as_str() {
        "ctrl" | "control" => "Ctrl".into(),
        "shift" => "Shift".into(),
        "alt" => "Alt".into(),
        "win" | "super" | "meta" | "cmd" => "Win".into(),
        "space" => "Space".into(),
        "esc" | "escape" => "Esc".into(),
        "enter" | "return" => "Enter".into(),
        "tab" => "Tab".into(),
        "backspace" => "Backspace".into(),
        "delete" | "del" => "Delete".into(),
        "insert" | "ins" => "Insert".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        _ if lower.starts_with('f') && lower[1..].chars().all(|c| c.is_ascii_digit()) => {
            lower.to_ascii_uppercase()
        }
        _ if key.chars().count() == 1 => key.to_uppercase(),
        _ => humanise_segment(key),
    }
}

fn format_path(text: &str) -> FieldValue {
    if text.trim().is_empty() {
        return plain("auto (next to the app, then PATH)");
    }
    let path = Path::new(text);
    let file = path.file_name().map(|f| f.to_string_lossy().into_owned());
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .map(|p| p.to_string_lossy().into_owned());
    let shown = match (parent, file) {
        (Some(parent), Some(file)) => format!("{parent} › {file}"),
        (_, Some(file)) => file,
        _ => text.to_string(),
    };
    FieldValue {
        text: shown,
        detail: Some(text.to_string()),
        ..FieldValue::default()
    }
}

fn is_path_key(path: &[String]) -> bool {
    matches!(
        path.last().map(String::as_str),
        Some("folder" | "ffmpeg_path")
    )
}

fn is_secret(path: &[String]) -> bool {
    path.iter()
        .any(|segment| matches!(segment.as_str(), "key" | "password" | "pin"))
}

fn encoder_label(name: &str) -> String {
    match ferrous_encode::catalog::find(name) {
        Some(info) => info.display_name(),
        None => name.to_string(),
    }
}

fn rate_control_label(tag: &str) -> String {
    match tag {
        "Cbr" => "CBR".to_string(),
        "Vbr" => "VBR".to_string(),
        "Quality" => "Constant quality (CRF/CQ)".to_string(),
        "Cqp" => "CQP".to_string(),
        other => humanise_segment(other),
    }
}

fn effort_label(tag: &str) -> String {
    // `EncoderEffort` serialises snake_case.
    match tag {
        "auto" | "Auto" => "Auto (follows the target)".to_string(),
        "quality" | "Quality" => "Quality".to_string(),
        "balanced" | "Balanced" => "Balanced (less GPU)".to_string(),
        other => humanise_segment(other),
    }
}

fn audio_codec_label(tag: &str) -> String {
    match tag {
        "Aac" => "AAC".to_string(),
        "Opus" => "Opus".to_string(),
        "Flac" => "FLAC (lossless)".to_string(),
        "Pcm" => "PCM (uncompressed)".to_string(),
        other => humanise_segment(other),
    }
}

fn recording_format_label(tag: &str) -> String {
    match tag {
        "Mkv" => "Matroska (.mkv), crash-safe".to_string(),
        "Mp4" => "MPEG-4 (.mp4)".to_string(),
        "FragmentedMp4" => "Fragmented MP4 (.mp4), crash-safe".to_string(),
        "Mov" => "QuickTime (.mov)".to_string(),
        "MpegTs" => "MPEG-TS (.ts)".to_string(),
        "Flv" => "FLV (.flv)".to_string(),
        other => humanise_segment(other),
    }
}

fn hotkey_action_label(tag: &str) -> String {
    match tag {
        "toggle_recording" => "Start/Stop Recording".to_string(),
        "toggle_streaming" => "Start/Stop Streaming".to_string(),
        "toggle_replay_buffer" => "Start/Stop Replay Buffer".to_string(),
        "save_replay" => "Save Replay".to_string(),
        "switch_scene" => "Switch to Scene".to_string(),
        "transition" => "Studio Mode Transition".to_string(),
        "toggle_source_visibility" => "Show/Hide Source".to_string(),
        "toggle_mute" => "Mute/Unmute".to_string(),
        "play_sound" => "Play Soundboard Pad".to_string(),
        "stop_all_sounds" => "Stop All Sounds".to_string(),
        other => humanise_tag(other),
    }
}

fn theme_name(id: &str) -> String {
    let (id, _) = ferrous_core::migrate_theme_id(id);
    crate::theme::PALETTES
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.name.to_string())
        .unwrap_or_else(|| humanise_segment(id))
}

fn link_preset_label(preset: i64) -> String {
    const NAMES: [&str; 7] = [
        "P1 (fastest)",
        "P2",
        "P3",
        "P4 (balanced)",
        "P5",
        "P6 (recommended)",
        "P7 (best quality)",
    ];
    usize::try_from(preset)
        .ok()
        .and_then(|p| p.checked_sub(1))
        .and_then(|p| NAMES.get(p))
        .map(|name| (*name).to_string())
        .unwrap_or_else(|| preset.to_string())
}

// ---------------------------------------------------------------------------------------------
// Lists

fn track_mask(number: &serde_json::Number) -> String {
    let mask = number.as_u64().unwrap_or(0);
    let tracks: Vec<String> = (0..6)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| format!("{}", bit + 1))
        .collect();
    match tracks.len() {
        0 => "no tracks".to_string(),
        1 => format!("Track {}", tracks[0]),
        _ => format!("Tracks {}", tracks.join(", ")),
    }
}

fn entry_name(value: &Value) -> String {
    match value {
        Value::String(text) => truncate(text),
        Value::Object(map) => {
            if let (Some(keys), Some(action)) = (
                map.get("keys").and_then(Value::as_str),
                map.get("action").and_then(Value::as_str),
            ) {
                return format!(
                    "{} ({})",
                    format_keys(keys).text,
                    hotkey_action_label(action)
                );
            }
            for field in ["name", "device", "keys", "kind", "action", "codec", "id"] {
                if let Some(Value::String(text)) = map.get(field) {
                    if !text.is_empty() {
                        return if matches!(field, "kind" | "action" | "codec") {
                            humanise_tag(text)
                        } else {
                            truncate(text)
                        };
                    }
                }
            }
            format!("{} fields", map.len())
        }
        Value::Null => "none".to_string(),
        other => truncate(&other.to_string()),
    }
}

/// What a list changed by: `added F9 (Start/Stop Recording); removed F10`.
fn list_note(before: &[Value], after: &[Value]) -> Option<String> {
    let mut remaining: Vec<&Value> = before.iter().collect();
    let mut added = Vec::new();
    for item in after {
        let key = value_key(item);
        match remaining.iter().position(|other| value_key(other) == key) {
            Some(index) => {
                remaining.remove(index);
            }
            None => added.push(entry_name(item)),
        }
    }
    let removed: Vec<String> = remaining.iter().map(|item| entry_name(item)).collect();
    match (added.is_empty(), removed.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("added {}", added.join(", "))),
        (true, false) => Some(format!("removed {}", removed.join(", "))),
        (false, false) => Some(format!(
            "added {}; removed {}",
            added.join(", "),
            removed.join(", ")
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// Formatting helpers

fn group_number(value: f64) -> String {
    let rounded = value.round() as i64;
    group_i64(rounded)
}

fn group_i64(value: i64) -> String {
    let negative = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if negative {
        out.insert(0, '-');
    }
    out
}

/// `4.0` → `4`, `1.50` → `1.5`, `0.25` → `0.25`.
fn trim_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{value:.0}");
    }
    let mut text = format!("{value:.2}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn to_index(value: f64) -> usize {
    value.max(0.0).round() as usize
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= MAX_VALUE_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX_VALUE_CHARS - 1).collect();
    out.push('…');
    out
}

/// Real `Vec`s in `Settings` that behave as sets: order carries no meaning, so a reorder is not a
/// change. Everything else (hotkeys, link outputs, destinations, presets, pads, custom docks) is
/// ordered and compares element by element.
const UNORDERED_SETS: &[&str] = &[
    "soundboard.duck_channels",
    "ui.mixer_collapsed_groups",
    "ui.hidden_stats",
];

fn is_set_path(path: &[String]) -> bool {
    let joined = join_path(path);
    UNORDERED_SETS.contains(&joined.as_str())
}

// ---------------------------------------------------------------------------------------------
// Costs

/// The per-row cost. A Link's quality/audio is hot only when the field exists on both sides: adding
/// or removing it is the codec (or the Link) changing, which restarts the sender, so it reports the
/// restart, not a hot apply that will not happen.
fn cost_for_change(
    segments: &[String],
    before: Option<&Value>,
    after: Option<&Value>,
) -> Option<Cost> {
    match cost_for_segments(segments) {
        Some(Cost::LinkHot) if before.is_none() || after.is_none() => Some(Cost::Links),
        cost => cost,
    }
}

fn cost_for_segments(segments: &[String]) -> Option<Cost> {
    match segments.first().map(String::as_str)? {
        // `video_change_path`: only a `renderer` triage rebuilds the device here; `gpu_preview` wants
        // a device the window only picks at launch. Everything `VideoActions` carries (fps, canvas,
        // vertical, GPU priority, Link frames) is published to the running loop and applied at its
        // next frame; output size and zero-copy are read when the next output starts.
        "video" => Some(match segments.get(1).map(String::as_str) {
            Some("gpu_preview") => Cost::Restart,
            Some("renderer") => Cost::Compositor,
            Some(
                "fps" | "base_width" | "base_height" | "vertical" | "gpu_link_frames"
                | "gpu_priority",
            ) => Cost::VideoInPlace,
            Some("output_width" | "output_height" | "zero_copy_encoding") => Cost::Encoder,
            // A video field added later: assume the device is rebuilt rather than promise a hot
            // apply the engine may not implement.
            _ => Cost::Compositor,
        }),
        "audio" => match segments.get(1).map(String::as_str) {
            Some("desktop_device" | "mic_device" | "desktop_enabled" | "mic_enabled") => {
                Some(Cost::AudioDevices)
            }
            // The monitoring device is switched on the audio thread (§14.15) and is deliberately
            // absent from `audio_devices_changed`, so it is a live change like a volume.
            Some("monitor_device") => None,
            // An extra channel's device shape reopens streams; its volume, mute, tracks, monitor
            // and filters are applied live (`apply_device_audio`).
            Some("extra_inputs") => {
                if segments.len() <= 2 {
                    Some(Cost::AudioDevices)
                } else {
                    match segments.get(3).map(String::as_str) {
                        Some("id" | "device" | "loopback" | "enabled") => Some(Cost::AudioDevices),
                        _ => None,
                    }
                }
            }
            _ => None,
        },
        "stream" => encoder_at(segments, 1),
        "record" => {
            if segments.get(1).map(String::as_str) == Some("same_as_stream") {
                Some(Cost::Encoder)
            } else {
                encoder_at(segments, 1)
            }
        }
        "destinations" => {
            if segments.iter().any(|segment| segment == "encoder") {
                Some(Cost::Encoder)
            } else {
                None
            }
        }
        "ffmpeg_path" => Some(Cost::Encoder),
        // The mode decides the primary canvas and the session count: the next start builds its
        // encoder plan from it, and nothing running now is interrupted.
        "output" => Some(Cost::Encoder),
        "links" => Some(match segments.last().map(String::as_str) {
            // A running sender absorbs these two: JPEG quality is read per picture and the audio
            // flag is a gate on its own feed (`diff_config`), so no receiver reconnects.
            Some("quality" | "audio") => Cost::LinkHot,
            // Codec (kind and chroma), size, fps, port, PIN, name, encoder source, target, track,
            // enabled: a session fact or a new/removed sender. `sync_links` restarts it.
            _ => Cost::Links,
        }),
        "remote" => Some(Cost::Remote),
        // `ui`, `hotkeys`, `soundboard` (ducking), `replay`, `recording_presets` and `cpu_mode`
        // are applied live or at the next output start without interrupting anything.
        _ => None,
    }
}

fn encoder_at(segments: &[String], index: usize) -> Option<Cost> {
    (segments.get(index).map(String::as_str) == Some("encoder")).then_some(Cost::Encoder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::{Hotkey, HotkeyAction, LinkCodec, LinkOutputSettings, RateControl};
    use serde_json::json;
    use std::path::PathBuf;

    fn changes_after(edit: impl FnOnce(&mut Settings)) -> Vec<Change> {
        let base = Settings::default();
        let mut live = base.clone();
        edit(&mut live);
        diff(&Baseline::capture(&base), &live)
    }

    fn only(changes: &[Change]) -> Change {
        assert_eq!(changes.len(), 1, "expected one change, got {changes:#?}");
        changes[0].clone()
    }

    fn row(change: &Change) -> String {
        format!(
            "{} · {} → {}",
            change.label, change.before.text, change.after.text
        )
    }

    #[test]
    fn one_change_in_each_section() {
        let changes = changes_after(|s| {
            s.ui.max_fps = 120;
            s.stream.encoder.preset = "p5".into();
            s.record.folder = PathBuf::from(r"D:\captures");
            s.video.fps = 30;
            s.audio.mic_volume = 0.5;
            s.hotkeys.push(Hotkey {
                keys: "F9".into(),
                action: HotkeyAction::ToggleRecording,
            });
            s.links.push(LinkOutputSettings::default());
            s.remote.port = 4460;
        });

        let summary = summary(&changes);
        assert_eq!(summary.total, 8);
        assert_eq!(
            summary.sections,
            vec![
                (Section::General, 1),
                (Section::Stream, 1),
                (Section::Recording, 1),
                (Section::Video, 1),
                (Section::Audio, 1),
                (Section::Hotkeys, 1),
                (Section::Link, 1),
                (Section::Advanced, 1),
            ]
        );
        assert_eq!(
            summary.to_string(),
            "8 changes · General (1) · Stream (1) · Recording (1) · Video (1) · Audio (1) · \
             Hotkeys (1) · Ferrous Link (1) · Advanced (1)"
        );
    }

    #[test]
    fn nested_object_change_names_its_path() {
        let changes = changes_after(|s| s.stream.encoder.preset = "p5".into());
        let change = only(&changes);
        assert_eq!(change.section, Section::Stream);
        assert_eq!(change.key_path, "stream.encoder.preset");
        assert_eq!(change.label, "Stream preset");
        assert_eq!(change.before.text, "veryfast");
        assert_eq!(change.after.text, "p5");
        assert_eq!(change.cost, Some(Cost::Encoder));
    }

    #[test]
    fn editing_the_same_field_twice_is_one_row_with_the_final_value() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();

        draft.video.fps = 30;
        assert_eq!(diff(&snapshot, &draft).len(), 1);

        draft.video.fps = 120;
        let change = only(&diff(&snapshot, &draft));
        assert_eq!(change.key_path, "video.fps");
        assert_eq!(change.before.text, "60 fps");
        assert_eq!(change.after.text, "120 fps");
    }

    #[test]
    fn floats_compare_with_an_epsilon() {
        let base = json!({ "ui": { "ui_scale": 1.0 } });
        // An f32 round-trip or a slider landing on the same spot is not a change.
        let same = json!({ "ui": { "ui_scale": 1.000_000_4 } });
        assert!(diff_values(&base, &same).is_empty());

        let changed = json!({ "ui": { "ui_scale": 1.02 } });
        let changes = diff_values(&base, &changed);
        assert_eq!(only(&changes).key_path, "ui.ui_scale");
    }

    #[test]
    fn a_change_and_its_revert_cancel_out() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.video.fps = 30;

        assert_eq!(diff(&snapshot, &draft).len(), 1);
        assert!(revert_one(&mut draft, &snapshot, "video.fps"));

        let changes = diff(&snapshot, &draft);
        assert!(changes.is_empty());
        let summary = summary(&changes);
        assert_eq!(summary.total, 0);
        assert_eq!(summary.to_string(), "0 changes");
    }

    #[test]
    fn revert_one_leaves_the_other_rows() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.video.fps = 30;
        draft.audio.mic_volume = 0.5;

        assert!(revert_one(&mut draft, &snapshot, "video.fps"));
        let changes = diff(&snapshot, &draft);
        let change = only(&changes);
        assert_eq!(change.key_path, "audio.mic_volume");
        assert_eq!(draft.video.fps, base.video.fps);
        assert_eq!(draft.audio.mic_volume, 0.5);
    }

    #[test]
    fn revert_all_restores_byte_identical_json() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        draft.video.fps = 30;
        draft.stream.encoder.bitrate_kbps = 9000;
        draft.audio.mic_device = Some("Some Microphone".into());
        draft.hotkeys.push(Hotkey {
            keys: "Ctrl+Shift+R".into(),
            action: HotkeyAction::ToggleRecording,
        });
        draft.links.push(LinkOutputSettings::default());
        draft.remote.port = 4460;
        assert!(diff(&snapshot, &draft).len() >= 7);

        assert!(revert_all(&mut draft, &snapshot));
        assert_eq!(
            serde_json::to_string(&draft).unwrap(),
            serde_json::to_string(&base).unwrap()
        );
        assert!(diff(&snapshot, &draft).is_empty());
    }

    #[test]
    fn unknown_paths_get_a_readable_label_and_a_guarded_value() {
        let base = json!({ "mystery": { "deep_field": 1 } });
        let live = json!({ "mystery": { "deep_field": 2 } });
        let changes = diff_values(&base, &live);
        let change = only(&changes);
        assert_eq!(change.key_path, "mystery.deep_field");
        assert_eq!(change.section, Section::Other("Mystery".into()));
        assert_eq!(change.label, "Mystery · Deep field");
        assert_eq!(change.before.text, "deep_field: 1");
        assert_eq!(change.after.text, "deep_field: 2");

        // Array indices are 1-based in the label, 0-based in the path.
        let base = json!({ "hotkeys": [{ "keys": "F9" }] });
        let live = json!({ "hotkeys": [{ "keys": "F10" }] });
        let change = only(&diff_values(&base, &live));
        assert_eq!(change.key_path, "hotkeys.0.keys");
        assert_eq!(change.label, "Hotkeys · #1 · Keys");
    }

    #[test]
    fn cost_classification_matches_the_engine() {
        let cases = [
            // `video_change_path`/`video_apply`: only the renderer and the launch-time device
            // restart; the loop fields are applied in place; output size/zero-copy are next start.
            ("video.renderer", Some(Cost::Compositor)),
            ("video.fps", Some(Cost::VideoInPlace)),
            ("video.base_width", Some(Cost::VideoInPlace)),
            ("video.vertical", Some(Cost::VideoInPlace)),
            ("video.gpu_priority", Some(Cost::VideoInPlace)),
            ("video.gpu_link_frames", Some(Cost::VideoInPlace)),
            ("video.output_width", Some(Cost::Encoder)),
            ("video.zero_copy_encoding", Some(Cost::Encoder)),
            ("video.gpu_preview", Some(Cost::Restart)),
            ("audio.mic_device", Some(Cost::AudioDevices)),
            ("audio.desktop_enabled", Some(Cost::AudioDevices)),
            ("audio.extra_inputs.0.device", Some(Cost::AudioDevices)),
            // Not in `audio_devices_changed`: switched on the audio thread, no pipeline restart.
            ("audio.monitor_device", None),
            ("audio.extra_inputs.0.volume", None),
            ("audio.mic_volume", None),
            ("stream.encoder.bitrate_kbps", Some(Cost::Encoder)),
            ("stream.encoder.encoder", Some(Cost::Encoder)),
            ("record.encoder.preset", Some(Cost::Encoder)),
            ("record.same_as_stream", Some(Cost::Encoder)),
            ("ffmpeg_path", Some(Cost::Encoder)),
            ("output", Some(Cost::Encoder)),
            ("destinations.0.encoder.preset", Some(Cost::Encoder)),
            ("destinations", None),
            ("links.0.enabled", Some(Cost::Links)),
            ("links.0.codec.quality", Some(Cost::LinkHot)),
            ("links.0.audio", Some(Cost::LinkHot)),
            ("links.0.codec.codec", Some(Cost::Links)),
            ("links.0.codec.full_chroma", Some(Cost::Links)),
            ("links.0.port", Some(Cost::Links)),
            ("links.0.target", Some(Cost::Links)),
            ("links.0.audio_track", Some(Cost::Links)),
            ("remote.password", Some(Cost::Remote)),
            ("remote.enabled", Some(Cost::Remote)),
            ("ui.theme", None),
            ("ui.max_fps", None),
            ("hotkeys", None),
            ("soundboard.duck_db", None),
            ("cpu_mode", None),
        ];
        for (path, expected) in cases {
            assert_eq!(cost_for(path), expected, "{path}");
        }
    }

    #[test]
    fn the_pending_costs_only_promise_what_the_engine_does() {
        // fps and the canvas: `video_apply` -> `InPlace` (R7f). The row may say what happens, but it
        // must not tell the operator to stop an output and must not count as a side effect.
        let fps = changes_after(|s| s.video.fps = s.video.fps.saturating_sub(1).max(1));
        let fps_row = fps
            .iter()
            .find(|c| c.key_path == "video.fps")
            .expect("fps row");
        assert_eq!(fps_row.cost, Some(Cost::VideoInPlace), "fps is in place");
        let text = format!(
            "{} {}",
            fps_row.cost.unwrap().label(),
            fps_row.cost.unwrap().detail()
        );
        assert!(!text.contains("stops the render thread"), "{text}");
        assert!(!text.contains("Apply is refused"), "{text}");
        assert!(!text.contains("stop them first"), "{text}");
        assert!(!text.contains("reconnect"), "{text}");
        assert!(text.contains("next frame"), "{text}");
        assert!(text.contains("keeps running"), "{text}");
        assert!(
            expensive(&fps).is_empty(),
            "an in-place change is not a side effect"
        );

        let canvas = changes_after(|s| {
            s.video.base_width = 2560;
            s.video.base_height = 1440;
        });
        let canvas_row = canvas
            .iter()
            .find(|c| c.key_path == "video.base_width")
            .expect("canvas row");
        assert_eq!(canvas_row.cost, Some(Cost::VideoInPlace));
        assert!(expensive(&canvas).is_empty());

        // The renderer really does rebuild: the row must keep the true warning.
        let renderer = changes_after(|s| s.video.renderer = ferrous_core::RendererMode::Cpu);
        let renderer_row = renderer
            .iter()
            .find(|c| c.key_path == "video.renderer")
            .expect("renderer row");
        assert_eq!(renderer_row.cost, Some(Cost::Compositor));
        let text = format!(
            "{} {}",
            renderer_row.cost.unwrap().label(),
            renderer_row.cost.unwrap().detail()
        );
        assert!(text.contains("stops the render thread"), "{text}");
        assert!(text.contains("Apply is refused"), "{text}");
        assert!(text.contains("stop them first"), "{text}");
        assert_eq!(expensive(&renderer).len(), 1);

        // An audio device change restarts the pipeline too, with the same wording.
        let audio = changes_after(|s| s.audio.mic_device = Some("Some Microphone".into()));
        let audio_row = audio
            .iter()
            .find(|c| c.key_path == "audio.mic_device")
            .expect("mic row");
        let text = format!(
            "{} {}",
            audio_row.cost.unwrap().label(),
            audio_row.cost.unwrap().detail()
        );
        assert_eq!(audio_row.cost, Some(Cost::AudioDevices));
        assert!(text.contains("Apply is refused"), "{text}");
        assert!(text.contains("stop them first"), "{text}");

        // A Link's quality and audio flag go into the running sender: no reconnect, no side effect.
        let base = {
            let mut s = Settings::default();
            let link = LinkOutputSettings {
                enabled: true,
                ..LinkOutputSettings::default()
            };
            s.links.push(link);
            s
        };
        let between = |edit: &dyn Fn(&mut Settings)| {
            let mut live = base.clone();
            edit(&mut live);
            diff(&Baseline::capture(&base), &live)
        };
        let quality = between(&|s| {
            s.links[0].codec = LinkCodec::Jpeg {
                quality: 80,
                full_chroma: false,
            }
        });
        let quality_row = quality
            .iter()
            .find(|c| c.key_path == "links.0.codec.quality")
            .expect("quality row");
        assert_eq!(quality_row.cost, Some(Cost::LinkHot));
        let text = format!(
            "{} {}",
            quality_row.cost.unwrap().label(),
            quality_row.cost.unwrap().detail()
        );
        assert!(!text.contains("reconnect"), "{text}");
        assert!(text.contains("receivers stay connected"), "{text}");
        assert!(expensive(&quality).is_empty(), "quality must not warn");

        let audio_flag = between(&|s| s.links[0].audio = false);
        let audio_row = audio_flag
            .iter()
            .find(|c| c.key_path == "links.0.audio")
            .expect("link audio row");
        assert_eq!(audio_row.cost, Some(Cost::LinkHot));
        assert!(expensive(&audio_flag).is_empty());

        // A codec change is a session fact: every row it produces says restart/reconnect.
        let codec = between(&|s| s.links[0].codec = LinkCodec::Lossless);
        assert!(!codec.is_empty());
        for row in &codec {
            assert_eq!(row.cost, Some(Cost::Links), "{}", row.key_path);
        }
        let text = format!("{} {}", Cost::Links.label(), Cost::Links.detail());
        assert!(text.contains("receivers reconnect"), "{text}");
        assert!(!expensive(&codec).is_empty());
    }

    #[test]
    fn the_output_mode_is_one_stream_row_with_the_encoder_cost() {
        let changes = changes_after(|s| s.output = ferrous_core::OutputMode::Both);
        let change = only(&changes);
        assert_eq!(change.section, Section::Stream);
        assert_eq!(change.key_path, "output");
        assert_eq!(change.label, "Output mode");
        assert_eq!(change.before.text, "Landscape (16:9)");
        assert_eq!(change.after.text, "Both (one of each)");
        assert_eq!(change.cost, Some(Cost::Encoder));
        // The names people type find it, and its label is in the same table every field uses.
        let defaults = defaults_json();
        for query in ["vertical", "landscape", "both", "9:16", "tiktok"] {
            assert!(
                search(index(), query, &defaults)
                    .hits
                    .iter()
                    .any(|hit| hit.field.key_path == "output"),
                "{query} did not find the output mode"
            );
        }
    }

    #[test]
    fn cost_rows_are_the_ones_with_a_cost() {
        let changes = changes_after(|s| {
            s.video.renderer = ferrous_core::RendererMode::Cpu; // rebuilds: counted
            s.video.fps = 30; // in place: shown, not counted
            s.audio.mic_volume = 0.5; // free
            s.remote.port = 4460; // restarts the server: counted
        });
        let expensive = expensive(&changes);
        assert_eq!(expensive.len(), 2);
        assert!(expensive.iter().any(|c| c.key_path == "video.renderer"));
        assert!(expensive.iter().any(|c| c.key_path == "remote.port"));
        assert!(
            !expensive.iter().any(|c| c.key_path == "video.fps"),
            "an in-place change is not a side effect"
        );
    }

    #[test]
    fn sets_ignore_order_and_ordered_lists_do_not() {
        // `soundboard.duck_channels` is a Vec used as a set: reordering it changes nothing.
        let a = json!({ "soundboard": { "duck_channels": ["mic", "desktop"] } });
        let b = json!({ "soundboard": { "duck_channels": ["desktop", "mic"] } });
        assert!(diff_values(&a, &b).is_empty());

        // `ui.hidden_stats` and `ui.mixer_collapsed_groups` too.
        let a = json!({ "ui": { "hidden_stats": ["cpu", "gpu"] } });
        let b = json!({ "ui": { "hidden_stats": ["gpu", "cpu"] } });
        assert!(diff_values(&a, &b).is_empty());

        // `ui.recent_sources` is ordered (newest first): a reorder is two changes.
        let a = json!({ "ui": { "recent_sources": ["screen", "camera"] } });
        let b = json!({ "ui": { "recent_sources": ["camera", "screen"] } });
        let changes = diff_values(&a, &b);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].key_path, "ui.recent_sources.0");
        assert_eq!(changes[1].key_path, "ui.recent_sources.1");
    }

    #[test]
    fn a_changed_secret_says_so_without_showing_it() {
        let changes = changes_after(|s| s.stream.key = "live_1234567890_secret".into());
        let change = only(&changes);
        assert_eq!(change.key_path, "stream.key");
        assert_eq!(change.label, "Stream key");
        assert_eq!(change.before.text, "not set");
        assert_eq!(change.after.text, "set (hidden)");
        assert!(!change.after.text.contains("secret"));
        assert!(!change.before.text.contains("secret"));
    }

    #[test]
    fn adding_an_element_is_one_revertible_row() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.hotkeys.push(Hotkey {
            keys: "F9".into(),
            action: HotkeyAction::ToggleRecording,
        });
        let change = only(&diff(&snapshot, &draft));
        assert_eq!(change.key_path, "hotkeys");
        assert_eq!(change.before.text, "0 entries");
        assert_eq!(change.after.text, "1 entry");
        assert_eq!(
            change.note.as_deref(),
            Some("added F9 (Start/Stop Recording)")
        );

        assert!(revert_change(&mut draft, &snapshot, &change));
        assert!(draft.hotkeys.is_empty());
    }

    #[test]
    fn paths_with_dots_stay_one_segment() {
        let segments = vec!["ui".to_string(), "My.Layout".to_string()];
        assert_eq!(split_path(&join_path(&segments)), segments);
        assert_eq!(join_path(&segments), r"ui.My\.Layout");
    }

    // -- the value formatter ------------------------------------------------------------------

    #[test]
    fn units_and_their_boundaries() {
        let kbps = |n: i64| format_value("stream.encoder.bitrate_kbps", &json!(n));
        assert_eq!(kbps(0), "0 kbps");
        assert_eq!(kbps(1), "1 kbps");
        assert_eq!(kbps(1000), "1,000 kbps");
        assert_eq!(kbps(10000), "10,000 kbps");
        assert_eq!(
            format_value("stream.encoder.bitrate_kbps", &json!(4500.4)),
            "4,500 kbps"
        );

        assert_eq!(format_value("video.fps", &json!(60)), "60 fps");
        assert_eq!(format_value("ui.max_fps", &json!(0)), "Unlimited");
        assert_eq!(format_value("ui.max_fps", &json!(144)), "144 fps");
        assert_eq!(format_value("audio.mic_delay_ms", &json!(160)), "160 ms");
        assert_eq!(format_value("audio.mic_delay_ms", &json!(0)), "0 ms");
        assert_eq!(
            format_value("record.encoder.keyframe_interval_secs", &json!(2)),
            "2 s"
        );
        assert_eq!(format_value("soundboard.duck_db", &json!(-6.0)), "-6.0 dB");
        assert_eq!(format_value("soundboard.duck_db", &json!(-6.04)), "-6.0 dB");
        assert_eq!(
            format_value("audio.mic_filters.0.threshold_db", &json!(-18.0)),
            "-18.0 dB"
        );
        assert_eq!(format_value("audio.mic_volume", &json!(0.3)), "30 %");
        assert_eq!(format_value("links.0.codec.quality", &json!(92)), "92 %");
        assert_eq!(format_value("ui.ui_scale", &json!(1.5)), "1.5×");
        assert_eq!(format_value("ui.ui_scale", &json!(1.25)), "1.25×");
        assert_eq!(format_value("video.base_height", &json!(1080)), "1080 px");
        assert_eq!(
            format_value("record.audio_tracks", &json!(3)),
            "Tracks 1, 2"
        );
        assert_eq!(format_value("record.audio_tracks", &json!(1)), "Track 1");
    }

    #[test]
    fn resolutions_get_their_standard_name() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;

        let change = only(&diff(&snapshot, &draft));
        assert_eq!(change.label, "Canvas resolution");
        assert_eq!(change.before.text, "1920 × 1080 (1080p)");
        assert_eq!(change.after.text, "2560 × 1440 (1440p)");

        // A non-standard size shows just the pair, no invented name.
        draft.video.base_width = 1000;
        draft.video.base_height = 1000;
        let change = only(&diff(&snapshot, &draft));
        assert_eq!(change.after.text, "1000 × 1000");

        // Portrait sizes get the vertical name.
        draft.video.base_width = 1080;
        draft.video.base_height = 1920;
        let change = only(&diff(&snapshot, &draft));
        assert_eq!(change.after.text, "1080 × 1920 (vertical 1080p)");
    }

    #[test]
    fn every_enum_uses_the_label_the_dialog_shows() {
        let cases: &[(&str, serde_json::Value, &str)] = &[
            ("stream.encoder.rate_control", json!("Cbr"), "CBR"),
            ("stream.encoder.rate_control", json!("Vbr"), "VBR"),
            (
                "stream.encoder.rate_control",
                json!("Quality"),
                "Constant quality (CRF/CQ)",
            ),
            ("stream.encoder.rate_control", json!("Cqp"), "CQP"),
            (
                "stream.encoder.effort",
                json!("auto"),
                "Auto (follows the target)",
            ),
            ("stream.encoder.effort", json!("quality"), "Quality"),
            (
                "stream.encoder.effort",
                json!("balanced"),
                "Balanced (less GPU)",
            ),
            ("record.audio_codec", json!("Aac"), "AAC"),
            ("record.audio_codec", json!("Opus"), "Opus"),
            ("record.audio_codec", json!("Flac"), "FLAC (lossless)"),
            ("record.audio_codec", json!("Pcm"), "PCM (uncompressed)"),
            ("record.format", json!("Mkv"), "Matroska (.mkv), crash-safe"),
            ("record.format", json!("Mp4"), "MPEG-4 (.mp4)"),
            (
                "record.format",
                json!("FragmentedMp4"),
                "Fragmented MP4 (.mp4), crash-safe",
            ),
            ("record.format", json!("Mov"), "QuickTime (.mov)"),
            ("record.format", json!("MpegTs"), "MPEG-TS (.ts)"),
            ("record.format", json!("Flv"), "FLV (.flv)"),
            ("video.renderer", json!("Auto"), "GPU (fall back to CPU)"),
            ("video.renderer", json!("Cpu"), "CPU only"),
            ("destinations.0.canvas", json!("Main"), "Main canvas"),
            (
                "destinations.0.canvas",
                json!("Vertical"),
                "Vertical canvas",
            ),
            ("cpu_mode", json!("auto"), "Auto (while a game is focused)"),
            ("cpu_mode", json!("always"), "Always"),
            ("cpu_mode", json!("off"), "Off"),
            ("ui.theme", json!("graphite"), "Ferrous"),
            ("ui.theme", json!("glass"), "Studio Glass"),
            ("ui.theme", json!("broadcast"), "Broadcast"),
            ("soundboard.pads.0.mode", json!("OneShot"), "One shot"),
            ("soundboard.pads.0.mode", json!("Loop"), "Loop"),
            ("soundboard.pads.0.mode", json!("Hold"), "Hold"),
            ("soundboard.pads.0.retrigger", json!("Restart"), "Restart"),
            ("soundboard.pads.0.retrigger", json!("Overlap"), "Overlap"),
            (
                "soundboard.pads.0.retrigger",
                json!("StopIfPlaying"),
                "Stop if playing",
            ),
            (
                "links.0.codec.codec",
                json!("jpeg"),
                "JPEG (lowest latency)",
            ),
            ("links.0.codec.codec", json!("lossless"), "Lossless + alpha"),
            (
                "links.0.codec.codec",
                json!("hardware"),
                "Hardware (lowest bandwidth)",
            ),
            ("links.0.target.kind", json!("program"), "Program output"),
            ("links.0.target.kind", json!("scene"), "Scene"),
            ("links.0.target.kind", json!("source"), "Source"),
            (
                "hotkeys.0.action",
                json!("toggle_recording"),
                "Start/Stop Recording",
            ),
            (
                "hotkeys.0.action",
                json!("toggle_streaming"),
                "Start/Stop Streaming",
            ),
            (
                "hotkeys.0.action",
                json!("toggle_replay_buffer"),
                "Start/Stop Replay Buffer",
            ),
            ("hotkeys.0.action", json!("save_replay"), "Save Replay"),
            ("hotkeys.0.action", json!("switch_scene"), "Switch to Scene"),
            (
                "hotkeys.0.action",
                json!("transition"),
                "Studio Mode Transition",
            ),
            (
                "hotkeys.0.action",
                json!("toggle_source_visibility"),
                "Show/Hide Source",
            ),
            ("hotkeys.0.action", json!("toggle_mute"), "Mute/Unmute"),
            (
                "hotkeys.0.action",
                json!("play_sound"),
                "Play Soundboard Pad",
            ),
            (
                "hotkeys.0.action",
                json!("stop_all_sounds"),
                "Stop All Sounds",
            ),
            ("ui.docks.preview", json!("Docked"), "Docked"),
            ("ui.docks.preview", json!("Floating"), "Floating"),
            ("ui.docks.preview", json!("Hidden"), "Hidden"),
        ];
        for (path, value, expected) in cases {
            let text = format_value(path, value);
            assert_eq!(&text, expected, "{path}");
        }

        // The encoder dropdown's selected text comes from the catalog, not the FFmpeg name.
        assert_eq!(
            format_value("stream.encoder.encoder", &json!("h264_nvenc")),
            "NVIDIA NVENC H.264 (h264_nvenc)"
        );
        assert_eq!(
            format_value("stream.encoder.encoder", &json!("libx264")),
            "Software (CPU) H.264 (libx264)"
        );
    }

    #[test]
    fn booleans_read_as_on_and_off() {
        assert_eq!(format_value("video.zero_copy_encoding", &json!(true)), "On");
        assert_eq!(
            format_value("video.zero_copy_encoding", &json!(false)),
            "Off"
        );
        assert_eq!(format_value("remote.enabled", &json!(true)), "On");
    }

    #[test]
    fn a_folder_shows_its_name_and_parent_with_the_full_path_on_hover() {
        let value = value_parts("record.folder", Some(&json!(r"D:\Videos\Ferrous Studio")));
        assert_eq!(value.text, "Videos › Ferrous Studio");
        assert_eq!(value.detail.as_deref(), Some(r"D:\Videos\Ferrous Studio"));
        assert_eq!(
            format_value("ffmpeg_path", &json!("")),
            "auto (next to the app, then PATH)"
        );
    }

    #[test]
    fn hotkeys_read_as_keycaps() {
        let value = value_parts("hotkeys.0.keys", Some(&json!("Ctrl+F9")));
        assert_eq!(value.text, "Ctrl + F9");
        assert_eq!(
            value.keys.as_deref(),
            Some(["Ctrl".to_string(), "F9".to_string()].as_slice())
        );
        assert_eq!(
            format_value("hotkeys.0.keys", &json!("Ctrl+Shift+R")),
            "Ctrl + Shift + R"
        );
    }

    #[test]
    fn lists_say_what_was_added_and_removed() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.hotkeys.push(Hotkey {
            keys: "F9".into(),
            action: HotkeyAction::ToggleRecording,
        });
        draft.hotkeys.push(Hotkey {
            keys: "F10".into(),
            action: HotkeyAction::ToggleStreaming,
        });
        let added = only(&diff(&snapshot, &draft));
        assert_eq!(added.before.text, "0 entries");
        assert_eq!(added.after.text, "2 entries");
        assert_eq!(
            added.note.as_deref(),
            Some("added F9 (Start/Stop Recording), F10 (Start/Stop Streaming)")
        );

        let mut smaller = draft.clone();
        smaller.hotkeys.remove(0);
        let removed = only(&diff(&Baseline::capture(&draft), &smaller));
        assert_eq!(removed.before.text, "2 entries");
        assert_eq!(removed.after.text, "1 entry");
        assert_eq!(
            removed.note.as_deref(),
            Some("removed F9 (Start/Stop Recording)")
        );
    }

    #[test]
    fn a_value_that_returns_to_the_default_says_so() {
        let mut base = Settings::default();
        base.video.fps = 30;
        let snapshot = Baseline::capture(&base);
        let change = only(&diff(&snapshot, &Settings::default()));
        assert_eq!(change.before.text, "30 fps");
        assert_eq!(change.after.text, "60 fps");
        assert_eq!(change.after.hint.as_deref(), Some("back to default"));
        assert_eq!(change.before.hint, None);
    }

    #[test]
    fn a_resolution_pair_reverts_both_leaves() {
        let base = Settings::default();
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        let change = only(&diff(&snapshot, &draft));
        assert_eq!(change.paths, vec!["video.base_width", "video.base_height"]);

        assert!(revert_change(&mut draft, &snapshot, &change));
        assert_eq!(draft.video.base_width, 1920);
        assert_eq!(draft.video.base_height, 1080);
    }

    // -- render proof -------------------------------------------------------------------------

    /// The exact strings the panel draws. `docs/archive/SETTINGS-DIFF.md` pastes these; a screenshot is
    /// compared against them.
    #[test]
    fn the_reference_panel_strings() {
        let mut base = Settings::default();
        base.stream.encoder.bitrate_kbps = 4500;
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();
        draft.stream.encoder.bitrate_kbps = 6000;
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        draft.stream.encoder.rate_control = RateControl::Vbr;

        let changes = diff(&snapshot, &draft);
        let rows: Vec<String> = changes.iter().map(row).collect();
        assert_eq!(
            rows,
            vec![
                "Stream bitrate · 4,500 kbps → 6,000 kbps",
                "Stream rate control · CBR → VBR",
                "Canvas resolution · 1920 × 1080 (1080p) → 2560 × 1440 (1440p)",
            ]
        );
        assert_eq!(
            summary(&changes).to_string(),
            "3 changes · Stream (2) · Video (1)"
        );
    }

    // -- search index -------------------------------------------------------------------------

    fn defaults_json() -> Value {
        serde_json::to_value(Settings::default()).unwrap()
    }

    fn test_field(path: &str, label: &str) -> Field {
        Field {
            key_path: path.to_string(),
            label: label.to_string(),
            section: Section::General,
            paths: vec![path.to_string()],
            keywords: Vec::new(),
        }
    }

    #[test]
    fn every_labelled_field_is_findable_by_label_and_by_path() {
        let fields = index();
        let defaults = defaults_json();
        for (path, label) in LABELS {
            let by_label = search(fields, label, &defaults);
            assert!(
                by_label.hits.iter().any(|hit| hit.field.key_path == *path),
                "label {label:?} did not find {path}"
            );
            let by_path = search(fields, path, &defaults);
            assert!(
                by_path.hits.iter().any(|hit| hit.field.key_path == *path),
                "path {path:?} did not find itself"
            );
        }
    }

    #[test]
    fn the_index_has_no_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for field in index() {
            assert!(
                seen.insert(field.key_path.clone()),
                "{} appears twice",
                field.key_path
            );
        }
    }

    #[test]
    fn nvenc_finds_both_encoder_fields() {
        let mut live = Settings::default();
        live.stream.encoder.encoder = "h264_nvenc".into();
        live.record.encoder.encoder = "h264_nvenc".into();
        let settings = serde_json::to_value(&live).unwrap();

        let results = search(index(), "nvenc", &settings);
        let paths: Vec<&str> = results
            .hits
            .iter()
            .map(|hit| hit.field.key_path.as_str())
            .collect();
        assert!(paths.contains(&"stream.encoder.encoder"));
        assert!(paths.contains(&"record.encoder.encoder"));
        assert!(results
            .hits
            .iter()
            .any(|hit| hit.field.key_path == "stream.encoder.encoder"
                && hit.value == "NVIDIA NVENC H.264 (h264_nvenc)"));
    }

    #[test]
    fn value_synonyms_find_the_fields() {
        let defaults = defaults_json();
        let paths = |query: &str| -> Vec<String> {
            search(index(), query, &defaults)
                .hits
                .iter()
                .map(|hit| hit.field.key_path.clone())
                .collect()
        };
        assert!(paths("1440p").contains(&"video.base_width".to_string()));
        assert!(paths("1440p").contains(&"video.output_width".to_string()));
        assert!(paths("mkv").contains(&"record.format".to_string()));
        assert!(paths("mkv").contains(&"replay.format".to_string()));
        assert!(paths("x264").contains(&"stream.encoder.encoder".to_string()));
        assert!(paths("opus").contains(&"record.audio_codec".to_string()));
    }

    #[test]
    fn a_miss_suggests_the_nearest_label() {
        let defaults = defaults_json();
        let results = search(index(), "bittrate", &defaults);
        assert!(results.hits.is_empty());
        let suggestion = results.suggestion.expect("a suggestion for a typo");
        assert!(
            suggestion.label.to_lowercase().contains("bitrate"),
            "suggested {:?}",
            suggestion.label
        );
        assert_eq!(suggestion.short_label(), "Bitrate");

        let results = search(index(), "zzqxx", &defaults);
        assert!(results.hits.is_empty());
        assert_eq!(results.suggestion, None);
    }

    #[test]
    fn ranking_is_exact_then_prefix_then_substring_then_path() {
        let fields = vec![
            test_field("x.exact", "Bitrate"),
            test_field("x.prefix", "Bitrate target"),
            test_field("x.word", "Stream bitrate"),
            test_field("x.contains", "Audio xbitrate"),
            test_field("x.bitrate_kbps", "Something else"),
        ];
        let results = search(&fields, "bitrate", &Value::Null);
        let order: Vec<(&str, u8)> = results
            .hits
            .iter()
            .map(|hit| (hit.field.key_path.as_str(), hit.score))
            .collect();
        assert_eq!(
            order,
            vec![
                ("x.exact", 0),
                ("x.prefix", 1),
                ("x.word", 2),
                ("x.contains", 3),
                ("x.bitrate_kbps", 6),
            ]
        );
    }

    #[test]
    fn search_ignores_case_and_accents() {
        let defaults = defaults_json();
        assert!(!search(index(), "BITRATE", &defaults).hits.is_empty());
        let accented = search(index(), "Interfáce", &defaults);
        assert!(accented
            .hits
            .iter()
            .any(|hit| hit.field.key_path == "ui.theme"));
    }

    #[test]
    fn example_queries_document_the_wording() {
        let mut live = Settings::default();
        live.stream.encoder.bitrate_kbps = 4500;
        live.stream.encoder.encoder = "h264_nvenc".into();
        live.record.encoder.encoder = "h264_nvenc".into();
        live.video.base_width = 2560;
        live.video.base_height = 1440;
        live.video.output_width = 2560;
        live.video.output_height = 1440;
        let settings = serde_json::to_value(&live).unwrap();

        let lines = |query: &str| -> Vec<String> {
            search(index(), query, &settings)
                .hits
                .iter()
                .map(|hit| {
                    format!(
                        "{} · {}  {}",
                        hit.field.section.label(),
                        hit.field.short_label(),
                        hit.value
                    )
                })
                .collect()
        };

        assert_eq!(
            lines("bitrate")[..4].to_vec(),
            vec![
                "Stream · Bitrate  4,500 kbps",
                "Recording · Bitrate  40,000 kbps",
                "Stream · Audio bitrate  160 kbps",
                "Recording · Audio bitrate  192 kbps",
            ]
        );
        assert_eq!(
            lines("nvenc")[..2].to_vec(),
            vec![
                "Stream · Encoder  NVIDIA NVENC H.264 (h264_nvenc)",
                "Recording · Encoder  NVIDIA NVENC H.264 (h264_nvenc)",
            ]
        );
        assert_eq!(
            lines("1440p")[..2].to_vec(),
            vec![
                "Video · Canvas resolution  2560 × 1440 (1440p)",
                "Video · Output resolution  2560 × 1440 (1440p)",
            ]
        );
    }

    #[test]
    fn result_values_come_from_the_formatter() {
        let mut live = Settings::default();
        live.stream.encoder.bitrate_kbps = 4500;
        live.stream.encoder.encoder = "h264_nvenc".into();
        live.video.base_width = 2560;
        live.video.base_height = 1440;
        let settings = serde_json::to_value(&live).unwrap();

        let bitrate = search(index(), "bitrate", &settings);
        let hit = bitrate
            .hits
            .iter()
            .find(|hit| hit.field.key_path == "stream.encoder.bitrate_kbps")
            .expect("stream bitrate hit");
        assert_eq!(hit.value, "4,500 kbps");
        assert_eq!(
            format!(
                "{} · {}",
                hit.field.section.label(),
                hit.field.short_label()
            ),
            "Stream · Bitrate"
        );

        let nvenc = search(index(), "nvenc", &settings);
        let hit = nvenc
            .hits
            .iter()
            .find(|hit| hit.field.key_path == "stream.encoder.encoder")
            .expect("encoder hit");
        assert_eq!(hit.value, "NVIDIA NVENC H.264 (h264_nvenc)");
        assert_eq!(
            format!(
                "{} · {}",
                hit.field.section.label(),
                hit.field.short_label()
            ),
            "Stream · Encoder"
        );

        let resolution = search(index(), "resolution", &settings);
        let hit = resolution
            .hits
            .iter()
            .find(|hit| hit.field.key_path == "video.base_width")
            .expect("canvas resolution hit");
        assert_eq!(hit.value, "2560 × 1440 (1440p)");
    }

    /// The Settings window's diff is cached: an idle frame compares the draft and serializes
    /// nothing; a touched widget recomputes once; a new baseline recomputes once even without an
    /// edit.
    #[test]
    fn the_cached_diff_runs_once_per_change_not_per_frame() {
        let base = Settings::default();
        let baseline = Baseline::capture(&base);
        let mut live = base.clone();
        live.ui.max_fps = 120;
        let mut cache = CachedDiff::default();

        let first = cache.take(&baseline, &live);
        assert_eq!(first.len(), 1);
        assert_eq!(cache.rebuilds(), 1);
        cache.restore(first);

        for _ in 0..10 {
            let again = cache.take(&baseline, &live);
            assert_eq!(again.len(), 1, "the cached rows are unchanged");
            cache.restore(again);
        }
        assert_eq!(cache.rebuilds(), 1, "an idle frame does not diff");

        live.ui.max_fps = 240;
        let changed = cache.take(&baseline, &live);
        assert_eq!(changed.len(), 1);
        assert!(
            changed[0].after.text.contains("240"),
            "{:?}",
            changed[0].after.text
        );
        assert_eq!(cache.rebuilds(), 2, "a touched widget diffs once");
        cache.restore(changed);

        let fresh = Baseline::capture(&live);
        let _ = cache.take(&fresh, &live);
        assert_eq!(cache.rebuilds(), 3, "a new baseline recomputes");
    }

    /// Before/after of one Settings pass on a 3.1 KB document: the old path serialised the draft
    /// and walked the tree; the cached path compares the typed draft (and does nothing when equal).
    #[test]
    fn settings_diff_cost_per_pass() {
        let base = Settings::default();
        let baseline = Baseline::capture(&base);
        let mut live = base.clone();
        live.ui.max_fps = 120;
        const PASSES: u32 = 200;

        let started = std::time::Instant::now();
        for _ in 0..PASSES {
            let changes = diff(&baseline, &live);
            std::hint::black_box(&changes);
        }
        let before = started.elapsed().as_secs_f64() * 1e6 / f64::from(PASSES);

        let mut cache = CachedDiff::default();
        let first = cache.take(&baseline, &live);
        cache.restore(first);
        let started = std::time::Instant::now();
        for _ in 0..PASSES {
            let changes = cache.take(&baseline, &live);
            cache.restore(changes);
        }
        let after = started.elapsed().as_secs_f64() * 1e6 / f64::from(PASSES);

        let doc = serde_json::to_string(&live).map(|s| s.len()).unwrap_or(0);
        println!(
            "settings diff: {before:.2} us/pass before, {after:.3} us/pass idle after \
             ({doc} B document, {PASSES} passes)"
        );
        assert!(after < before, "the cached path must be cheaper");
    }
}
