//! Scene and source editing.
//!
//! The handle keeps the authoritative [`SceneCollection`] (loaded through
//! [`crate::ferrous_engine_set_collection`]). Every mutation here:
//!
//! 1. validates the index/id and the caller's JSON;
//! 2. applies the change to a *copy* of the collection;
//! 3. publishes the copy through `Engine::set_scenes` (the same path as
//!    `ferrous_engine_set_collection`);
//! 4. only then replaces the authoritative copy.
//!
//! Steps 3 and 4 are synchronous: when the call returns `FERROUS_OK` the FFI and the engine both
//! hold the new collection. The render thread observes it on its next frame, so pixels are still
//! produced asynchronously. A rejected edit never changes either copy.
//!
//! All calls are cheap: they clone the collection once and take the engine lock only for the
//! short `Arc` swap. They return `FERROUS_E_AGAIN` while an async start is in flight,
//! `FERROUS_E_BUSY` while a synchronous settings apply owns the engine, and
//! `FERROUS_E_NOT_RUNNING` after a failed start.
//!
//! Source ids are the stable `u64` [`ferrous_core::SceneItem::id`] values from the model. Adding
//! a source allocates a fresh id; renaming, reconfiguring, moving and hiding keep it. The same id
//! may be used by a `Clone` source in another scene.
//!
//! `ferrous_scene_save` remains unsupported: the FFI owns no collection file. The shell already
//! has the active path and can write the JSON returned by
//! [`crate::ferrous_engine_collection_json`].

use std::ffi::c_char;

use ferrous_core::{BlendMode, ScaleFilter, SceneCollection, SceneItem, SourceConfig, Transform};
use serde::{Deserialize, Serialize};

use crate::engine::{as_ref, remember_error, EngineSlot, FerrousEngine};
use crate::error::{begin, guard, FerrousCode, FERROUS_E_INVALID, FERROUS_OK};
use crate::strings::{input_str, write_optional_string, write_string};

/// The fields of a `SceneItem` the Qt shell may change through `item_json`.
///
/// Every field is optional: `ferrous_source_add_json` fills missing values with model defaults
/// (the source kind's label as the name, `visible: true`, an identity transform), while
/// `ferrous_source_update_json` leaves missing fields unchanged. `transform` is itself a patch,
/// so a caller can change one of `crop`/`opacity`/`x`/… without resending the whole transform.
/// The six per-source audio keys (`audio_volume`, `audio_muted`, `audio_balance`, `audio_tracks`,
/// `audio_monitor`, `audio_sync_ms`) are part of this patch, validated, written to the live
/// channel and persisted in the item. Unknown keys are ignored, so a full `SceneItem` JSON object
/// also works.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ItemPatch {
    name: Option<String>,
    source: Option<SourceConfig>,
    visible: Option<bool>,
    locked: Option<bool>,
    keep_running: Option<bool>,
    transform: Option<TransformPatch>,
    /// Replaces the whole video filter chain when present.
    #[serde(default)]
    video_filters: Option<ferrous_core::filters::VideoFilters>,
    /// Replaces the whole audio filter chain when present.
    #[serde(default)]
    audio_filters: Option<ferrous_core::filters::AudioFilters>,
    /// Per-source audio (the `SceneItem.audio_*` block). Every field is optional; each one that
    /// is present is validated (range/type) and written to the item and its live channel, and
    /// persisted with the collection.
    ///
    /// The numbers are parsed as `f64`/`i64` so an out-of-range or negative value is a named
    /// range error (`FERROUS_E_INVALID`, e.g. "audio_volume must be …") instead of a generic
    /// serde type error.
    audio_volume: Option<f64>,
    audio_muted: Option<bool>,
    audio_balance: Option<f64>,
    audio_tracks: Option<i64>,
    audio_monitor: Option<i64>,
    audio_sync_ms: Option<i64>,
    /// The group this item belongs to: the id of a `{"kind":"group"}` item in the same scene, or
    /// `0` for top level. Sets membership **only**: the item's placement is kept as written and now
    /// means "relative to that group", so the picture can jump. To move an item in or out of a
    /// group without it moving on screen use `ferrous_source_set_parent`. Refused when the parent
    /// is not a group of the same scene, would put a group inside itself, or is nested too deep.
    parent: Option<u64>,
    /// Collapse state of a group row in the Sources panel (not used for drawing).
    collapsed: Option<bool>,
}

impl ItemPatch {
    /// Whether the patch touches the per-source audio block (so the live channel is updated too).
    fn touches_audio(&self) -> bool {
        self.audio_volume.is_some()
            || self.audio_muted.is_some()
            || self.audio_balance.is_some()
            || self.audio_tracks.is_some()
            || self.audio_monitor.is_some()
            || self.audio_sync_ms.is_some()
    }

    /// Validates the audio fields on top of `base`. Out-of-range values are refused with the
    /// field's JSON name; nothing is clamped, unlike the channel setters (OBS clients expect
    /// those to clamp).
    fn audio(&self, base: AudioValues) -> Result<AudioValues, String> {
        let mut values = base;
        if let Some(volume) = self.audio_volume {
            if !volume.is_finite() || !(0.0..=2.0).contains(&volume) {
                return Err("audio_volume must be a finite number between 0.0 and 2.0".into());
            }
            values.volume = volume as f32;
        }
        if let Some(muted) = self.audio_muted {
            values.muted = muted;
        }
        if let Some(balance) = self.audio_balance {
            if !balance.is_finite() || !(-1.0..=1.0).contains(&balance) {
                return Err("audio_balance must be a finite number between -1.0 and 1.0".into());
            }
            values.balance = balance as f32;
        }
        if let Some(tracks) = self.audio_tracks {
            if !(0..=0x3f).contains(&tracks) {
                return Err(
                    "audio_tracks must be a mask between 0 and 63 (bit 0 = track 1)".into(),
                );
            }
            values.tracks = tracks as u32;
        }
        if let Some(monitor) = self.audio_monitor {
            if !(0..=2).contains(&monitor) {
                return Err(
                    "audio_monitor must be 0 (off), 1 (monitor only) or 2 (monitor and output)"
                        .into(),
                );
            }
            values.monitor = monitor as u8;
        }
        if let Some(ms) = self.audio_sync_ms {
            if !(0..=5000).contains(&ms) {
                return Err("audio_sync_ms must be between 0 and 5000 milliseconds".into());
            }
            values.sync_ms = ms as u32;
        }
        Ok(values)
    }
}

