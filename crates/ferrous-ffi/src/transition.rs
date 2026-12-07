//! The collection's transition, set from the shell, and the current one's state.
//!
//! | Call | Does |
//! |---|---|
//! | [`ferrous_transition_set_json`] | replaces `SceneCollection::transition` |
//! | [`ferrous_transition_state_json`] | the render loop's frame-clock progress/reading |
//!
//! There is no separate getter for the value: the transition is part of the collection JSON
//! (`ferrous_engine_collection_json`, the top-level `transition` key), which the shell already
//! holds. The remote-control bridge uses this for `SetCurrentSceneTransition` and
//! `SetCurrentSceneTransitionDuration`.
//!
//! `transition_json` is a `ferrous_core::Transition`: `{"kind":{"kind":"fade"},"duration_ms":300}`.
//! Per-scene overrides (`Scene::transition`) are not touched. A malformed transition or a duration
//! over [`MAX_DURATION_MS`] is `FERROUS_E_INVALID` and nothing changes. The new value is published
//! like every other collection mutation: the render thread picks it up on its next frame, and a
//! program switch (`ferrous_scene_set_current`, `ferrous_studio_trigger`) then plays it with the
//! GPU mix. A cut, or a zero duration, stays the old single-compose software path.

use std::ffi::c_char;

use ferrous_core::Transition;
use ferrous_engine::TransitionStatus;
use serde_json::json;

use crate::engine::{as_ref, remember_error, FerrousEngine};
use crate::error::{begin, guard, set_last_error, FerrousCode, FERROUS_E_INVALID, FERROUS_OK};
use crate::strings::{input_str, write_string};

/// The longest duration accepted: ten minutes, far past anything a stage needs, so a typo in a
/// remote client cannot park the program on a transition that never ends.
pub(crate) const MAX_DURATION_MS: u32 = 600_000;

/// Parses and checks a transition.
pub(crate) fn parse_transition(text: &str) -> Result<Transition, String> {
    let transition: Transition =
        serde_json::from_str(text).map_err(|e| format!("invalid transition JSON: {e}"))?;
    if transition.duration_ms > MAX_DURATION_MS {
        return Err(format!(
            "transition duration_ms {} is over the {MAX_DURATION_MS} ms limit",
            transition.duration_ms
        ));
    }
    Ok(transition)
}

/// Sets the collection's transition. See the module documentation.
///
/// # Safety
/// `handle` must be live; `transition_json` must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_transition_set_json(
    handle: *mut FerrousEngine,
    transition_json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let text = match unsafe { input_str(transition_json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let transition = match parse_transition(text) {
            Ok(t) => t,
            Err(message) => {
                remember_error(handle, message);
                return FERROUS_E_INVALID;
            }
        };
        match handle.inner.mutate_collection(|collection| {
            collection.transition = transition;
            Ok(())
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// The JSON for one reading, kept pure so the test pins the documented keys.
fn state_value(status: &TransitionStatus) -> serde_json::Value {
    json!({
        "active": status.active,
        "from": status.from,
        "to": status.to,
        "kind": status.kind,
        "duration_ms": status.duration_ms,
        "frame": status.frame,
        "duration_frames": status.duration_frames,
        "progress": status.progress,
        "aborted": status.aborted,
    })
}

/// The transition the render loop is playing, as JSON:
/// `{"active":bool,"from":int,"to":int,"kind":string,"duration_ms":int,"frame":int,
/// "duration_frames":int,"progress":float,"aborted":string|null}`.
///
/// `progress` is frame-clock (`frame / duration_frames`), so a read at 30 Hz sees the blend the
/// output is playing rather than wall time. `aborted` is `"device-lost"` after a GPU loss dropped
/// the mix; it stays set until the next transition starts. This is the pollable half of the
/// reserved transition events (`FERROUS_EV_TRANSITION_STARTED/_FINISHED`, 13/14): emitting those
/// needs `ferrous-ffi/src/events.rs`, which this lane does not own.
///
/// Free `*out` with `ferrous_string_free`.
///
/// Returns `FERROUS_E_INVALID` for a null handle or `out`, and `FERROUS_E_AGAIN`/`_BUSY`/
/// `_NOT_RUNNING` when the engine is not available.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_transition_state_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        if out.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        let status: TransitionStatus = match handle
            .inner
            .try_with_running(|engine| engine.transition_snapshot())
        {
            Ok(status) => status,
            Err(code) => return code,
        };
        let value = state_value(&status);
        // SAFETY: `out` is non-null and writable per the contract.
        unsafe { write_string(out, &value.to_string()) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::TransitionKind;

    #[test]
    fn a_transition_round_trips() {
        let t = parse_transition(r#"{"kind":{"kind":"fade"},"duration_ms":300}"#).unwrap();
        assert_eq!(t.kind, TransitionKind::Fade);
        assert_eq!(t.duration_ms, 300);
        let swipe =
            parse_transition(r#"{"kind":{"kind":"swipe","direction":"Up"},"duration_ms":50}"#)
                .unwrap();
        assert_eq!(swipe.duration_ms, 50);
    }

    #[test]
    fn bad_json_and_absurd_durations_are_refused_with_a_reason() {
        assert!(parse_transition("{")
            .unwrap_err()
            .contains("invalid transition JSON"));
        assert!(parse_transition(r#"{"kind":{"kind":"nope"},"duration_ms":1}"#).is_err());
        assert!(parse_transition(r#"{"kind":{"kind":"cut"},"duration_ms":-1}"#).is_err());
        let e = parse_transition(r#"{"kind":{"kind":"fade"},"duration_ms":600001}"#).unwrap_err();
        assert!(e.contains("limit"), "{e}");
        assert!(parse_transition(r#"{"kind":{"kind":"fade"},"duration_ms":600000}"#).is_ok());
    }

    #[test]
    fn null_arguments_are_invalid() {
        let json = c"{}";
        // SAFETY: a null handle is the case under test.
        let code = unsafe { ferrous_transition_set_json(std::ptr::null_mut(), json.as_ptr()) };
        assert_eq!(code, FERROUS_E_INVALID);
    }

    #[test]
    fn the_state_json_has_the_documented_keys_and_aborted_reading() {
        let active = TransitionStatus {
            active: true,
            from: 0,
            to: 1,
            kind: "fade",
            duration_ms: 300,
            frame: 9,
            duration_frames: 18,
            progress: 0.5,
            aborted: None,
        };
        let value = state_value(&active);
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "aborted",
                "active",
                "duration_frames",
                "duration_ms",
                "frame",
                "from",
                "kind",
                "progress",
                "to"
            ]
        );
        assert_eq!(value["kind"], "fade");
        assert_eq!(value["duration_frames"], 18);
        assert_eq!(value["progress"], 0.5);
        assert!(value["aborted"].is_null());

        let aborted = TransitionStatus {
            active: false,
            aborted: Some("device-lost"),
            ..active
        };
        assert_eq!(state_value(&aborted)["aborted"], "device-lost");
    }
}
