//! Studio mode (the preview / program pair): state only.
//!
//! | Call | Does |
//! |---|---|
//! | [`ferrous_studio_state_json`] | `{available, enabled, preview_scene, preview_index, program_scene, program_index, recovering}` |
//! | [`ferrous_studio_set_enabled`] | on (preview = program) or off (preview cleared, program untouched) |
//! | [`ferrous_scene_set_preview`] | the preview scene, by name; studio mode must be on |
//! | [`ferrous_studio_trigger`] | take: the preview becomes the program (through the collection's transition) and the preview becomes the old program |
//!
//! None of these composes or publishes anything. `available` says whether the engine publishes a
//! preview target the shell can display (`ferrous_engine::studio::STUDIO_PREVIEW_PUBLISHED`); it is
//! `false` in this build, and while it is `false` `ferrous_studio_set_enabled(1)` is refused with
//! `FERROUS_E_UNSUPPORTED` so nothing starts the CPU studio compose for a pane nobody can see.
//! Disabling is always allowed.
//!
//! ## Rules
//! * Off by default. The state belongs to the engine and survives `ferrous_engine_apply_settings`
//!   (the same engine, the same state). It does **not** survive destroying the handle.
//! * Enabling sets the preview to the program scene; enabling twice is a no-op. There is no
//!   "enabled with no preview" state, so there is nothing to refuse for a missing preview; to start
//!   on another scene, enable and then call [`ferrous_scene_set_preview`].
//! * An unknown scene name is `FERROUS_E_INVALID` and the message
//!   (`ferrous_engine_last_error`) names it. Setting the preview while studio mode is off is
//!   `FERROUS_E_INVALID` too.
//! * `ferrous_scene_set_current` keeps its meaning in studio mode: the program changes, the preview
//!   does not.
//! * Events: `FERROUS_EV_STUDIO_MODE_CHANGED` and `FERROUS_EV_PREVIEW_SCENE_CHANGED`, sent by the
//!   engine once per change, whoever caused it.
//!
//! Reads use `try_lock` (safe on the GUI thread); `FERROUS_E_AGAIN`/`_BUSY` mean "ask again".
//!
//! **Unverified here:** written without a compiler or a run.

use std::ffi::c_char;

use ferrous_engine::{StudioError, StudioSnapshot};
use serde_json::{json, Value};

use crate::engine::{as_ref, remember_error, FerrousEngine};
use crate::error::{
    begin, guard, set_last_error, FerrousCode, FERROUS_E_INVALID, FERROUS_E_UNSUPPORTED, FERROUS_OK,
};
use crate::strings::{input_str, write_string};

/// The ABI code for a refusal.
fn code_for(error: &StudioError) -> FerrousCode {
    match error {
        StudioError::Unavailable => FERROUS_E_UNSUPPORTED,
        StudioError::NoScenes
        | StudioError::NotEnabled
        | StudioError::UnknownScene(_)
        | StudioError::NoPreview => FERROUS_E_INVALID,
    }
}

fn studio_code(handle: &FerrousEngine, error: StudioError) -> FerrousCode {
    remember_error(handle, error.to_string());
    code_for(&error)
}

/// The JSON for one reading. Names are `null` and indices are `null` together.
fn state_value(snapshot: &StudioSnapshot) -> Value {
    let (preview_index, preview_scene) = match &snapshot.preview {
        Some((index, name)) => (json!(index), json!(name)),
        None => (Value::Null, Value::Null),
    };
    let (program_index, program_scene) = match &snapshot.program {
        Some((index, name)) => (json!(index), json!(name)),
        None => (Value::Null, Value::Null),
    };
    json!({
        "available": snapshot.available,
        "enabled": snapshot.enabled,
        "preview_scene": preview_scene,
        "preview_index": preview_index,
        "program_scene": program_scene,
        "program_index": program_index,
        "recovering": snapshot.recovering,
    })
}

/// Writes the studio state as JSON.
///
/// `{"available":bool,"enabled":bool,"preview_scene":string|null,"preview_index":int|null,
/// "program_scene":string|null,"program_index":int|null,"recovering":bool}`. `preview_*` are `null`
/// while studio mode is off. `recovering` is true while a GPU device rebuild is in progress: the
/// shell should keep the preview pane but expect it to blink (the render plan republishes both
/// targets under one epoch). Free `*out` with `ferrous_string_free`.
///
/// Returns `FERROUS_E_INVALID` for a null handle or `out`, `FERROUS_E_AGAIN`/`_BUSY`/
/// `_NOT_RUNNING` when the engine is not available.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_studio_state_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        if out.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        let snapshot = match handle
            .inner
            .try_with_running(|engine| engine.studio_snapshot())
        {
            Ok(snapshot) => snapshot,
            Err(code) => return code,
        };
        // SAFETY: `out` is non-null and writable per the contract.
        unsafe { write_string(out, &state_value(&snapshot).to_string()) }
    })
}

/// Turns studio mode on (`enabled != 0`) or off.
///
/// On: the preview scene starts at the program scene; a second call is a no-op. Refused with
/// `FERROUS_E_UNSUPPORTED` while `available` is false. Off: the preview is cleared and the program
/// is untouched; always allowed.
///
/// # Safety
/// `handle` must be null or live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_studio_set_enabled(
    handle: *mut FerrousEngine,
    enabled: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .with_running(|engine| engine.set_studio_enabled(enabled != 0))
        {
            Ok(Ok(())) => FERROUS_OK,
            Ok(Err(error)) => studio_code(handle, error),
            Err(code) => code,
        }
    })
}