/// The item's per-source audio block, validated and ready for the item and its channel.
#[derive(Clone, Copy, Debug, PartialEq)]
struct AudioValues {
    volume: f32,
    muted: bool,
    balance: f32,
    tracks: u32,
    monitor: u8,
    sync_ms: u32,
}

impl AudioValues {
    /// The model defaults a fresh item starts from (`SceneItem`'s own defaults).
    const DEFAULTS: Self = Self {
        volume: 1.0,
        muted: false,
        balance: 0.0,
        tracks: 1,
        monitor: 0,
        sync_ms: 0,
    };

    fn of(item: &SceneItem) -> Self {
        Self {
            volume: item.audio_volume,
            muted: item.audio_muted,
            balance: item.audio_balance,
            tracks: item.audio_tracks,
            monitor: item.audio_monitor,
            sync_ms: item.audio_sync_ms,
        }
    }

    /// Writes the block into the item (the persisted mirror).
    fn store(self, item: &mut SceneItem) {
        item.audio_volume = self.volume;
        item.audio_muted = self.muted;
        item.audio_balance = self.balance;
        item.audio_tracks = self.tracks;
        item.audio_monitor = self.monitor;
        item.audio_sync_ms = self.sync_ms;
    }
}

/// Optional transform fields. JSON numbers are validated (finite, opacity in `0.0..=1.0`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct TransformPatch {
    x: Option<f32>,
    y: Option<f32>,
    scale_x: Option<f32>,
    scale_y: Option<f32>,
    crop: Option<[u32; 4]>,
    opacity: Option<f32>,
    rotation: Option<f32>,
    scale_filter: Option<ScaleFilter>,
    blend: Option<BlendMode>,
}

impl TransformPatch {
    /// Applies the provided fields on top of `base`.
    fn apply(self, base: Transform) -> Result<Transform, String> {
        let mut transform = base;
        if let Some(value) = self.x {
            require_finite(value, "x")?;
            transform.x = value;
        }
        if let Some(value) = self.y {
            require_finite(value, "y")?;
            transform.y = value;
        }
        if let Some(value) = self.scale_x {
            require_finite(value, "scale_x")?;
            transform.scale_x = value;
        }
        if let Some(value) = self.scale_y {
            require_finite(value, "scale_y")?;
            transform.scale_y = value;
        }
        if let Some(value) = self.rotation {
            require_finite(value, "rotation")?;
            transform.rotation = value;
        }
        if let Some(value) = self.opacity {
            require_finite(value, "opacity")?;
            if !(0.0..=1.0).contains(&value) {
                return Err("transform.opacity must be between 0.0 and 1.0".to_string());
            }
            transform.opacity = value;
        }
        if let Some(value) = self.crop {
            transform.crop = value;
        }
        if let Some(value) = self.scale_filter {
            transform.scale_filter = value;
        }
        if let Some(value) = self.blend {
            transform.blend = value;
        }
        Ok(transform)
    }
}

fn require_finite(value: f32, field: &str) -> Result<(), String> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(format!("transform.{field} must be a finite number"))
    }
}

/// Parses `item_json`, recording a precise message on failure.
fn parse_item_patch(handle: &FerrousEngine, text: &str) -> Result<ItemPatch, FerrousCode> {
    let patch: ItemPatch = serde_json::from_str(text).map_err(|err| {
        remember_error(handle, format!("invalid source item JSON: {err}"));
        FERROUS_E_INVALID
    })?;
    // An OBS plugin's `settings` is a JSON *string* inside the JSON: a typo there parses here and
    // fails much later, inside the source, where nobody sees it. Refuse it now, before anything is
    // stored, with the parser's own message.
    if let Some(SourceConfig::ObsPlugin { settings, .. }) = &patch.source {
        if let Err(message) = ferrous_obs::parse_settings(settings) {
            return Err(remember_invalid(handle, message));
        }
    }
    Ok(patch)
}

/// Where `id` lives in the collection: (scene index, item index).
fn locate(collection: &SceneCollection, id: u64) -> Option<(usize, usize)> {
    collection
        .scenes
        .iter()
        .enumerate()
        .find_map(|(scene, items)| {
            items
                .items
                .iter()
                .position(|item| item.id == id)
                .map(|item| (scene, item))
        })
}

/// Allocates an id the collection does not use yet.
///
/// `SceneCollection::alloc_id` is the model's own counter, but a collection deserialised from
/// shell JSON may carry a missing/low `next_id` (the field is private and defaults to 0 when the
/// shell omits it). Skipping used ids here keeps ids stable and unique without touching the
/// model. The loop is bounded by the number of existing items plus two (the `0` skip and the
/// first free id).
fn alloc_unique_id(collection: &mut SceneCollection) -> Result<u64, ()> {
    let existing: usize = collection
        .scenes
        .iter()
        .map(|scene| scene.items.len())
        .sum();
    for _ in 0..existing.saturating_add(2) {
        let id = collection.alloc_id();
        if id != 0 && locate(collection, id).is_none() {
            return Ok(id);
        }
    }
    Err(())
}

/// Builds a fresh item. Missing `item_json` fields take the model defaults.
fn build_item(id: u64, patch: ItemPatch, source: SourceConfig) -> Result<SceneItem, String> {
    // Validate the audio block before any of `patch` is moved into the item.
    let audio = patch.audio(AudioValues::DEFAULTS)?;
    let transform = patch
        .transform
        .unwrap_or_default()
        .apply(Transform::default())?;
    Ok(SceneItem {
        id,
        name: patch
            .name
            .unwrap_or_else(|| source.kind_label().to_string()),
        source,
        visible: patch.visible.unwrap_or(true),
        locked: patch.locked.unwrap_or(false),
        keep_running: patch.keep_running.unwrap_or(false),
        transform,
        // `add` accepts the same item JSON as `update`, so a duplicated source keeps its filters.
        video_filters: patch.video_filters.unwrap_or_default(),
        audio_filters: patch.audio_filters.unwrap_or_default(),
        audio_tracks: audio.tracks,
        audio_monitor: audio.monitor,
        audio_volume: audio.volume,
        audio_muted: audio.muted,
        audio_balance: audio.balance,
        audio_sync_ms: audio.sync_ms,
        pending_layout: None,
        color: None,
        show_transition: None,
        hide_transition: None,
        // Membership is checked against the target scene by `ferrous_source_add_json` (the whole
        // collection is validated before an edit is stored), `0` meaning top level.
        parent: patch.parent.filter(|p| *p != 0),
        collapsed: patch.collapsed.unwrap_or(false),
    })
}

