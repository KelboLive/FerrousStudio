//! Shared helpers over collection/scene JSON: shapes, names, kinds, ordered output.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// Source kinds this build can run: the `kind` tags of `ferrous_core::scene::SourceConfig`.
/// A test fails when the core enum gains or loses a variant.
pub(crate) const KNOWN_KINDS: &[&str] = &[
    "application_audio",
    "browser",
    "clone",
    "color",
    "display_capture",
    "dxgi_display_capture",
    "game_capture",
    "image",
    "link_receiver",
    "media",
    "obs_plugin",
    "plugin",
    "scene",
    "test_pattern",
    "text",
    "video_device",
    "window_capture",
];

pub(crate) const SCENE_NAME_MAX: usize = 256;
pub(crate) const MAX_SCENES: usize = 10_000;
pub(crate) const MAX_ITEMS: usize = 200_000;
pub(crate) const MAX_NESTED: usize = 256;

/// A warning or a skipped-item note: `{ "code", "message" }`.
pub(crate) fn note(code: &str, message: impl Into<String>) -> Value {
    let mut m = Map::new();
    m.insert("code".into(), code.into());
    m.insert("message".into(), Value::String(message.into()));
    Value::Object(m)
}

pub(crate) fn kind_of(item: &Value) -> Option<&str> {
    item.get("source")?.get("kind")?.as_str()
}

pub(crate) fn id_of(item: &Value) -> Option<u64> {
    item.get("id")?.as_u64()
}

pub(crate) fn scene_name(scene: &Value) -> Option<&str> {
    scene.get("name")?.as_str()
}

pub(crate) fn items_of(scene: &Value) -> &[Value] {
    scene
        .get("items")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `Name`, or `Name (2)`, `Name (3)`... the first one not in `taken` (compared case-insensitively;
/// `taken` holds lower-cased names).
pub(crate) fn unique_name(base: &str, taken: &BTreeSet<String>) -> String {
    if !taken.contains(&base.to_lowercase()) {
        return base.to_string();
    }
    (2u32..)
        .map(|k| format!("{base} ({k})"))
        .find(|n| !taken.contains(&n.to_lowercase()))
        .unwrap_or_else(|| base.to_string())
}

pub(crate) fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// Items' kinds the build does not know, as a sorted set.
pub(crate) fn supported_set(options: Option<&Vec<String>>) -> BTreeSet<String> {
    match options {
        Some(list) => list.iter().cloned().collect(),
        None => KNOWN_KINDS.iter().map(|k| (*k).to_string()).collect(),
    }
}

/// Counts of filters on an item (video + audio).
pub(crate) fn filter_count(item: &Value) -> usize {
    ["video_filters", "audio_filters"]
        .iter()
        .map(|k| item.get(*k).and_then(Value::as_array).map_or(0, Vec::len))
        .sum()
}

/// Writes `{"k":v,...}` with the keys in the order given; compact, deterministic.
pub(crate) fn ordered_object(fields: &[(&str, &Value)]) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(k).unwrap_or_default());
        out.push(':');
        out.push_str(&serde_json::to_string(v).unwrap_or_default());
    }
    out.push('}');
    out
}

/// The documented top-level order of a template; unknown keys follow alphabetically.
pub(crate) const TEMPLATE_ORDER: &[&str] = &[
    "schema",
    "name",
    "description",
    "author",
    "created_at",
    "app_version",
    "scene",
    "source_count",
    "filter_count",
    "requires",
    "nested_scenes",
    "external",
    "notes",
];

pub(crate) fn template_to_string(t: &Value) -> String {
    let Some(obj) = t.as_object() else {
        return t.to_string();
    };
    let mut fields: Vec<(&str, &Value)> = Vec::new();
    for k in TEMPLATE_ORDER {
        if let Some(v) = obj.get(*k) {
            fields.push((k, v));
        }
    }
    for (k, v) in obj {
        if !TEMPLATE_ORDER.contains(&k.as_str()) {
            fields.push((k, v));
        }
    }
    ordered_object(&fields)
}