/// Sets the preview scene by name. The program does not change.
///
/// `FERROUS_E_INVALID` for a null handle or name, for studio mode being off, and for a name that is
/// not a scene (the message names it: `unknown preview scene "X"`). Choosing the current preview
/// again is a successful no-op and sends no event.
///
/// # Safety
/// `handle` must be null or live; `scene` must be null or NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scene_set_preview(
    handle: *mut FerrousEngine,
    scene: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let name = match unsafe { input_str(scene) } {
            Ok(name) => name.to_owned(),
            Err(code) => return code,
        };
        match handle
            .inner
            .with_running(|engine| engine.set_studio_preview(&name))
        {
            Ok(Ok(())) => FERROUS_OK,
            Ok(Err(error)) => studio_code(handle, error),
            Err(code) => code,
        }
    })
}

/// Takes the preview to the program (`TriggerStudioModeTransition`).
///
/// The preview scene becomes the program through the same path as `ferrous_scene_set_current`
/// (so the collection's transition plays), then the preview becomes the scene that was the
/// program. `FERROUS_E_INVALID` while studio mode is off. Taking when the preview already is the
/// program changes nothing and succeeds.
///
/// The two steps are not one atomic change: between them a reader can see preview == program.
/// **Not checked here:** a take while a transition is already playing (the engine has no
/// transition state to ask yet; `docs/DESIGN-TRANSITIONS.md` §4.1).
///
/// # Safety
/// `handle` must be null or live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_studio_trigger(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let plan = match handle
            .inner
            .with_running(|engine| engine.studio_take_plan())
        {
            Ok(Ok(plan)) => plan,
            Ok(Err(error)) => return studio_code(handle, error),
            Err(code) => return code,
        };
        let moved = handle.inner.mutate_collection(|collection| {
            let still_there = collection
                .scenes
                .get(plan.preview_index)
                .is_some_and(|scene| scene.name == plan.preview_name);
            if !still_there {
                remember_error(
                    handle,
                    format!(
                        "the preview scene \"{}\" changed while it was being taken",
                        plan.preview_name
                    ),
                );
                return Err(FERROUS_E_INVALID);
            }
            collection.current = plan.preview_index;
            Ok(())
        });
        if let Err(code) = moved {
            return code;
        }
        match handle
            .inner
            .with_running(|engine| engine.studio_take_finish(&plan.program_name))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::ptr;

    fn snapshot(enabled: bool) -> StudioSnapshot {
        StudioSnapshot {
            available: false,
            enabled,
            preview: enabled.then(|| (1, "B".to_string())),
            program: Some((0, "A".to_string())),
            recovering: false,
        }
    }

    #[test]
    fn state_json_off_has_null_preview_and_a_program() {
        let value = state_value(&snapshot(false));
        assert_eq!(value["enabled"], false);
        assert_eq!(value["available"], false);
        assert!(value["preview_scene"].is_null());
        assert!(value["preview_index"].is_null());
        assert_eq!(value["program_scene"], "A");
        assert_eq!(value["program_index"], 0);
        assert_eq!(value["recovering"], false);
    }

    #[test]
    fn state_json_on_names_and_indexes_the_preview() {
        let value = state_value(&snapshot(true));
        assert_eq!(value["enabled"], true);
        assert_eq!(value["preview_scene"], "B");
        assert_eq!(value["preview_index"], 1);
    }

    #[test]
    fn state_json_has_exactly_the_documented_keys() {
        let value = state_value(&snapshot(true));
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "available",
                "enabled",
                "preview_index",
                "preview_scene",
                "program_index",
                "program_scene",
                "recovering"
            ]
        );
    }

    #[test]
    fn errors_map_to_codes() {
        assert_eq!(code_for(&StudioError::Unavailable), FERROUS_E_UNSUPPORTED);
        assert_eq!(code_for(&StudioError::NotEnabled), FERROUS_E_INVALID);
        assert_eq!(code_for(&StudioError::NoPreview), FERROUS_E_INVALID);
        assert_eq!(code_for(&StudioError::NoScenes), FERROUS_E_INVALID);
        assert_eq!(
            code_for(&StudioError::UnknownScene("x".into())),
            FERROUS_E_INVALID
        );
    }

    #[test]
    fn null_arguments_are_invalid_and_write_nothing() {
        let name = CString::new("A").unwrap();
        let mut out: *mut c_char = ptr::null_mut();
        // SAFETY: null handles are part of the contract being tested.
        unsafe {
            assert_eq!(
                ferrous_studio_state_json(ptr::null_mut(), &mut out),
                FERROUS_E_INVALID
            );
            assert!(out.is_null());
            assert_eq!(
                ferrous_studio_set_enabled(ptr::null_mut(), 1),
                FERROUS_E_INVALID
            );
            assert_eq!(
                ferrous_scene_set_preview(ptr::null_mut(), name.as_ptr()),
                FERROUS_E_INVALID
            );
            assert_eq!(ferrous_studio_trigger(ptr::null_mut()), FERROUS_E_INVALID);
        }
    }
}