/// Adds a scene at the end. `*out_index` receives its index on success.
///
/// The new scene becomes the last scene; the active scene is unchanged. `name` may be empty
/// (the model allows it). On failure `*out_index` is set to 0.
///
/// # Safety
/// `handle` must be live; `name` must be NUL-terminated UTF-8; `out_index` writable or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_add(
    handle: *mut FerrousEngine,
    name: *const c_char,
    out_index: *mut u32,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out_index.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_index = 0 };
        }
        // SAFETY: the pointer contracts are the caller's.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let name = match unsafe { input_str(name) } {
            Ok(name) => name,
            Err(code) => return code,
        };
        let name = name.to_owned();
        match handle
            .inner
            .mutate_collection(|collection| Ok(collection.add_scene(name)))
        {
            Ok(index) => {
                if !out_index.is_null() {
                    // SAFETY: writable per the contract.
                    unsafe { *out_index = index.min(u32::MAX as usize) as u32 };
                }
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Removes the scene at `index`.
///
/// A collection always keeps at least one scene, so removing the only scene returns
/// `FERROUS_E_INVALID` and changes nothing. The active scene is preserved by identity: removing
/// a scene before it decrements `current`, and removing the active scene activates the scene that
/// slides into its place (or the new last scene).
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_remove(
    handle: *mut FerrousEngine,
    index: u32,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let index = index as usize;
        match handle.inner.mutate_collection(|collection| {
            let count = collection.scenes.len();
            if index >= count {
                return Err(remember_invalid(
                    handle,
                    format!("scene index {index} is out of range ({count} scenes)"),
                ));
            }
            if count <= 1 {
                return Err(remember_invalid(
                    handle,
                    "cannot remove the last scene; a collection needs at least one",
                ));
            }
            collection.scenes.remove(index);
            if index < collection.current {
                collection.current -= 1;
            } else if collection.current >= collection.scenes.len() {
                collection.current = collection.scenes.len() - 1;
            }
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Renames the scene at `index` and rewrites every nested-scene item that referred to it.
///
/// Nested scenes are referenced by **name** (`SourceConfig::Scene`), so the rename also retargets
/// every reference to the old name; clone references are item ids and are untouched. Renaming to
/// the name of another scene is refused (`FERROUS_E_INVALID`, message through
/// `ferrous_engine_last_error`) because two scenes with one name would make the references
/// ambiguous. An out-of-range index is refused the same way. A rejected rename changes nothing.
///
/// # Safety
/// `handle` must be live; `name` must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_rename(
    handle: *mut FerrousEngine,
    index: u32,
    name: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let name = match unsafe { input_str(name) } {
            Ok(name) => name,
            Err(code) => return code,
        };
        let name = name.to_owned();
        let index = index as usize;
        match handle.inner.mutate_collection(|collection| {
            collection
                .rename_scene(index, name)
                .map(|_| ())
                .map_err(|message| remember_invalid(handle, message))
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Moves the scene at `from` so it ends up at `to` (both are indices in the current list).
///
/// The active scene follows its scene: moving the active scene changes `current` to `to`, and
/// moving another scene across it adjusts `current` so the same scene stays live. `from == to`
/// is a successful no-op. Out-of-range indices return `FERROUS_E_INVALID` and change nothing.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_move(
    handle: *mut FerrousEngine,
    from: u32,
    to: u32,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let from = from as usize;
        let to = to as usize;
        match handle.inner.mutate_collection(|collection| {
            let count = collection.scenes.len();
            if from >= count || to >= count {
                return Err(remember_invalid(
                    handle,
                    format!("scene move {from} -> {to} is out of range ({count} scenes)"),
                ));
            }
            if from == to {
                return Ok(());
            }
            let current = collection.current;
            let scene = collection.scenes.remove(from);
            collection.scenes.insert(to, scene);
            collection.current = if from == current {
                to
            } else if from < current && to >= current {
                current - 1
            } else if from > current && to <= current {
                current + 1
            } else {
                current
            };
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Makes `index` the program (live) scene.
///
/// The engine reads `SceneCollection::current` on its next render frame.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_set_current(
    handle: *mut FerrousEngine,
    index: u32,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let index = index as usize;
        match handle.inner.mutate_collection(|collection| {
            if index >= collection.scenes.len() {
                return Err(remember_invalid(
                    handle,
                    format!(
                        "scene index {index} is out of range ({} scenes)",
                        collection.scenes.len()
                    ),
                ));
            }
            collection.current = index;
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Saves the collection to the active collection file.
///
/// **Not implemented in the FFI.** The handle does not know the shell's active collection path
/// (the shell owns `collections/*.json` and `active.json`), so writing here would either touch a
/// path the shell did not choose or duplicate the library layer. The shell should write the
/// string returned by [`crate::ferrous_engine_collection_json`] atomically and keep its backup,
/// exactly as `ferrous_core::SceneCollection::save` does. Returns `FERROUS_E_UNSUPPORTED`.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_save(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        remember_error(
            handle,
            "ferrous_scene_save needs the shell's active collection path; write \
             ferrous_engine_collection_json instead"
                .to_string(),
        );
        crate::error::FERROUS_E_UNSUPPORTED
    })
}

/// Adds a source from `item_json` to the end of scene `scene`; `*out_id` receives its stable id.
///
/// `item_json` is an object such as
/// `{"name":"Camera","source":{"kind":"color","bgra":[0,0,255,255],"width":640,"height":360},
/// "visible":true,"transform":{"x":100,"y":50,"opacity":0.8}}`. `source` is required; every
/// other field is optional (name defaults to the source kind's label, `visible` to true, the
/// transform to the identity, both filter chains to empty). Unknown fields are ignored. On
/// failure `*out_id` is set to 0.
///
/// A `Scene` source is accepted when it would not close a nesting cycle. A cycle (including a
/// scene nesting itself) returns `FERROUS_E_INVALID`, the message through
/// `ferrous_engine_last_error` names the scenes and the path, and nothing changes.
///
/// # Safety
/// `handle` must be live; `item_json` must be NUL-terminated UTF-8; `out_id` writable or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_add_json(
    handle: *mut FerrousEngine,
    scene: u32,
    item_json: *const c_char,
    out_id: *mut u64,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out_id.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_id = 0 };
        }
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let text = match unsafe { input_str(item_json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let patch = match parse_item_patch(handle, text) {
            Ok(patch) => patch,
            Err(code) => return code,
        };
        let Some(source) = patch.source.clone() else {
            return remember_invalid(handle, "item_json must contain a \"source\" object");
        };
        // Validate the transform before taking any lock; build_item also handles defaults.
        if let Some(transform) = patch.transform.as_ref() {
            if let Err(message) = transform.clone().apply(Transform::default()) {
                return remember_invalid(handle, message);
            }
        }
        let scene_index = scene as usize;
        match handle.inner.mutate_collection(|collection| {
            if scene_index >= collection.scenes.len() {
                return Err(remember_invalid(
                    handle,
                    format!(
                        "scene index {scene_index} is out of range ({} scenes)",
                        collection.scenes.len()
                    ),
                ));
            }
            let id = alloc_unique_id(collection)
                .map_err(|()| remember_invalid(handle, "could not allocate a unique source id"))?;
            let item = match build_item(id, patch, source) {
                Ok(item) => item,
                Err(message) => return Err(remember_invalid(handle, message)),
            };
            if let SourceConfig::Scene { name } = &item.source {
                if let Some(cycle) = collection.would_cycle(scene_index, name) {
                    let own = &collection.scenes[scene_index].name;
                    let message = cycle_message(own, name, &cycle);
                    return Err(remember_invalid(handle, message));
                }
            }
            collection.scenes[scene_index].items.push(item);
            Ok(id)
        }) {
            Ok(id) => {
                if !out_id.is_null() {
                    // SAFETY: writable per the contract.
                    unsafe { *out_id = id };
                }
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Updates a source's item description.
///
/// The id comes from the `id` argument, not from `item_json`; the item keeps its id, position
/// and scene. Only the fields present in `item_json` change:
/// `name`, `source` (a whole `SourceConfig`, e.g. a new display/colour/audio variant), `visible`,
/// `locked`, `keep_running`, `video_filters`, `audio_filters`, and `transform`, plus the
/// per-source audio block: `audio_volume` (0.0…2.0), `audio_muted`, `audio_balance` (−1.0…1.0),
/// `audio_tracks` (0…63), `audio_monitor` (0…2) and `audio_sync_ms` (0…5000). `transform` is
/// itself partial, so `{"transform":{"crop":[10,20,30,40]}}` or `{"transform":{"opacity":0.5}}`
/// changes only those fields. The two filter keys replace the *whole* chain when present (they
/// are not merged item by item), and omitting them leaves the stored chains untouched. Each
/// entry is a `ferrous_core::filters::Filter`: `{"kind":..., "enabled":..., <settings>}`.
/// An audio value outside its range is `FERROUS_E_INVALID` with a message naming the field, and
/// nothing changes; a valid one is written to the item, persisted with the collection and
/// mirrored onto the source's live channel if it is running.
/// Unknown fields are ignored. An unknown id returns `FERROUS_E_INVALID` and changes nothing.
/// Replacing `source` with a `Scene` that would close a nesting cycle is refused the same way,
/// and the message names the path.
///
/// # Safety
/// `handle` must be live; `item_json` must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_update_json(
    handle: *mut FerrousEngine,
    id: u64,
    item_json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let text = match unsafe { input_str(item_json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let patch = match parse_item_patch(handle, text) {
            Ok(patch) => patch,
            Err(code) => return code,
        };
        // Read before `patch` is partially moved into the closure.
        let touched_audio = patch.touches_audio();
        match handle.inner.mutate_collection(|collection| {
            let (scene, index) = locate(collection, id)
                .ok_or_else(|| remember_invalid(handle, format!("source id {id} was not found")))?;
            // Retargeting a nested scene may close a cycle; check before touching the item.
            if let Some(SourceConfig::Scene { name }) = &patch.source {
                if let Some(cycle) = collection.would_cycle(scene, name) {
                    let own = &collection.scenes[scene].name;
                    let message = cycle_message(own, name, &cycle);
                    return Err(remember_invalid(handle, message));
                }
            }
            let item = &mut collection.scenes[scene].items[index];
            // Validate the audio block before anything is moved (a range error names the field).
            let audio = patch
                .audio(AudioValues::of(item))
                .map_err(|message| remember_invalid(handle, message))?;
            audio.store(item);
            if let Some(name) = patch.name {
                item.name = name;
            }
            if let Some(source) = patch.source {
                item.source = source;
            }
            if let Some(visible) = patch.visible {
                item.visible = visible;
            }
            if let Some(locked) = patch.locked {
                item.locked = locked;
            }
            if let Some(keep_running) = patch.keep_running {
                item.keep_running = keep_running;
            }
            if let Some(video) = patch.video_filters {
                item.video_filters = video;
            }
            if let Some(audio) = patch.audio_filters {
                item.audio_filters = audio;
            }
            if let Some(transform) = patch.transform {
                item.transform = transform
                    .apply(item.transform)
                    .map_err(|message| remember_invalid(handle, message))?;
            }
            if let Some(collapsed) = patch.collapsed {
                item.collapsed = collapsed;
            }
            if let Some(parent) = patch.parent {
                // Through the model so the same rules apply as for `ferrous_source_set_parent`
                // (same scene, no cycle, depth), without re-basing the placement.
                collection
                    .set_parent(id, (parent != 0).then_some(parent), false)
                    .map_err(|message| remember_invalid(handle, message))?;
            }
            Ok(audio)
        }) {
            Ok(audio) => {
                if touched_audio {
                    apply_live_audio(handle, id, audio);
                }
                FERROUS_OK
            }
            Err(code) => code,
        }
    })
}

/// Mirrors an item's audio block onto its live mixer channel when the source is running.
///
/// This is a best-effort immediate effect: the engine's sync pass applies the same block on its
/// next frame (the item changed, so the change guard lets it through). A stopped source has no
/// channel; its values are stored in the item and applied when it starts. An engine that is
/// starting or busy is not an error here — the item is the durable write — and this path touches
/// no error state, so a successful patch cannot report a stale busy message.
fn apply_live_audio(handle: &FerrousEngine, id: u64, audio: AudioValues) {
    let Some(engine) = handle.inner.engine.try_lock() else {
        return;
    };
    let EngineSlot::Running(engine) = &*engine else {
        return;
    };
    let Some(channel) = engine.mixer().channel(&format!("source-{id}")) else {
        return;
    };
    // The groups above a member scale and mute it; the item itself keeps its own values.
    let (group_volume, group_muted) = handle
        .inner
        .with_collection(|c| c.group_audio().get(&id).copied())
        .unwrap_or((1.0, false));
    channel.set_volume((audio.volume * group_volume).clamp(0.0, 2.0));
    channel.set_balance(audio.balance);
    channel.set_muted(audio.muted || group_muted);
    channel.set_tracks(audio.tracks);
    channel.set_monitor(match audio.monitor {
        1 => ferrous_audio::MonitorMode::MonitorOnly,
        2 => ferrous_audio::MonitorMode::MonitorAndOutput,
        _ => ferrous_audio::MonitorMode::Off,
    });
    channel.set_delay_ms(audio.sync_ms);
}

/// Removes a source by its stable item id.
///
/// Its vertical-canvas placement is removed with it. Other sources are untouched: a `Clone` that
/// pointed at the removed id keeps that id and is **not** retargeted or cleared. The engine draws
/// nothing for such a clone (there is no error channel for one layer; no source error is set), so
/// the shell should flag the row; the scene doctor reports it as `clone_source_missing`. An unknown
/// id returns `FERROUS_E_INVALID` and changes nothing.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_remove(handle: *mut FerrousEngine, id: u64) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle.inner.mutate_collection(|collection| {
            // A group takes its members (and theirs) with it, as in OBS; everything else removes
            // just itself. Their vertical placements go too.
            collection
                .remove_item(id)
                .ok_or_else(|| remember_invalid(handle, format!("source id {id} was not found")))?;
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Moves a source to `scene`/`index`.
///
/// `index` is the destination in the final list: 0..=length, where `length` appends. Moving
/// within a scene therefore removes first and inserts second. The id and the active scene do not
/// change. Moving to another scene drops the source's vertical placement (the new scene uses its
/// automatic layout). An unknown id, unknown scene or out-of-range index returns
/// `FERROUS_E_INVALID` and changes nothing.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_move(
    handle: *mut FerrousEngine,
    id: u64,
    scene: u32,
    index: u32,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let target = scene as usize;
        let target_index = index as usize;
        match handle.inner.mutate_collection(|collection| {
            let (from_scene, from_item) = locate(collection, id)
                .ok_or_else(|| remember_invalid(handle, format!("source id {id} was not found")))?;
            if target >= collection.scenes.len() {
                return Err(remember_invalid(
                    handle,
                    format!(
                        "scene index {target} is out of range ({} scenes)",
                        collection.scenes.len()
                    ),
                ));
            }
            if from_scene != target {
                // A group and its members stay in one scene. A member leaving takes its picture
                // with it (placement re-based to top level); a group with members cannot go.
                if !collection.descendants(id).is_empty() {
                    return Err(remember_invalid(
                        handle,
                        format!(
                            "source id {id} is a group with members; move or remove its members \
                             first (a group and its members stay in one scene)"
                        ),
                    ));
                }
                if collection.scenes[from_scene].items[from_item]
                    .parent
                    .is_some()
                {
                    collection
                        .set_parent(id, None, true)
                        .map_err(|message| remember_invalid(handle, message))?;
                }
            }
            let item = collection.scenes[from_scene].items.remove(from_item);
            if from_scene != target {
                collection.scenes[from_scene]
                    .vertical
                    .retain(|placement| placement.item_id != id);
            }
            let length = collection.scenes[target].items.len();
            if target_index > length {
                return Err(remember_invalid(
                    handle,
                    format!("source index {target_index} is out of range (0..={length})"),
                ));
            }
            collection.scenes[target].items.insert(target_index, item);
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Shows or hides a source. Any non-zero `visible` value means visible.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_set_visible(
    handle: *mut FerrousEngine,
    id: u64,
    visible: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let visible = visible != 0;
        match handle.inner.mutate_collection(|collection| {
            let (scene, item) = locate(collection, id)
                .ok_or_else(|| remember_invalid(handle, format!("source id {id} was not found")))?;
            collection.scenes[scene].items[item].visible = visible;
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Locks or unlocks a source. A locked source cannot be moved or resized in the editor; the
/// renderer ignores the flag, so it never changes the picture.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_set_locked(
    handle: *mut FerrousEngine,
    id: u64,
    locked: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let locked = locked != 0;
        match handle.inner.mutate_collection(|collection| {
            let (scene, item) = locate(collection, id)
                .ok_or_else(|| remember_invalid(handle, format!("source id {id} was not found")))?;
            collection.scenes[scene].items[item].locked = locked;
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}
/// Moves a source into a group, or out of one.
///
/// `parent_id` is the id of a `{"kind":"group"}` item **in the same scene**, or `0` for top level.
/// A non-zero `keep_visual` rewrites the item's placement so it stays where it appears on screen
/// (what a drag in the Sources panel wants: a member dragged out of a moved or scaled group must
/// not jump); zero keeps the placement as written, which now means "relative to the new group".
///
/// The item keeps its place in the list, which is its draw order inside the group. Refused with
/// `FERROUS_E_INVALID` and a message through `ferrous_engine_last_error`, changing nothing: an
/// unknown id, a parent that is not a group of the same scene, an item put inside itself or its own
/// member, and a chain deeper than 16. An item's vertical placement is dropped (members follow
/// their group on the vertical canvas). Moving a group moves its members with it by construction
/// (they follow the group's position in the draw order).
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_set_parent(
    handle: *mut FerrousEngine,
    id: u64,
    parent_id: u64,
    keep_visual: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle.inner.mutate_collection(|collection| {
            collection
                .set_parent(id, (parent_id != 0).then_some(parent_id), keep_visual != 0)
                .map_err(|message| remember_invalid(handle, message))
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Reads a source's current size and last error.
///
/// `width`/`height` receive the source's native size as last reported by the render thread, or
/// 0/0 when it has not produced a frame yet. `out_error` receives a Rust-owned UTF-8 string when
/// the engine reported a source error, otherwise null; free it with `ferrous_string_free`.
///
/// The id is validated against the collection first (`FERROUS_E_INVALID` for an unknown source).
/// The size/error read then follows engine availability: `FERROUS_E_AGAIN` while an async start
/// is still in flight, `FERROUS_E_BUSY` during a synchronous settings apply, and
/// `FERROUS_E_NOT_RUNNING` after a failed start. All outputs are zeroed on failure.
///
/// # Safety
/// `handle` must be live; `width`/`height` must be writable or null; `out_error` must be
/// writable for one `char*` or null. A returned error string is freed with
/// `ferrous_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_info(
    handle: *mut FerrousEngine,
    id: u64,
    width: *mut u32,
    height: *mut u32,
    out_error: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !width.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *width = 0 };
        }
        if !height.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *height = 0 };
        }
        if !out_error.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_error = std::ptr::null_mut() };
        }
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // Validate the id against the authoritative collection before asking the engine.
        let known = {
            let collection = handle.inner.collection.lock();
            locate(&collection, id).is_some()
        };
        if !known {
            return remember_invalid(handle, format!("source id {id} was not found"));
        }
        let info = match handle
            .inner
            .try_with_running(|engine| engine.source_info(id))
        {
            Ok(info) => info,
            Err(code) => return code,
        };
        let Some(((source_width, source_height), error)) = info else {
            return FERROUS_OK;
        };
        if !width.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *width = source_width };
        }
        if !height.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *height = source_height };
        }
        // SAFETY: out_error is null or writable per the contract.
        let written = unsafe { write_optional_string(out_error, error.as_deref()) };
        if written < 0 {
            written
        } else {
            FERROUS_OK
        }
    })
}

/// Asks the engine to retry a source whose plugin host gave up (M1 recovery).
///
/// `Engine::retry_source` only records the request; the source's own worker acts on it when it is
/// in `Failed` or backing off, and deliberately ignores it while starting or running. This is
/// therefore a *request*, not a state change: **any known id returns `FERROUS_OK`**, including a
/// healthy source for which the retry is a no-op. That is the engine's semantics (the worker's
/// serve loop consumes and discards a retry), so a UI toggle can call it without first polling
/// whether the source is failed; `ferrous_source_info` says whether there was anything to retry.
///
/// An id that is not a source on any scene returns `FERROUS_E_INVALID` with a message naming the
/// id, and the handle keeps its previous state. Engine availability follows the other source
/// calls: `FERROUS_E_AGAIN` while an async start is in flight, `FERROUS_E_BUSY` while a
/// synchronous command owns the engine (this call never waits), and `FERROUS_E_NOT_RUNNING`
/// after a failed start. A null handle is `FERROUS_E_INVALID`, like the neighbouring calls.
///
/// The retry itself happens on the engine's own thread; poll `ferrous_source_info` (its
/// `out_error` carries "attempt N/5") or the event queue for the outcome.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_retry(handle: *mut FerrousEngine, id: u64) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // Validate the id against the authoritative collection before asking the engine, exactly
        // like `ferrous_source_info`: an unknown id is `FERROUS_E_INVALID` even while the engine is
        // still starting (otherwise the lifecycle code would mask it).
        let known = {
            let collection = handle.inner.collection.lock();
            locate(&collection, id).is_some()
        };
        if !known {
            return remember_invalid(handle, format!("source id {id} was not found"));
        }
        // A Retry button lives on the GUI thread: do not wait behind a settings apply (which can
        // hold the engine for seconds). `source_info`, the call that reads the failure this
        // retries, uses the same non-blocking accessor.
        match handle
            .inner
            .try_with_running(|engine| engine.retry_source(id))
        {
            Ok(true) => FERROUS_OK,
            Ok(false) => remember_invalid(handle, format!("source id {id} was not found")),
            Err(code) => code,
        }
    })
}

/// One row of [`ferrous_source_audio_json`]: a scene item and the audio block a Sources list can
/// edit, whether or not the source is running.
#[derive(Debug, Serialize)]
struct SourceAudioJson {
    id: u64,
    /// Index of the scene the item lives in.
    scene: usize,
    /// Whether that is the current scene.
    current: bool,
    name: String,
    /// The `SourceConfig` kind key (e.g. `media`), for icons and editor routing.
    kind: String,
    /// Whether this kind can carry audio at all (the engine and capture agree on this).
    has_audio: bool,
    /// Whether a mixer channel exists for it (created with the source, released when it sleeps;
    /// a source that has not started has none).
    running: bool,
    /// Audio is currently arriving on that channel.
    active: bool,
    /// The channel id, always `source-<id>`, for `ferrous_audio_*` and the mixer strips.
    channel: String,
    volume: f32,
    muted: bool,
    balance: f32,
    tracks: u32,
    monitor: u8,
    sync_ms: u32,
}

#[derive(Debug, Serialize)]
struct SourcesAudioJson {
    count: usize,
    max_tracks: usize,
    max_sync_ms: u32,
    sources: Vec<SourceAudioJson>,
}

/// Every scene item's per-source audio block as one JSON document, including sources that are
/// stopped, so a Sources tab can show (and edit) their controls without a mixer channel.
///
/// Shape: `{"count":N,"max_tracks":6,"max_sync_ms":5000,"sources":[{...}]}` where each source is
/// `{id, scene, current, name, kind, has_audio, running, active, channel, volume, muted, balance,
/// tracks, monitor, sync_ms}`. `has_audio` is the engine's own predicate (the capture wiring), so
/// a kind that cannot carry sound is reported with `has_audio: false`. `running` is whether a live
/// mixer channel exists for `channel` (a source that has not started has none; a source that is
/// unmonitored and asleep has none either); `active` is whether audio is arriving on it. Both are
/// false when the engine is not running. Values are the stored item block, so a stopped source
/// reports the values it will apply when it starts.
///
/// Non-destructive and cheap (borrows the collection, copies only the fields above); poll it at
/// 1-2 Hz with the state timer. Null `out` or handle is `FERROUS_E_INVALID` with nothing written.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*` (free with
/// `ferrous_string_free`) or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_audio_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            crate::error::set_last_error("null output pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let mut rows: Vec<SourceAudioJson> = handle.inner.with_collection(|collection| {
            let mut rows = Vec::new();
            for (scene, items) in collection.scenes.iter().enumerate() {
                for item in &items.items {
                    rows.push(SourceAudioJson {
                        id: item.id,
                        scene,
                        current: scene == collection.current,
                        name: item.name.clone(),
                        kind: serde_json::to_value(&item.source)
                            .ok()
                            .and_then(|value| {
                                value
                                    .get("kind")
                                    .and_then(|kind| kind.as_str())
                                    .map(str::to_string)
                            })
                            .unwrap_or_default(),
                        has_audio: ferrous_engine::may_have_audio(&item.source),
                        running: false,
                        active: false,
                        channel: format!("source-{}", item.id),
                        volume: item.audio_volume,
                        muted: item.audio_muted,
                        balance: item.audio_balance,
                        tracks: item.audio_tracks,
                        monitor: item.audio_monitor,
                        sync_ms: item.audio_sync_ms,
                    });
                }
            }
            rows
        });
        // Live channel state, read without waiting for a synchronous command (this is a GUI
        // timer read). The collection lock is already released above.
        if let Some(engine) = handle.inner.engine.try_lock() {
            if let EngineSlot::Running(engine) = &*engine {
                let mixer = engine.mixer();
                for row in &mut rows {
                    if let Some(channel) = mixer.channel(&row.channel) {
                        row.running = true;
                        row.active = channel.active();
                    }
                }
            }
        }
        let document = SourcesAudioJson {
            count: rows.len(),
            max_tracks: ferrous_audio::MAX_TRACKS,
            max_sync_ms: ferrous_audio::MAX_DELAY_MS,
            sources: rows,
        };
        match serde_json::to_string(&document) {
            Ok(text) => {
                // SAFETY: `out` is non-null and writable per the contract.
                unsafe { write_string(out, &text) }
            }
            Err(err) => {
                remember_error(
                    handle,
                    format!("could not serialise the source audio list: {err}"),
                );
                crate::error::FERROUS_E_ENGINE
            }
        }
    })
}

