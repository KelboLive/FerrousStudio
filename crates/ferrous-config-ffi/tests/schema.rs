//! Schema <-> `Settings` parity, in both directions, and the schema's own consistency.

use std::collections::{BTreeMap, BTreeSet};

use ferrous_config_ffi::schema::{self, leaf_paths, Affects, Kind, Schema, INTERNAL};
use ferrous_config_ffi::validate::validate_text;
use ferrous_core::Settings;
use serde_json::{json, Value};

fn default_json() -> Value {
    serde_json::to_value(Settings::default()).unwrap()
}

#[test]
fn every_default_leaf_has_exactly_one_entry() {
    let leaves: BTreeSet<String> = leaf_paths(&default_json()).into_iter().collect();
    let mut count: BTreeMap<String, u32> = BTreeMap::new();
    for f in schema::schema().fields() {
        *count.entry(f.path.clone()).or_default() += 1;
    }
    for (p, _) in INTERNAL {
        *count.entry((*p).to_string()).or_default() += 1;
    }
    let missing: Vec<_> = leaves.iter().filter(|l| !count.contains_key(*l)).collect();
    assert!(
        missing.is_empty(),
        "settings leaves with no schema entry or internal reason: {missing:?}"
    );
    let dupes: Vec<_> = count.iter().filter(|(_, n)| **n != 1).collect();
    assert!(
        dupes.is_empty(),
        "paths listed more than once (schema + internal, or twice): {dupes:?}"
    );
}

#[test]
fn no_entry_names_a_path_the_default_json_lacks() {
    let leaves: BTreeSet<String> = leaf_paths(&default_json()).into_iter().collect();
    let stray: Vec<String> = schema::schema()
        .fields()
        .map(|f| f.path.clone())
        .chain(INTERNAL.iter().map(|(p, _)| (*p).to_string()))
        .filter(|p| !leaves.contains(p))
        .collect();
    assert!(
        stray.is_empty(),
        "entries with no matching settings leaf: {stray:?}"
    );
}

#[test]
fn internal_entries_have_reasons() {
    for (p, why) in INTERNAL {
        assert!(!why.trim().is_empty(), "{p} needs a reason");
    }
}

/// The fields this build added to `Settings`: the helper's three toggles are real controls (the
/// schema has them, as booleans with the window's labels), and the two markers are internal.
#[test]
fn the_new_settings_fields_are_registered() {
    let labels = |path: &str| schema::schema().find(path).map(|f| f.label);
    for (path, label, default) in [
        ("ui.eric_dismissed", "Show Eric", false),
        ("ui.eric_animated", "Animate Eric", true),
        ("ui.eric_quips", "Eric's quips", true),
    ] {
        let field = schema::schema()
            .find(path)
            .unwrap_or_else(|| panic!("{path}"));
        assert_eq!(field.kind, Kind::Bool, "{path}");
        assert_eq!(labels(path), Some(label), "{path}");
        assert_eq!(field.default, json!(default), "{path}");
        assert!(!field.help.is_empty(), "{path} needs help text");
        assert!(!field.keywords.is_empty(), "{path} needs search words");
    }
    // Markers, not controls: the schema marker and the first-run flag.
    for path in ["schema_version", "ui.onboarding_done"] {
        assert!(Schema::is_internal(path), "{path} must be internal");
        assert!(
            schema::schema().find(path).is_none(),
            "{path} must have no control"
        );
    }
    // The output mode: an enum with three named choices, not a raw dump of the Rust variants.
    let output = schema::schema().find("output").expect("output");
    assert_eq!(output.kind, Kind::Enum);
    let labels: Vec<&str> = output
        .options
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(labels, ["Landscape", "Vertical", "Both"]);
    let values: Vec<&Value> = output.options.iter().map(|(_, v)| v).collect();
    assert_eq!(
        values,
        [&json!("landscape"), &json!("vertical"), &json!("both")]
    );
    assert_eq!(output.default, json!("landscape"));
    assert!(!output.keywords.is_empty());
    let internal = schema::schema_json()["internal"].as_array().unwrap().len();
    assert_eq!(internal, INTERNAL.len());
}

