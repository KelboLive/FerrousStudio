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
use serde::Deserialize;

use crate::engine::{as_ref, remember_error, FerrousEngine};
use crate::error::{begin, guard, FerrousCode, FERROUS_E_INVALID, FERROUS_OK};
use crate::strings::{input_str, write_optional_string};

/// The fields of a `SceneItem` the Qt shell may change through `item_json`.
///
/// Every field is optional: `ferrous_source_add_json` fills missing values with model defaults
/// (the source kind's label as the name, `visible: true`, an identity transform), while
/// `ferrous_source_update_json` leaves missing fields unchanged. `transform` is itself a patch,
/// so a caller can change one of `crop`/`opacity`/`x`/… without resending the whole transform.
/// Unknown keys are ignored, so a full `SceneItem` JSON object also works.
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
    serde_json::from_str(text).map_err(|err| {
        remember_error(handle, format!("invalid source item JSON: {err}"));
        FERROUS_E_INVALID
    })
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
        audio_tracks: 1,
        audio_monitor: 0,
        audio_volume: 1.0,
        audio_muted: false,
        audio_sync_ms: 0,
        pending_layout: None,
        color: None,
        show_transition: None,
        hide_transition: None,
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
/// `locked`, `keep_running`, `video_filters`, `audio_filters`, and `transform`. `transform` is
/// itself partial, so `{"transform":{"crop":[10,20,30,40]}}` or `{"transform":{"opacity":0.5}}`
/// changes only those fields. The two filter keys replace the *whole* chain when present (they
/// are not merged item by item), and omitting them leaves the stored chains untouched. Each
/// entry is a `ferrous_core::filters::Filter`: `{"kind":..., "enabled":..., <settings>}`.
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
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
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
            let (scene, item) = locate(collection, id)
                .ok_or_else(|| remember_invalid(handle, format!("source id {id} was not found")))?;
            collection.scenes[scene].items.remove(item);
            collection.scenes[scene]
                .vertical
                .retain(|placement| placement.item_id != id);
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

    use super::ItemPatch;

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
}
