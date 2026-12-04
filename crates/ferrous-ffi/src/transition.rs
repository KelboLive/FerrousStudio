//! The collection's transition, set from the shell.
//!
//! | Call | Does |
//! |---|---|
//! | [`ferrous_transition_set_json`] | replaces `SceneCollection::transition` |
//!
//! There is no getter: the transition is part of the collection JSON (`ferrous_engine_collection_json`,
//! the top-level `transition` key), which the shell already holds. The remote-control bridge uses
//! this for `SetCurrentSceneTransition` and `SetCurrentSceneTransitionDuration`.
//!
//! `transition_json` is a `ferrous_core::Transition`: `{"kind":{"kind":"fade"},"duration_ms":300}`.
//! Per-scene overrides (`Scene::transition`) are not touched. A malformed transition or a duration
//! over [`MAX_DURATION_MS`] is `FERROUS_E_INVALID` and nothing changes. The new value is published
//! like every other collection mutation: the render thread picks it up on its next frame.
//!
//! **Unverified here:** written without a compiler for this crate (the parser is exercised
//! separately).

use std::ffi::c_char;

use ferrous_core::Transition;

use crate::engine::{as_ref, remember_error, FerrousEngine};
use crate::error::{begin, guard, FerrousCode, FERROUS_E_INVALID, FERROUS_OK};
use crate::strings::input_str;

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

#[cfg(test)]
mod tests {
    //! Unverified here for this crate; the same tests ran against `ferrous-core` alone.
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
}