#[test]
fn video_changes_that_apply_in_place_do_not_claim_a_restart() {
    // R7f: the engine applies fps, the base canvas, the vertical canvas and the Link GPU
    // preference in the running loop at the next frame boundary, and a running output keeps
    // its size until the next start. Only a device-level change (`renderer`, `gpu_preview`)
    // stops the render thread, and `gpu_priority` cannot be lowered until a relaunch.
    let affects = |path: &str| {
        schema::schema()
            .find(path)
            .unwrap_or_else(|| panic!("{path}"))
            .affects
    };
    for path in [
        "video.base_width",
        "video.base_height",
        "video.fps",
        "video.vertical",
        "video.gpu_link_frames",
    ] {
        assert_eq!(affects(path), Affects::Live, "{path} applies in place");
    }
    for path in ["video.output_width", "video.output_height"] {
        assert_eq!(
            affects(path),
            Affects::NextSession,
            "{path} is read by the next output start"
        );
    }
    for path in ["video.renderer", "video.gpu_preview", "video.gpu_priority"] {
        assert_eq!(
            affects(path),
            Affects::Restart,
            "{path} still restarts the render thread or needs a relaunch"
        );
    }
}

#[test]
fn defaults_come_from_settings_default() {
    let root = default_json();
    for f in schema::schema().fields() {
        assert_eq!(
            Some(&f.default),
            schema::lookup(&root, &f.path),
            "{} default must be Settings::default()",
            f.path
        );
    }
}

#[test]
fn eight_tabs_in_the_window_order() {
    let ids: Vec<_> = schema::schema().tabs.iter().map(|t| t.id).collect();
    assert_eq!(
        ids,
        [
            "general",
            "stream",
            "recording",
            "video",
            "audio",
            "hotkeys",
            "link",
            "advanced"
        ]
    );
    for t in &schema::schema().tabs {
        assert!(
            !t.groups.is_empty() && t.groups.iter().all(|g| !g.fields.is_empty()),
            "{}",
            t.id
        );
    }
}

#[test]
fn schema_json_envelope_and_field_shape() {
    let v = schema::schema_json();
    assert_eq!(v["schema"], "ferrous.config.schema/1");
    assert_eq!(v["tabs"].as_array().unwrap().len(), 8);
    let mut n = 0;
    for t in v["tabs"].as_array().unwrap() {
        for g in t["groups"].as_array().unwrap() {
            for f in g["fields"].as_array().unwrap() {
                n += 1;
                for key in [
                    "path", "label", "help", "kind", "default", "keywords", "advanced", "affects",
                    "secret",
                ] {
                    assert!(f.get(key).is_some(), "{} lacks {key}", f["path"]);
                }
                let kind = f["kind"].as_str().unwrap();
                assert!([
                    "bool",
                    "int",
                    "float",
                    "text",
                    "path",
                    "enum",
                    "multiselect",
                    "color",
                    "size",
                    "list",
                    "object"
                ]
                .contains(&kind));
                assert!(["live", "restart", "next-session", "cosmetic"]
                    .contains(&f["affects"].as_str().unwrap()));
                if kind == "enum" || kind == "multiselect" {
                    assert!(
                        f.get("options").is_some() || f.get("options_source").is_some(),
                        "{} has no options",
                        f["path"]
                    );
                }
                if kind == "int" || kind == "float" {
                    assert!(
                        f.get("min").is_some() && f.get("max").is_some(),
                        "{} needs a range",
                        f["path"]
                    );
                }
            }
        }
    }
    assert!(n > 40, "{n}");
    assert_eq!(v["internal"].as_array().unwrap().len(), INTERNAL.len());
}

#[test]
fn secret_fields_are_exactly_the_known_ones() {
    let mut secrets: Vec<String> = schema::schema()
        .fields()
        .filter(|f| f.secret)
        .map(|f| f.path.clone())
        .collect();
    secrets.sort();
    assert_eq!(secrets, ["remote.password", "stream.key"]);
    let list_secrets: Vec<(String, String)> = schema::schema()
        .fields()
        .filter(|f| f.kind == Kind::List)
        .flat_map(|f| {
            f.item
                .iter()
                .filter(|i| i.secret)
                .map(move |i| (f.path.clone(), i.path.clone()))
        })
        .collect();
    assert_eq!(
        list_secrets,
        [
            ("destinations".to_string(), "key".to_string()),
            ("links".to_string(), "pin".to_string())
        ]
    );
}

