//! Scene and source editing.
//!
//! The whole-collection JSON escape hatch is live in [`crate::ferrous_engine_set_collection`].
//! Per-scene/per-source edits are declared here with their final signatures but return
//! `FERROUS_E_UNSUPPORTED` in this slice: `SceneCollection::add_scene`, `Scene::add_item` and the
//! `SceneItem` builder in `ferrous-core` are ready for them, and Phase 2 only fills in these
//! bodies (validate index, mutate the FFI's `collection`, then `Engine::set_scenes`).

use std::ffi::c_char;
use std::ptr;

use crate::engine::{stub, FerrousEngine};
use crate::error::{begin, guard, FerrousCode};
use crate::strings::input_str;

/// Adds a scene at the end. `*out_index` receives its index on success.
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
        // SAFETY: the pointer contracts are the caller's.
        if unsafe { input_str(name) }.is_err() {
            return crate::error::FERROUS_E_INVALID;
        }
        if !out_index.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_index = 0 };
        }
        stub(handle, "ferrous_scene_add")
    })
}

/// Removes the scene at `index`.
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
        let _ = index;
        stub(handle, "ferrous_scene_remove")
    })
}

/// Renames the scene at `index`.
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
        // SAFETY: the pointer contracts are the caller's.
        if unsafe { input_str(name) }.is_err() {
            return crate::error::FERROUS_E_INVALID;
        }
        let _ = index;
        stub(handle, "ferrous_scene_rename")
    })
}

/// Moves a scene within the list.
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
        let _ = (from, to);
        stub(handle, "ferrous_scene_move")
    })
}

/// Makes `index` the program (live) scene.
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
        let _ = index;
        stub(handle, "ferrous_scene_set_current")
    })
}

/// Saves the collection to the active collection file.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_save(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| stub(handle, "ferrous_scene_save"))
}

/// Adds a source from `item_json` to a scene; `*out_id` receives its stable item id.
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
        // SAFETY: the pointer contracts are the caller's.
        if unsafe { input_str(item_json) }.is_err() {
            return crate::error::FERROUS_E_INVALID;
        }
        if !out_id.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_id = 0 };
        }
        let _ = scene;
        stub(handle, "ferrous_source_add_json")
    })
}

/// Replaces a source's item description.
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
        // SAFETY: the pointer contracts are the caller's.
        if unsafe { input_str(item_json) }.is_err() {
            return crate::error::FERROUS_E_INVALID;
        }
        let _ = id;
        stub(handle, "ferrous_source_update_json")
    })
}

/// Removes a source by its stable item id.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_remove(handle: *mut FerrousEngine, id: u64) -> FerrousCode {
    begin();
    guard(|| {
        let _ = id;
        stub(handle, "ferrous_source_remove")
    })
}

/// Moves a source to `scene`/`index`.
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
        let _ = (id, scene, index);
        stub(handle, "ferrous_source_move")
    })
}

/// Shows or hides a source.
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
        let _ = (id, visible);
        stub(handle, "ferrous_source_set_visible")
    })
}

/// Reads a source's current size and last error.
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
            unsafe { *out_error = ptr::null_mut() };
        }
        let _ = id;
        stub(handle, "ferrous_source_info")
    })
}
