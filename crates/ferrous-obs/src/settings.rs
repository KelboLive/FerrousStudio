//! Plugin settings as Ferrous keeps them: one JSON object per source, edited by patches.
//!
//! The settings form shows only what a plugin's property tree makes visible, but a plugin's settings
//! object holds more (hidden fields, defaults the form never shows, values another version wrote). A
//! write must therefore be a *patch onto the current object*, never a rebuild from the visible
//! fields; [`merge_settings`] is that patch. The same function coalesces patches that queue up before
//! the worker picks them up, so a quick second edit cannot undo the first one's keys.

use serde_json::Value;

/// `base` with `patch` laid over it.
///
/// Objects merge key by key, recursively, like libobs's `obs_data_apply` (nested `obs_data` objects
/// merge; **unverified** against libobs here). Everything else (numbers, strings, bools, arrays,
/// `null`) replaces the value at that key whole. A key that is absent from `patch` keeps `base`'s
/// value, which is the point: a hidden key survives an edit that never mentioned it.
///
/// A `patch` that is not an object is ignored, and a `base` that is not an object is replaced by an
/// object patch (settings are always objects; anything else is a caller bug that must not erase
/// good settings). There is no way to delete a key through a patch.
pub fn merge_settings(base: &Value, patch: &Value) -> Value {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            let mut out = b.clone();
            for (key, value) in p {
                let merged = match out.get(key) {
                    Some(existing) if existing.is_object() && value.is_object() => {
                        merge_settings(existing, value)
                    }
                    _ => value.clone(),
                };
                out.insert(key.clone(), merged);
            }
            Value::Object(out)
        }
        (_, Value::Object(_)) => patch.clone(),
        _ => base.clone(),
    }
}

/// Parses a source's `settings` string: empty or blank is `{}`, anything else must be a JSON object.
///
/// The error text is for the user (it reaches `ferrous_engine_last_error`): it names what is wrong,
/// not the parser's internals alone.
pub fn parse_settings(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(other) => Err(format!(
            "OBS plugin settings must be a JSON object, not {}",
            kind_of(&other)
        )),
        Err(e) => Err(format!("OBS plugin settings are not valid JSON: {e}")),
    }
}

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    //! Unverified here: written without a compiler (see the patch notes for what did run).
    use super::*;
    use serde_json::json;

    #[test]
    fn a_patch_keeps_every_key_it_does_not_mention() {
        let base = json!({"color": 1, "hidden": "keep me", "width": 100});
        let out = merge_settings(&base, &json!({"color": 2}));
        assert_eq!(out, json!({"color": 2, "hidden": "keep me", "width": 100}));
    }

    #[test]
    fn nested_objects_merge_and_arrays_replace() {
        let base = json!({"o": {"a": 1, "b": 2}, "list": [1, 2, 3]});
        let out = merge_settings(&base, &json!({"o": {"b": 9}, "list": [7]}));
        assert_eq!(out, json!({"o": {"a": 1, "b": 9}, "list": [7]}));
    }

    #[test]
    fn null_is_a_value_not_a_delete() {
        let out = merge_settings(&json!({"a": 1}), &json!({"a": null}));
        assert_eq!(out, json!({"a": null}));
    }

    #[test]
    fn a_non_object_patch_changes_nothing() {
        let base = json!({"a": 1});
        assert_eq!(merge_settings(&base, &json!([1])), base);
        assert_eq!(merge_settings(&base, &json!("x")), base);
    }

    #[test]
    fn an_object_patch_replaces_a_non_object_base() {
        assert_eq!(merge_settings(&json!(3), &json!({"a": 1})), json!({"a": 1}));
    }

    #[test]
    fn merging_is_associative_for_queued_patches() {
        let base = json!({"z": 0});
        let (p, q) = (
            json!({"a": 1, "o": {"x": 1}}),
            json!({"b": 2, "o": {"y": 2}}),
        );
        let stepwise = merge_settings(&merge_settings(&base, &p), &q);
        let coalesced = merge_settings(&base, &merge_settings(&p, &q));
        assert_eq!(stepwise, coalesced);
    }

    #[test]
    fn blank_settings_are_an_empty_object() {
        assert_eq!(parse_settings("").unwrap(), json!({}));
        assert_eq!(parse_settings("  \n").unwrap(), json!({}));
    }

    #[test]
    fn invalid_json_is_an_error_that_says_so() {
        let e = parse_settings("{\"a\":").unwrap_err();
        assert!(e.contains("not valid JSON"), "{e}");
    }

    #[test]
    fn settings_must_be_an_object() {
        let e = parse_settings("[1,2]").unwrap_err();
        assert!(e.contains("an array"), "{e}");
        assert!(parse_settings("null").unwrap_err().contains("null"));
        assert!(parse_settings("{\"a\":1}").is_ok());
    }
}