#[test]
fn keywords_cover_the_search_index_entries() {
    // The egui window's search index (settings_ui.rs INDEX), by the words people type.
    let words = |q: &str| {
        let q = q.to_lowercase();
        schema::schema()
            .fields()
            .filter(|f| {
                format!("{} {}", f.label, f.keywords)
                    .to_lowercase()
                    .contains(&q)
                    || f.item.iter().any(|i| i.label.to_lowercase().contains(&q))
            })
            .map(|f| f.path.clone())
            .collect::<Vec<_>>()
    };
    assert!(words("key").contains(&"stream.key".to_string()));
    assert!(words("fps").contains(&"video.fps".to_string()));
    assert!(words("tiktok").contains(&"video.vertical".to_string()));
    assert!(words("x3d").contains(&"cpu_mode".to_string()));
    assert!(words("teleport").contains(&"links".to_string()));
    assert!(words("obs-websocket").contains(&"remote.enabled".to_string()));
}

#[test]
fn every_enum_option_deserialises_into_settings() {
    // A value the schema offers must be one serde accepts at that path (no invented values).
    let root = default_json();
    for f in schema::schema()
        .fields()
        .filter(|f| f.kind == Kind::Enum && !f.options.is_empty())
    {
        for (name, value) in &f.options {
            let mut doc = root.clone();
            set_path(&mut doc, &f.path, value.clone());
            assert!(
                serde_json::from_value::<Settings>(doc).is_ok(),
                "{} option {name} = {value} is not accepted by Settings",
                f.path
            );
        }
    }
}

#[test]
fn every_enum_option_is_accepted_by_the_validator() {
    for f in schema::schema()
        .fields()
        .filter(|f| f.kind == Kind::Enum && !f.options.is_empty())
    {
        for (name, value) in &f.options {
            let mut patch = json!({});
            set_path(&mut patch, &f.path, value.clone());
            let r = validate_text(&patch.to_string());
            let own: Vec<_> = r.errors.iter().filter(|e| e.path == f.path).collect();
            assert!(own.is_empty(), "{} option {name}: {own:?}", f.path);
        }
    }
    // Multiselect: every single bit and the full mask.
    for f in schema::schema()
        .fields()
        .filter(|f| f.kind == Kind::Multiselect)
    {
        for (_, value) in &f.options {
            let mut patch = json!({});
            set_path(&mut patch, &f.path, value.clone());
            assert!(
                validate_text(&patch.to_string()).errors.is_empty(),
                "{}",
                f.path
            );
        }
    }
}

#[test]
fn list_item_fields_match_the_item_types() {
    use ferrous_core::{Hotkey, HotkeyAction, LinkOutputSettings, StreamDestination};
    let cases: [(&str, Value); 3] = [
        (
            "destinations",
            serde_json::to_value(StreamDestination::default()).unwrap(),
        ),
        (
            "links",
            serde_json::to_value(LinkOutputSettings::default()).unwrap(),
        ),
        (
            "hotkeys",
            serde_json::to_value(Hotkey {
                keys: String::new(),
                action: HotkeyAction::ToggleRecording,
            })
            .unwrap(),
        ),
    ];
    for (path, item_default) in cases {
        let f = schema::schema().find(path).unwrap();
        let keys: BTreeSet<String> = item_default.as_object().unwrap().keys().cloned().collect();
        for i in &f.item {
            let root = i.path.split('.').next().unwrap();
            // Hotkey payload fields (scene/source/channel) only exist on some actions.
            if path == "hotkeys" && ["scene", "source", "channel"].contains(&root) {
                continue;
            }
            assert!(
                keys.contains(root),
                "{path}: item field {} is not in the item's JSON",
                i.path
            );
        }
        for k in &keys {
            assert!(
                f.item
                    .iter()
                    .any(|i| i.path == *k || i.path.starts_with(&format!("{k}."))),
                "{path}: item JSON key {k} has no schema field"
            );
        }
    }
}

fn set_path(doc: &mut Value, path: &str, v: Value) {
    let mut cur = doc;
    let parts: Vec<&str> = path.split('.').collect();
    for (i, p) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            cur[*p] = v;
            return;
        }
        if !cur[*p].is_object() {
            cur[*p] = json!({});
        }
        cur = &mut cur[*p];
    }
}

#[test]
fn print_field_counts_per_tab() {
    let s = schema::schema();
    let mut total = 0;
    for t in &s.tabs {
        let n: usize = t.groups.iter().map(|g| g.fields.len()).sum();
        total += n;
        println!("{:<10} {n}", t.id);
    }
    println!("total      {total}   internal {}", INTERNAL.len());
    let _ = Schema::is_internal("x");
}