/// Records an invalid-argument error on both channels and returns `FERROUS_E_INVALID`.
fn remember_invalid(handle: &FerrousEngine, message: impl Into<String>) -> FerrousCode {
    remember_error(handle, message.into());
    FERROUS_E_INVALID
}

/// The message for a refused nesting edit: names the scene, the target and the cycle it would close.
fn cycle_message(scene: &str, target: &str, cycle: &[String]) -> String {
    format!(
        "scene \"{scene}\" cannot nest \"{target}\": that would create a cycle ({})",
        cycle.join(" -> ")
    )
}

#[cfg(test)]
mod tests {
    use ferrous_core::filters::{AudioFilter, Filter, VideoFilter};

    use super::{AudioValues, ItemPatch};
    use crate::error::{FERROUS_E_INVALID, FERROUS_OK};

    /// The item JSON the Qt Filters panel sends from `FiltersBridge::apply()`: both chains
    /// exactly as `ferrous-filters-ffi` serialises them (`kind`, `enabled` and every setting).
    const QT_PANEL_ITEM: &str = r#"{
        "video_filters": [
            {"kind":"chroma_key","enabled":true,"key_rgb":[0,255,0],"similarity":400,"smoothness":80,"spill":100},
            {"kind":"color_correction","enabled":false,"gamma":0.1,"contrast":0.2,"brightness":0.0,"saturation":1.0,"hue_shift":-20.0,"opacity":0.9},
            {"kind":"background_removal","enabled":true,"threshold":0.5,"softness":0.12,"smoothing":0.5,"max_fps":20}
        ],
        "audio_filters": [
            {"kind":"noise_suppression","enabled":true},
            {"kind":"gain","enabled":true,"db":-3.0}
        ]
    }"#;

    fn parse(text: &str) -> ItemPatch {
        serde_json::from_str(text).expect("the panel item JSON must deserialize")
    }

    #[test]
    fn item_patch_parses_the_qt_filter_chains() {
        let patch = parse(QT_PANEL_ITEM);
        let video = patch.video_filters.expect("video_filters");
        assert_eq!(
            video,
            vec![
                Filter::new(VideoFilter::ChromaKey {
                    key_rgb: [0, 255, 0],
                    similarity: 400,
                    smoothness: 80,
                    spill: 100,
                }),
                // `enabled` is the switch, not a setting: a disabled filter still parses.
                Filter {
                    enabled: false,
                    filter: VideoFilter::ColorCorrection {
                        gamma: 0.1,
                        contrast: 0.2,
                        brightness: 0.0,
                        saturation: 1.0,
                        hue_shift: -20.0,
                        opacity: 0.9,
                    },
                },
                Filter::new(VideoFilter::BackgroundRemoval {
                    threshold: 0.5,
                    softness: 0.12,
                    smoothing: 0.5,
                    max_fps: 20,
                }),
            ]
        );
        assert_eq!(
            patch.audio_filters.expect("audio_filters"),
            vec![
                Filter::new(AudioFilter::NoiseSuppression),
                Filter::new(AudioFilter::Gain { db: -3.0 }),
            ]
        );
    }

    #[test]
    fn item_patch_round_trips_the_chain_shape_the_collection_writes() {
        // Apply -> collection JSON -> Apply must stay stable: `Filter<T>` flattens `enabled` into
        // the filter object, so the stored chain is the shape the patch accepts again. Compare the
        // parsed values rather than the raw JSON: f32 settings lose the caller's decimal spelling
        // (0.2 becomes 0.20000000298), which is not a shape change.
        let patch = parse(QT_PANEL_ITEM);
        let baseline = parse(QT_PANEL_ITEM);
        let written = serde_json::json!({
            "video_filters": patch.video_filters,
            "audio_filters": patch.audio_filters,
        });

        let entries = written["video_filters"].as_array().expect("video chain");
        assert_eq!(entries.len(), 3);
        for entry in entries {
            assert!(entry.get("kind").is_some(), "missing kind: {entry}");
            assert!(entry.get("enabled").is_some(), "missing enabled: {entry}");
        }
        assert_eq!(
            written["audio_filters"]
                .as_array()
                .expect("audio chain")
                .len(),
            2
        );

        let again = parse(&written.to_string());
        assert_eq!(again.video_filters, baseline.video_filters);
        assert_eq!(again.audio_filters, baseline.audio_filters);
    }

    #[test]
    fn item_patch_without_filter_keys_leaves_the_chains_alone() {
        let patch = parse(r#"{"name":"Camera","visible":false,"transform":{"opacity":0.5}}"#);
        assert!(patch.video_filters.is_none());
        assert!(patch.audio_filters.is_none());
        assert_eq!(patch.name.as_deref(), Some("Camera"));
        assert_eq!(patch.visible, Some(false));
        assert_eq!(
            patch.transform.and_then(|transform| transform.opacity),
            Some(0.5)
        );
    }

    #[test]
    fn item_patch_requires_enabled_per_filter() {
        // `Filter::enabled` has no serde default, so the error names the field instead of
        // silently storing a chain with different switches than the caller meant.
        let error = serde_json::from_str::<ItemPatch>(r#"{"video_filters":[{"kind":"scroll"}]}"#)
            .expect_err("a filter without `enabled` is rejected");
        assert!(
            error.to_string().contains("enabled"),
            "unexpected message: {error}"
        );
    }

    // ---- per-source audio (DESIGN-AUDIO-PARITY slice 1) ----

    #[test]
    fn item_patch_carries_the_audio_block() {
        let patch = parse(
            r#"{"audio_volume":0.5,"audio_muted":true,"audio_balance":-1.0,
                "audio_tracks":33,"audio_monitor":2,"audio_sync_ms":80}"#,
        );
        assert!(patch.touches_audio());
        let audio = patch
            .audio(AudioValues::DEFAULTS)
            .expect("a valid audio block");
        assert_eq!(
            audio,
            AudioValues {
                volume: 0.5,
                muted: true,
                balance: -1.0,
                tracks: 33,
                monitor: 2,
                sync_ms: 80,
            }
        );
    }

    #[test]
    fn a_patch_without_audio_keys_touches_no_audio_and_keeps_the_base() {
        let patch = parse(r#"{"name":"Camera","visible":false}"#);
        assert!(!patch.touches_audio());
        let base = AudioValues {
            volume: 0.25,
            muted: true,
            balance: 0.5,
            tracks: 0b010,
            monitor: 1,
            sync_ms: 40,
        };
        assert_eq!(patch.audio(base).expect("nothing to validate"), base);
    }

    #[test]
    fn out_of_range_audio_values_are_refused_per_field() {
        for (json, field) in [
            (r#"{"audio_volume":2.5}"#, "audio_volume"),
            (r#"{"audio_volume":-0.1}"#, "audio_volume"),
            (r#"{"audio_balance":-1.5}"#, "audio_balance"),
            (r#"{"audio_balance":1.01}"#, "audio_balance"),
            (r#"{"audio_tracks":64}"#, "audio_tracks"),
            (r#"{"audio_tracks":-1}"#, "audio_tracks"),
            (r#"{"audio_monitor":3}"#, "audio_monitor"),
            (r#"{"audio_monitor":-1}"#, "audio_monitor"),
            (r#"{"audio_sync_ms":5001}"#, "audio_sync_ms"),
            (r#"{"audio_sync_ms":-1}"#, "audio_sync_ms"),
        ] {
            let patch = parse(json);
            let error = patch
                .audio(AudioValues::DEFAULTS)
                .expect_err("out-of-range audio must be refused");
            assert!(error.contains(field), "{json} must name {field}: {error}");
        }
    }

    #[test]
    fn the_audio_range_ends_are_inclusive() {
        let patch = parse(
            r#"{"audio_volume":0.0,"audio_balance":1.0,"audio_tracks":0,
                "audio_monitor":0,"audio_sync_ms":5000}"#,
        );
        let audio = patch
            .audio(AudioValues::DEFAULTS)
            .expect("bounds are valid");
        assert_eq!(audio.volume, 0.0);
        assert_eq!(audio.balance, 1.0);
        assert_eq!(audio.tracks, 0);
        assert_eq!(audio.sync_ms, 5000);
    }

    // ---- balance reaches the live channel (DESIGN-AUDIO-PARITY slice 2) ----

    /// A patch's `audio_balance` is mirrored onto the running source's channel (best effort, the
    /// same way as the other five fields), and a refused patch changes neither the item nor the
    /// channel.
    #[test]
    fn an_audio_balance_patch_reaches_the_live_source_channel() {
        let _g = crate::test_engine_lock();
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        // SAFETY: the handle is live until the destroy at the end; both pointers point at live
        // NUL-terminated strings and `id` is writable.
        unsafe {
            let item = std::ffi::CString::new(
                r#"{"name":"Game audio","source":{"kind":"media","input":"","looping":false,"hw_decode":false},"visible":false}"#,
            )
            .unwrap();
            let mut id = 0u64;
            assert_eq!(
                crate::ferrous_source_add_json(handle, 0, item.as_ptr(), &mut id),
                FERROUS_OK
            );
            // The engine creates a source channel when the source starts. Make one the way a
            // running media source would, so the best-effort mirror has a channel to write to.
            let channel = crate::engine::as_ref(handle)
                .expect("live handle")
                .inner
                .try_with_running(|engine| {
                    engine
                        .mixer()
                        .source_channel(&format!("source-{id}"), "Game audio")
                })
                .expect("running engine");
            assert_eq!(channel.balance(), 0.0, "a new channel starts centred");

            let patch = std::ffi::CString::new(r#"{"audio_balance":-0.5}"#).unwrap();
            assert_eq!(
                crate::ferrous_source_update_json(handle, id, patch.as_ptr()),
                FERROUS_OK
            );
            assert_eq!(
                channel.balance(),
                -0.5,
                "a patch must reach the running source's channel"
            );

            // Out of range is refused before anything is mirrored: the live value stays.
            let bad = std::ffi::CString::new(r#"{"audio_balance":1.5}"#).unwrap();
            assert_eq!(
                crate::ferrous_source_update_json(handle, id, bad.as_ptr()),
                FERROUS_E_INVALID
            );
            assert_eq!(channel.balance(), -0.5);
        }
        // SAFETY: created above, destroyed exactly once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }
}
