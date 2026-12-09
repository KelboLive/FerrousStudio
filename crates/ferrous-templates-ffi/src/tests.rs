use std::ffi::{c_char, CStr, CString};

use ferrous_core::scene::{SceneCollection, SourceConfig};
use serde_json::{json, Value};

use crate::*;

// ---- helpers ---------------------------------------------------------------------------------

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    // SAFETY: produced by the library under test.
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_templates_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_templates_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn from_scene_raw(collection: &Value, scene: &str) -> (i32, Option<String>) {
    let (c1, s) = (c(&collection.to_string()), c(scene));
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_templates_from_scene_json(c1.as_ptr(), s.as_ptr(), &mut out) };
    (code, (!out.is_null()).then(|| take(out)))
}

fn from_scene(collection: &Value, scene: &str) -> Value {
    let (code, out) = from_scene_raw(collection, scene);
    assert_eq!(code, 0, "from_scene failed: {}", last_error());
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn validate_text(text: &str) -> Value {
    let t = c(text);
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_templates_validate_json(t.as_ptr(), &mut out) },
        0
    );
    serde_json::from_str(&take(out)).unwrap()
}

fn validate(t: &Value) -> Value {
    validate_text(&t.to_string())
}

fn apply_raw(collection: &Value, template: &Value, options: Option<&str>) -> (i32, Option<String>) {
    let (c1, t) = (c(&collection.to_string()), c(&template.to_string()));
    let o = options.map(c);
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_templates_apply_json(
            c1.as_ptr(),
            t.as_ptr(),
            o.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
            &mut out,
        )
    };
    (code, (!out.is_null()).then(|| take(out)))
}

fn apply(collection: &Value, template: &Value, options: Option<&str>) -> Value {
    let (code, out) = apply_raw(collection, template, options);
    assert_eq!(code, 0, "apply failed: {}", last_error());
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn merge_raw(target: &Value, source: &Value, options: Option<&str>) -> (i32, Option<String>) {
    let (t, s) = (c(&target.to_string()), c(&source.to_string()));
    let o = options.map(c);
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_templates_merge_json(
            t.as_ptr(),
            s.as_ptr(),
            o.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
            &mut out,
        )
    };
    (code, (!out.is_null()).then(|| take(out)))
}

fn merge(target: &Value, source: &Value, options: Option<&str>) -> Value {
    let (code, out) = merge_raw(target, source, options);
    assert_eq!(code, 0, "merge failed: {}", last_error());
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn item(id: u64, name: &str, source: Value) -> Value {
    json!({
        "id": id, "name": name, "source": source, "visible": true,
        "transform": { "x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "crop": [0,0,0,0], "opacity": 1.0 },
    })
}

fn names(c: &Value) -> Vec<String> {
    c["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect()
}

fn all_ids(c: &Value) -> Vec<u64> {
    c["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| {
            s["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_u64().unwrap())
        })
        .collect()
}

fn scene<'a>(c: &'a Value, name: &str) -> &'a Value {
    c["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == name)
        .unwrap_or_else(|| panic!("no scene {name}"))
}

/// A realistic collection: a main scene with a nested scene, a clone, filters, a non-identity
/// transform, a vertical placement and machine-specific bits; a nested "Alerts" scene; and an
/// unrelated "BRB" scene whose clone points into Main.
fn fixture() -> Value {
    let mut cam = item(
        11,
        "Webcam",
        json!({ "kind": "video_device", "device": "Logitech C920", "resolution": [1920, 1080], "fps": 30, "audio_device": null }),
    );
    cam["transform"] = json!({ "x": 1500.5, "y": 700.25, "scale_x": 0.375, "scale_y": 0.375, "crop": [10, 20, 30, 40], "opacity": 0.8, "rotation": 7.5, "scale_filter": "bicubic", "blend": "screen" });
    cam["video_filters"] = json!([
        { "enabled": true, "kind": "chroma_key", "key_rgb": [0, 255, 0], "similarity": 400, "smoothness": 80, "spill": 100 },
        { "enabled": false, "kind": "lut", "path": "C:\\luts\\warm.cube", "amount": 0.65 },
    ]);
    cam["audio_filters"] = json!([{ "enabled": true, "kind": "gain", "db": -3.5 }, { "enabled": true, "kind": "noise_suppression" }]);
    cam["keep_running"] = json!(true);
    cam["audio_volume"] = json!(0.8);
    cam["audio_sync_ms"] = json!(120);
    let mut clone = item(12, "Webcam copy", json!({ "kind": "clone", "source": 11 }));
    clone["audio_muted"] = json!(true);
    let main = json!({
        "name": "Main",
        "items": [
            item(10, "Screen", json!({ "kind": "display_capture", "monitor_index": 1, "capture_cursor": true, "max_fps": 0 })),
            cam,
            clone,
            item(13, "Alerts layer", json!({ "kind": "scene", "name": "Alerts" })),
            item(14, "Logo", json!({ "kind": "image", "path": "D:\\art\\logo.png" })),
            item(15, "Title", json!({ "kind": "text", "text": "LIVE", "from_file": null, "font": "", "size": 48.0, "bgra": [255,255,255,255], "outline": [[0,0,0,255], 2], "background": [0,0,0,0], "align": "Left", "wrap_width": 0 })),
        ],
        "vertical": [
            { "item_id": 11, "visible": true, "transform": { "x": 10.0, "y": 20.0, "scale_x": 1.0, "scale_y": 1.0, "crop": [0,0,0,0], "opacity": 1.0 } },
            { "item_id": 99, "visible": true, "transform": { "x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "crop": [0,0,0,0], "opacity": 1.0 } },
        ],
        "transition": { "kind": { "kind": "fade" }, "duration_ms": 500 },
    });
    let alerts = json!({
        "name": "Alerts",
        "items": [
            item(20, "Alert box", json!({ "kind": "browser", "url": "https://example.com/alerts", "width": 800, "height": 600, "fps": 30, "css": "" })),
            item(21, "Backdrop", json!({ "kind": "color", "bgra": [0, 0, 0, 128], "width": 800, "height": 600 })),
        ],
    });
    let brb = json!({
        "name": "BRB",
        "items": [
            item(30, "Cam again", json!({ "kind": "clone", "source": 11 })),
            item(31, "Plugin thing", json!({ "kind": "obs_plugin", "type_id": "x", "name": "x", "settings": "{}" })),
        ],
    });
    json!({
        "scenes": [main, alerts, brb],
        "current": 2,
        "next_id": 32,
        "transition": { "kind": { "kind": "fade" }, "duration_ms": 300 },
    })
}

fn target() -> Value {
    json!({
        "scenes": [
            { "name": "Scene", "items": [ item(1, "Display Capture", json!({ "kind": "display_capture", "monitor_index": 0, "capture_cursor": true, "max_fps": 0 })) ] },
            { "name": "Alerts", "items": [ item(2, "Old alert", json!({ "kind": "color", "bgra": [1,2,3,4], "width": 10, "height": 10 })) ] },
        ],
        "current": 1,
        "next_id": 3,
        "transition": { "kind": { "kind": "fade" }, "duration_ms": 300 },
    })
}

fn as_typed(v: &Value) -> SceneCollection {
    serde_json::from_value(v.clone()).expect("the output loads as a real SceneCollection")
}

// ---- from a scene ----------------------------------------------------------------------------

#[test]
fn fixture_is_a_real_collection() {
    let typed = as_typed(&fixture());
    assert_eq!(typed.scenes.len(), 3);
    assert!(matches!(
        typed.scenes[0].items[3].source,
        SourceConfig::Scene { .. }
    ));
}

#[test]
fn a_template_carries_the_scene_and_what_it_nests_with_local_ids() {
    let t = from_scene(&fixture(), "Main");
    assert_eq!(t["schema"], "ferrous.template/1");
    assert_eq!(t["name"], "Main");
    assert_eq!(t["description"], "");
    assert_eq!(t["app_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(t["scene"]["name"], "Main");
    assert_eq!(t["nested_scenes"].as_array().unwrap().len(), 1);
    assert_eq!(t["nested_scenes"][0]["name"], "Alerts");
    // 6 + 2 sources, 4 filters (2 video + 2 audio).
    assert_eq!(t["source_count"], 8);
    assert_eq!(t["filter_count"], 4);
    assert_eq!(
        t["requires"],
        json!([
            "browser",
            "clone",
            "color",
            "display_capture",
            "image",
            "scene",
            "text",
            "video_device"
        ])
    );
    // Ids are local labels 1..n, none of the collection's.
    let ids: Vec<u64> = [&t["scene"], &t["nested_scenes"][0]]
        .iter()
        .flat_map(|s| {
            s["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_u64().unwrap())
        })
        .collect();
    assert_eq!(ids, (1..=8).collect::<Vec<_>>());
    // The clone follows its original's new id; the stale vertical placement is gone.
    assert_eq!(t["scene"]["items"][1]["id"], 2);
    assert_eq!(
        t["scene"]["items"][2]["source"],
        json!({ "kind": "clone", "source": 2 })
    );
    assert_eq!(t["scene"]["vertical"].as_array().unwrap().len(), 1);
    assert_eq!(t["scene"]["vertical"][0]["item_id"], 2);
    assert_eq!(validate(&t)["ok"], true, "{}", validate(&t));
}

#[test]
fn machine_specific_parts_are_marked_external_and_kept() {
    let t = from_scene(&fixture(), "Main");
    let ext = t["external"].as_array().unwrap();
    let has =
        |field: &str, kind: &str| ext.iter().any(|e| e["field"] == field && e["kind"] == kind);
    assert!(has("path", "file"), "{ext:?}");
    assert!(has("device", "device"));
    assert!(has("monitor_index", "device"));
    assert!(has("video_filters[1].path", "file"));
    // Kept, not stripped: a streamer with the same camera gets it working.
    assert_eq!(
        t["scene"]["items"][4]["source"]["path"],
        "D:\\art\\logo.png"
    );
    assert_eq!(t["scene"]["items"][1]["source"]["device"], "Logitech C920");
    // URLs travel and are not external.
    assert!(!ext.iter().any(|e| e["field"] == "url"));
}

#[test]
fn a_clone_of_a_source_outside_the_template_becomes_its_own_source() {
    let t = from_scene(&fixture(), "BRB");
    let it = &t["scene"]["items"][0];
    assert_eq!(it["source"]["kind"], "video_device");
    assert_eq!(it["source"]["device"], "Logitech C920");
    assert!(t["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "clone_materialized"));
    assert_eq!(validate(&t)["ok"], true);
    // A clone whose original is gone is left out, with a note.
    let mut broken = fixture();
    broken["scenes"][2]["items"][0]["source"]["source"] = json!(777);
    let t2 = from_scene(&broken, "BRB");
    assert_eq!(t2["scene"]["items"].as_array().unwrap().len(), 1);
    assert!(t2["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "clone_dropped"));
}

#[test]
fn scene_selection_by_name_index_and_hash() {
    let c = fixture();
    assert_eq!(from_scene(&c, "Alerts")["name"], "Alerts");
    assert_eq!(from_scene(&c, "1")["name"], "Alerts");
    assert_eq!(from_scene(&c, "#2")["name"], "BRB");
    let (code, _) = from_scene_raw(&c, "Nope");
    assert_eq!(code, FERROUS_TEMPLATES_E_NOT_FOUND);
    assert_eq!(from_scene_raw(&c, "#9").0, FERROUS_TEMPLATES_E_NOT_FOUND);
    // A scene literally named "1" wins over index 1.
    let mut odd = fixture();
    odd["scenes"][0]["name"] = json!("1");
    odd["scenes"][0]["items"]
        .as_array_mut()
        .unwrap()
        .retain(|i| i["source"]["kind"] != "scene");
    assert_eq!(
        from_scene(&odd, "1")["scene"]["items"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn a_nested_scene_that_does_not_exist_or_loops_is_refused() {
    let mut c = fixture();
    c["scenes"][0]["items"][3]["source"]["name"] = json!("Ghost");
    let (code, _) = from_scene_raw(&c, "Main");
    assert_eq!(code, FERROUS_TEMPLATES_E_VALIDATION);
    assert!(last_error().contains("Ghost"));
    let mut c = fixture();
    c["scenes"][1]["items"].as_array_mut().unwrap().push(item(
        40,
        "Back",
        json!({ "kind": "scene", "name": "Main" }),
    ));
    assert_eq!(from_scene_raw(&c, "Main").0, FERROUS_TEMPLATES_E_VALIDATION);
    assert!(last_error().contains("loop"));
}

#[test]
fn the_template_has_a_documented_field_order_and_is_deterministic() {
    let a = from_scene_raw(&fixture(), "Main").1.unwrap();
    let b = from_scene_raw(&fixture(), "Main").1.unwrap();
    assert_eq!(a, b, "same input, same bytes");
    let pos = |k: &str| {
        a.find(&format!("\"{k}\":"))
            .unwrap_or_else(|| panic!("{k}"))
    };
    let order = [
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
    for w in order.windows(2) {
        assert!(a.starts_with("{\"schema\""));
        assert!(
            a.find(&format!("\"{}\":", w[0])).unwrap() < a.find(&format!("\"{}\":", w[1])).unwrap()
                || w[0] == "app_version",
            "{} before {}",
            w[0],
            w[1]
        );
    }
    assert!(pos("schema") < pos("name") && pos("app_version") < pos("source_count"));
    assert!(!a.contains('\n'));
}

#[test]
fn set_meta_fills_the_dialog_fields_and_keeps_the_order() {
    let t = from_scene(&fixture(), "Main");
    let (tt, m) = (
        c(&t.to_string()),
        c(
            r#"{"name":"Stream layout","description":"Webcam, alerts","author":"Kelbo","created_at":"2026-12-03T22:00:00-05:00"}"#,
        ),
    );
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_templates_set_meta_json(tt.as_ptr(), m.as_ptr(), &mut out) },
        0
    );
    let text = take(out);
    assert!(text.starts_with("{\"schema\":\"ferrous.template/1\",\"name\":\"Stream layout\",\"description\":\"Webcam, alerts\",\"author\":\"Kelbo\",\"created_at\":\"2026-12-03T22:00:00-05:00\""));
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["scene"], t["scene"]);
    // Bad metadata is an argument error.
    let bad = c(r#"{"name":"  "}"#);
    assert_eq!(
        unsafe { ferrous_templates_set_meta_json(tt.as_ptr(), bad.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_INVALID
    );
    let long = c(&json!({ "author": "x".repeat(500) }).to_string());
    assert_eq!(
        unsafe { ferrous_templates_set_meta_json(tt.as_ptr(), long.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_INVALID
    );
}

// ---- validation ------------------------------------------------------------------------------

fn codes(v: &Value) -> Vec<String> {
    v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn validation_catches_a_nested_reference_outside_the_template() {
    let mut t = from_scene(&fixture(), "Main");
    t["nested_scenes"] = json!([]); // Alerts is referenced but no longer carried
    let v = validate(&t);
    assert_eq!(v["ok"], false);
    let e = v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["code"] == "nested_outside")
        .expect("nested_outside");
    assert_eq!(e["path"], "scene.items[3].source.name");
    assert!(e["message"].as_str().unwrap().contains("Alerts"));
}

#[test]
fn validation_catches_the_other_structural_mistakes() {
    let base = from_scene(&fixture(), "Main");
    type Mutation = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Mutation, &str)> = vec![
        (
            "schema",
            Box::new(|t| t["schema"] = json!("ferrous.template/2")),
            "schema",
        ),
        ("empty name", Box::new(|t| t["name"] = json!("  ")), "empty"),
        (
            "long name",
            Box::new(|t| t["name"] = json!("x".repeat(200))),
            "too_long",
        ),
        (
            "missing scene",
            Box::new(|t| {
                t.as_object_mut().unwrap().remove("scene");
            }),
            "missing",
        ),
        (
            "clone outside",
            Box::new(|t| t["scene"]["items"][2]["source"]["source"] = json!(500)),
            "clone_outside",
        ),
        (
            "duplicate id",
            Box::new(|t| t["scene"]["items"][1]["id"] = json!(1)),
            "duplicate_id",
        ),
        (
            "zero id",
            Box::new(|t| t["scene"]["items"][0]["id"] = json!(0)),
            "id",
        ),
        (
            "self nesting",
            Box::new(|t| t["scene"]["items"][3]["source"]["name"] = json!("Main")),
            "nested_cycle",
        ),
        (
            "orphan vertical",
            Box::new(|t| t["scene"]["vertical"][0]["item_id"] = json!(60)),
            "vertical_orphan",
        ),
        (
            "duplicate scene",
            Box::new(|t| t["nested_scenes"][0]["name"] = json!("main")),
            "duplicate_scene_name",
        ),
        (
            "no source",
            Box::new(|t| {
                t["scene"]["items"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("source");
            }),
            "missing",
        ),
        (
            "no transform",
            Box::new(|t| {
                t["scene"]["items"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("transform");
            }),
            "missing",
        ),
        (
            "filters type",
            Box::new(|t| t["scene"]["items"][0]["video_filters"] = json!("x")),
            "type",
        ),
    ];
    for (label, mutate, code) in cases {
        let mut t = base.clone();
        mutate(&mut t);
        let v = validate(&t);
        assert_eq!(v["ok"], false, "{label}");
        assert!(codes(&v).contains(&code.to_string()), "{label}: {v}");
    }
    // Not JSON, not an object.
    assert_eq!(
        validate_text("{nope")["errors"][0]["code"],
        "malformed_json"
    );
    assert_eq!(validate_text("[1]")["errors"][0]["code"], "malformed");
    // Stale derived fields are warnings, not errors.
    let mut t = base.clone();
    t["source_count"] = json!(1);
    t["requires"] = json!([]);
    let v = validate(&t);
    assert_eq!(v["ok"], true);
    let w: Vec<&str> = v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert!(w.contains(&"count_mismatch") && w.contains(&"requires_mismatch"));
}

// ---- apply -----------------------------------------------------------------------------------

#[test]
fn round_trip_through_a_template_keeps_everything_but_ids() {
    let src = fixture();
    let t = from_scene(&src, "Main");
    let target = json!({ "scenes": [{ "name": "Empty", "items": [] }], "current": 0, "next_id": 1, "transition": { "kind": { "kind": "fade" }, "duration_ms": 300 } });
    let out = apply(&target, &t, None);
    let coll = &out["collection"];
    assert_eq!(names(coll), ["Empty", "Main", "Alerts"]);
    let main = scene(coll, "Main");
    let orig = scene(&src, "Main");
    let (new_items, old_items) = (
        main["items"].as_array().unwrap(),
        orig["items"].as_array().unwrap(),
    );
    assert_eq!(new_items.len(), old_items.len());
    for (n, o) in new_items.iter().zip(old_items) {
        // Everything except the id is exactly what it was: filters, transform, flags, names.
        let (mut n2, mut o2) = (n.clone(), o.clone());
        for v in [&mut n2, &mut o2] {
            v.as_object_mut().unwrap().remove("id");
            if v["source"]["kind"] == "clone" {
                v["source"].as_object_mut().unwrap().remove("source");
            }
        }
        assert_eq!(n2, o2);
    }
    // The clone follows the new id of the webcam; the nested scene is still named Alerts.
    let (cam_id, clone_target) = (
        new_items[1]["id"].as_u64().unwrap(),
        new_items[2]["source"]["source"].as_u64().unwrap(),
    );
    assert_eq!(cam_id, clone_target);
    assert_eq!(new_items[3]["source"]["name"], "Alerts");
    assert_eq!(main["vertical"].as_array().unwrap().len(), 1);
    assert_eq!(main["vertical"][0]["item_id"], cam_id);
    assert_eq!(main["transition"], orig["transition"]);
    // Non-identity transform survives untouched.
    assert_eq!(new_items[1]["transform"], old_items[1]["transform"]);
    assert_eq!(new_items[1]["video_filters"], old_items[1]["video_filters"]);
    // Ids are fresh and above the target's counter; the collection still loads for real.
    assert!(all_ids(coll).iter().all(|id| *id >= 1));
    assert_eq!(
        out["collection"]["next_id"].as_u64().unwrap(),
        all_ids(coll).iter().max().unwrap() + 1
    );
    let typed = as_typed(coll);
    assert_eq!(typed.scenes[1].items[1].video_filters.len(), 2);
    assert_eq!(typed.scenes[1].items[1].transform.rotation, 7.5);
    let r = &out["report"];
    assert_eq!(r["scene_index"], 1);
    assert_eq!(r["scene_name"], "Main");
    assert_eq!(r["renamed"], json!([]));
    assert_eq!(r["missing_kinds"], json!([]));
    assert_eq!(r["remapped_sources"].as_array().unwrap().len(), 8);
}

#[test]
fn no_id_of_the_target_or_the_template_is_reused() {
    let t = from_scene(&fixture(), "Main");
    let tgt = target();
    let out = apply(&tgt, &t, None);
    let target_ids = all_ids(&tgt);
    let new_ids: Vec<u64> = out["report"]["remapped_sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["to"].as_u64().unwrap())
        .collect();
    assert_eq!(new_ids.len(), 8);
    for id in &new_ids {
        assert!(!target_ids.contains(id), "id {id} reused");
        assert!(*id >= 3, "ids start above the target's next_id");
    }
    let mut sorted = new_ids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 8);
    // Even with a stale counter, ids go above what exists.
    let mut stale = tgt.clone();
    stale["next_id"] = json!(1);
    let out2 = apply(&stale, &t, None);
    assert!(out2["report"]["remapped_sources"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["to"].as_u64().unwrap() > 2));
}

#[test]
fn applying_twice_gives_distinct_ids_and_names() {
    let t = from_scene(&fixture(), "Main");
    let once = apply(&target(), &t, None);
    let twice = apply(&once["collection"], &t, None);
    let coll = &twice["collection"];
    // "Alerts" exists in the target already: the nested scene is renamed, and the reference follows.
    assert_eq!(
        names(coll),
        [
            "Scene",
            "Alerts",
            "Main",
            "Alerts (2)",
            "Main (2)",
            "Alerts (3)"
        ]
    );
    assert_eq!(
        scene(coll, "Main")["items"][3]["source"]["name"],
        "Alerts (2)"
    );
    assert_eq!(
        scene(coll, "Main (2)")["items"][3]["source"]["name"],
        "Alerts (3)"
    );
    let ids = all_ids(coll);
    let mut uniq = ids.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(ids.len(), uniq.len(), "all ids are distinct");
    let r = &twice["report"];
    assert_eq!(r["scene_name"], "Main (2)");
    let renamed: Vec<(&str, &str)> = r["renamed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["from"].as_str().unwrap(), x["to"].as_str().unwrap()))
        .collect();
    assert_eq!(renamed, [("Main", "Main (2)"), ("Alerts", "Alerts (3)")]);
    // The clone in the second copy follows the second copy's webcam, not the first's.
    let second = scene(coll, "Main (2)");
    assert_eq!(
        second["items"][2]["source"]["source"],
        second["items"][1]["id"]
    );
    assert_ne!(
        second["items"][1]["id"],
        scene(coll, "Main")["items"][1]["id"]
    );
}

#[test]
fn naming_options_and_collisions() {
    let t = from_scene(&fixture(), "Main");
    // An explicit name is used as given.
    let out = apply(&target(), &t, Some(r#"{"scene_name":"Gameplay"}"#));
    assert_eq!(out["report"]["scene_name"], "Gameplay");
    assert_eq!(
        out["report"]["renamed"][0],
        json!({ "from": "Main", "to": "Gameplay", "reason": "requested" })
    );
    // An explicit name that is taken (ignoring case) is derived from.
    let out = apply(&target(), &t, Some(r#"{"scene_name":"scene"}"#));
    assert_eq!(out["report"]["scene_name"], "scene (2)");
    // With derive_name off, a collision is an error and nothing is built.
    let (code, o) = apply_raw(
        &target(),
        &t,
        Some(r#"{"scene_name":"Scene","derive_name":false}"#),
    );
    assert_eq!(code, FERROUS_TEMPLATES_E_CONFLICT);
    assert!(o.is_none());
    // ...but a free name is fine with it off.
    let brb = from_scene(&fixture(), "BRB");
    assert_eq!(
        apply_raw(
            &target(),
            &brb,
            Some(r#"{"scene_name":"Free","derive_name":false}"#)
        )
        .0,
        0
    );
    // The nested scene that collides can't be skipped by derive_name off either.
    assert_eq!(
        apply_raw(&target(), &t, Some(r#"{"derive_name":false}"#)).0,
        FERROUS_TEMPLATES_E_CONFLICT
    );
    // make_current points at the new scene; the default leaves the current scene alone.
    assert_eq!(apply(&target(), &t, None)["collection"]["current"], 1);
    assert_eq!(
        apply(&target(), &t, Some(r#"{"make_current":true}"#))["collection"]["current"],
        2
    );
    // Bad options are argument errors.
    for bad in [
        r#"{"scene_name":3}"#,
        r#"{"derive_name":"yes"}"#,
        r#"{"supported_kinds":"all"}"#,
        r#"[1]"#,
        "{nope",
        r#"{"scene_name":""}"#,
    ] {
        assert_eq!(
            apply_raw(&target(), &t, Some(bad)).0,
            FERROUS_TEMPLATES_E_INVALID,
            "{bad}"
        );
    }
}

#[test]
fn kinds_missing_from_the_build_are_reported_and_skipped() {
    let t = from_scene(&fixture(), "Main");
    let out = apply(
        &target(),
        &t,
        Some(
            r#"{"supported_kinds":["display_capture","scene","clone","browser","color","image","text"]}"#,
        ),
    );
    let r = &out["report"];
    assert_eq!(r["missing_kinds"], json!(["video_device"]));
    let coll = &out["collection"];
    let main = scene(coll, "Main");
    // The webcam is gone, and so is its clone, and its vertical placement.
    let kinds: Vec<&str> = main["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["source"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["display_capture", "scene", "image", "text"]);
    assert!(main.get("vertical").is_none());
    let skipped = r["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2);
    assert!(skipped
        .iter()
        .any(|s| s["reason"] == "unsupported_kind" && s["kind"] == "video_device"));
    assert!(skipped
        .iter()
        .any(|s| s["reason"] == "clone_original_unavailable"));
    let codes: Vec<&str> = r["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"unsupported_kind") && codes.contains(&"clone_original_unavailable"));
    // No id was spent on skipped items: ids stay dense.
    assert_eq!(r["remapped_sources"].as_array().unwrap().len(), 6);
    assert_eq!(coll["next_id"], 3 + 6);
    // A kind this library has never heard of is skipped too, never kept.
    let mut future = t.clone();
    future["scene"]["items"][0]["source"] = json!({ "kind": "hologram", "depth": 3 });
    let out = apply(&target(), &future, None);
    assert_eq!(out["report"]["missing_kinds"], json!(["hologram"]));
    assert!(!out["collection"].to_string().contains("hologram"));
}

#[test]
fn external_paths_and_devices_are_warned_about() {
    let t = from_scene(&fixture(), "Main");
    let out = apply(&target(), &t, None);
    let w = out["report"]["warnings"].as_array().unwrap();
    let has = |code: &str, frag: &str| {
        w.iter()
            .any(|x| x["code"] == code && x["message"].as_str().unwrap().contains(frag))
    };
    assert!(has("external_file", "logo.png"));
    assert!(has("external_file", "warm.cube"));
    assert!(has("external_device", "Logitech C920"));
}

#[test]
fn applying_never_touches_the_rest_of_the_target() {
    let t = from_scene(&fixture(), "Alerts");
    let tgt = target();
    let out = apply(&tgt, &t, None);
    let coll = &out["collection"];
    assert_eq!(coll["scenes"][0], tgt["scenes"][0]);
    assert_eq!(coll["scenes"][1], tgt["scenes"][1]);
    assert_eq!(coll["transition"], tgt["transition"]);
    assert_eq!(coll["current"], tgt["current"]);
    // A template made from a scene with nothing special still validates and applies.
    assert_eq!(names(coll), ["Scene", "Alerts", "Alerts (2)"]);
}

#[test]
fn applying_is_deterministic() {
    let t = from_scene(&fixture(), "Main");
    let a = apply_raw(&target(), &t, Some(r#"{"make_current":true}"#))
        .1
        .unwrap();
    let b = apply_raw(&target(), &t, Some(r#"{"make_current":true}"#))
        .1
        .unwrap();
    assert_eq!(a, b);
}

#[test]
fn an_invalid_template_is_refused_before_anything_is_built() {
    let mut t = from_scene(&fixture(), "Main");
    t["nested_scenes"] = json!([]);
    let (code, out) = apply_raw(&target(), &t, None);
    assert_eq!(code, FERROUS_TEMPLATES_E_VALIDATION);
    assert!(out.is_none());
    assert!(last_error().contains("nested_outside"));
    let mut t = from_scene(&fixture(), "Main");
    t["schema"] = json!("other/1");
    assert_eq!(apply_raw(&target(), &t, None).0, FERROUS_TEMPLATES_E_SCHEMA);
    assert_eq!(
        apply_raw(
            &json!({ "nothing": 1 }),
            &from_scene(&fixture(), "Main"),
            None
        )
        .0,
        FERROUS_TEMPLATES_E_MALFORMED
    );
}

// ---- merge -----------------------------------------------------------------------------------

#[test]
fn merge_remaps_ids_renames_scenes_and_keeps_the_current_scene() {
    let tgt = target();
    let out = merge(&tgt, &fixture(), None);
    let coll = &out["collection"];
    assert_eq!(
        names(coll),
        ["Scene", "Alerts", "Main", "Alerts (2)", "BRB"]
    );
    // Current is the same scene it was (index 1, "Alerts" of the target).
    assert_eq!(coll["current"], 1);
    assert_eq!(out["report"]["current_scene"], "Alerts");
    assert_eq!(coll["scenes"][1], tgt["scenes"][1]);
    // The nested reference follows the rename.
    assert_eq!(
        scene(coll, "Main")["items"][3]["source"]["name"],
        "Alerts (2)"
    );
    // Every source id is new, and clones follow, including across scenes.
    let ids = all_ids(coll);
    let mut uniq = ids.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(ids.len(), uniq.len());
    let old_ids: Vec<u64> = all_ids(&fixture());
    let merged_ids: Vec<u64> = ids.iter().copied().skip(2).collect();
    assert_eq!(merged_ids.len(), old_ids.len());
    assert!(merged_ids.iter().all(|id| *id >= 3));
    let cam = scene(coll, "Main")["items"][1]["id"].clone();
    assert_eq!(scene(coll, "Main")["items"][2]["source"]["source"], cam);
    assert_eq!(scene(coll, "BRB")["items"][0]["source"]["source"], cam);
    assert_eq!(
        out["collection"]["next_id"].as_u64().unwrap(),
        ids.iter().max().unwrap() + 1
    );
    let r = &out["report"];
    assert_eq!(r["policy"], "rename");
    assert_eq!(r["scenes_added"], 3);
    assert_eq!(
        r["renamed"],
        json!([{ "from": "Alerts", "to": "Alerts (2)", "reason": "collision" }])
    );
    assert_eq!(r["remapped_sources"].as_array().unwrap().len(), 10);
    as_typed(coll);
}

#[test]
fn merge_keeps_current_by_identity_even_when_it_is_the_last_scene() {
    let mut tgt = target();
    tgt["current"] = json!(0);
    let out = merge(&tgt, &fixture(), None);
    assert_eq!(out["collection"]["current"], 0);
    assert_eq!(out["report"]["current_scene"], "Scene");
    // An out-of-range current in the target is clamped like the loader does.
    let mut tgt = target();
    tgt["current"] = json!(9);
    assert!(
        merge(&tgt, &fixture(), None)["collection"]["current"]
            .as_u64()
            .unwrap()
            < 5
    );
}

#[test]
fn merge_with_skip_leaves_conflicting_scenes_out() {
    let out = merge(&target(), &fixture(), Some(r#"{"conflict":"skip"}"#));
    let coll = &out["collection"];
    assert_eq!(names(coll), ["Scene", "Alerts", "Main", "BRB"]);
    let r = &out["report"];
    assert_eq!(r["policy"], "skip");
    assert_eq!(
        r["skipped_scenes"],
        json!([{ "scene": "Alerts", "reason": "name_exists" }])
    );
    assert_eq!(r["renamed"], json!([]));
    // Main still nests "Alerts": by name, that is now the target's own Alerts scene.
    assert_eq!(scene(coll, "Main")["items"][3]["source"]["name"], "Alerts");
    // The target's Alerts scene is untouched.
    assert_eq!(coll["scenes"][1], target()["scenes"][1]);
    assert_eq!(r["scenes_added"], 2);
    // A skipped scene's sources are not added, and a clone of one is reported and dropped.
    let mut src = fixture();
    src["scenes"][2]["items"][0]["source"]["source"] = json!(20);
    let out = merge(&target(), &src, Some(r#"{"conflict":"skip"}"#));
    assert_eq!(
        scene(&out["collection"], "BRB")["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(out["report"]["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["reason"] == "clone_original_unavailable"));
}

#[test]
fn merge_reports_missing_kinds_and_rejects_bad_options() {
    let out = merge(
        &target(),
        &fixture(),
        Some(
            r#"{"supported_kinds":["display_capture","scene","clone","browser","color","image","text","video_device"]}"#,
        ),
    );
    assert_eq!(out["report"]["missing_kinds"], json!(["obs_plugin"]));
    assert_eq!(
        scene(&out["collection"], "BRB")["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        merge_raw(&target(), &fixture(), Some(r#"{"conflict":"overwrite"}"#)).0,
        FERROUS_TEMPLATES_E_INVALID
    );
    // Merging a collection into itself duplicates everything under new names and ids.
    let me = fixture();
    let out = merge(&me, &me, None);
    assert_eq!(
        names(&out["collection"]),
        ["Main", "Alerts", "BRB", "Main (2)", "Alerts (2)", "BRB (2)"]
    );
    assert_eq!(
        scene(&out["collection"], "Main (2)")["items"][3]["source"]["name"],
        "Alerts (2)"
    );
    let ids = all_ids(&out["collection"]);
    let mut u = ids.clone();
    u.sort();
    u.dedup();
    assert_eq!(ids.len(), u.len());
    // Deterministic.
    assert_eq!(merge_raw(&me, &me, None).1, merge_raw(&me, &me, None).1);
}

// ---- store -----------------------------------------------------------------------------------

struct Store(std::path::PathBuf);

impl Store {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ferrous-templates-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        crate::store::set_dir_for_thread(Some(dir.join("templates")));
        Store(dir)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        crate::store::set_dir_for_thread(None);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn save(name: &str, t: &Value) -> i32 {
    let (n, t) = (c(name), c(&t.to_string()));
    unsafe { ferrous_templates_save(n.as_ptr(), t.as_ptr()) }
}

fn list() -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_templates_list_json(&mut out) }, 0);
    serde_json::from_str(&take(out)).unwrap()
}

fn load(name: &str) -> (i32, Option<String>) {
    let n = c(name);
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_templates_load(n.as_ptr(), &mut out) };
    (code, (!out.is_null()).then(|| take(out)))
}

#[test]
fn store_save_list_load_delete() {
    let s = Store::new("crud");
    assert_eq!(
        list()["templates"],
        json!([]),
        "a missing folder is an empty list"
    );
    let t = from_scene(&fixture(), "Main");
    assert_eq!(save("Stream layout", &t), 0);
    assert_eq!(save("alerts only", &from_scene(&fixture(), "Alerts")), 0);
    let l = list();
    let rows = l["templates"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alerts only", "Stream layout"]
    );
    assert_eq!(rows[1]["source_count"], 8);
    assert_eq!(rows[1]["ok"], true);
    assert!(l["dir"].as_str().unwrap().ends_with("templates"));
    // Load gives back the same template, byte for byte, and saving again replaces it.
    let (code, text) = load("Stream layout");
    assert_eq!(code, 0);
    assert_eq!(serde_json::from_str::<Value>(&text.unwrap()).unwrap(), t);
    let mut t2 = t.clone();
    t2["description"] = json!("v2");
    assert_eq!(save("Stream layout", &t2), 0);
    assert_eq!(
        serde_json::from_str::<Value>(&load("Stream layout").1.unwrap()).unwrap()["description"],
        "v2"
    );
    assert_eq!(list()["templates"].as_array().unwrap().len(), 2);
    // Delete.
    let n = c("alerts only");
    assert_eq!(unsafe { ferrous_templates_delete(n.as_ptr()) }, 0);
    assert_eq!(
        unsafe { ferrous_templates_delete(n.as_ptr()) },
        FERROUS_TEMPLATES_E_NOT_FOUND
    );
    assert_eq!(load("alerts only").0, FERROUS_TEMPLATES_E_NOT_FOUND);
    // No temp files are left behind.
    let leftovers: Vec<_> = std::fs::read_dir(s.0.join("templates"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
    drop(s);
}

#[test]
fn store_rejects_names_that_could_escape_or_clash() {
    let _s = Store::new("names");
    let t = from_scene(&fixture(), "Main");
    for bad in [
        "../evil",
        "..\\evil",
        "a/b",
        "a\\b",
        "C:\\x",
        "..",
        ".",
        " lead",
        "trail ",
        "dot.",
        "CON",
        "nul.txt",
        "com1",
        "LPT9",
        "a|b",
        "q?",
        "x*y",
        "tab\tname",
        &"n".repeat(65),
    ] {
        assert_eq!(save(bad, &t), FERROUS_TEMPLATES_E_UNSAFE_NAME, "{bad:?}");
    }
    assert_eq!(save("com0", &t), 0, "COM0 is not a device name");
    assert_eq!(save("Ünïcode ✓", &t), 0);
    // Nothing was written outside the store.
    assert_eq!(list()["templates"].as_array().unwrap().len(), 2);
    for bad in ["../x", "a/b"] {
        assert_eq!(load(bad).0, FERROUS_TEMPLATES_E_UNSAFE_NAME);
        let n = c(bad);
        assert_eq!(
            unsafe { ferrous_templates_delete(n.as_ptr()) },
            FERROUS_TEMPLATES_E_UNSAFE_NAME
        );
    }
}

#[test]
fn store_rejects_case_insensitive_duplicates() {
    let _s = Store::new("case");
    let t = from_scene(&fixture(), "Main");
    assert_eq!(save("Overlay", &t), 0);
    assert_eq!(save("overlay", &t), FERROUS_TEMPLATES_E_CONFLICT);
    assert!(last_error().contains("Overlay"));
    assert_eq!(save("OVERLAY", &t), FERROUS_TEMPLATES_E_CONFLICT);
    assert_eq!(save("Overlay", &t), 0, "the exact name is an update");
    assert_eq!(list()["templates"].as_array().unwrap().len(), 1);
    // Loading by another case finds it.
    assert_eq!(load("OVERLAY").0, 0);
}

#[test]
fn store_validates_what_it_saves_and_survives_a_corrupt_folder() {
    let s = Store::new("corrupt");
    let mut bad = from_scene(&fixture(), "Main");
    bad["nested_scenes"] = json!([]);
    assert_eq!(save("bad", &bad), FERROUS_TEMPLATES_E_VALIDATION);
    let mut wrong = from_scene(&fixture(), "Main");
    wrong["schema"] = json!("x/1");
    assert_eq!(save("wrong", &wrong), FERROUS_TEMPLATES_E_SCHEMA);
    assert!(!s.0.join("templates").join("bad.ftemplate.json").exists());
    let n = c("junk");
    let t = c("not json");
    assert_eq!(
        unsafe { ferrous_templates_save(n.as_ptr(), t.as_ptr()) },
        FERROUS_TEMPLATES_E_MALFORMED
    );
    // Damaged files on disk are listed as damaged, never hidden, and never break the list.
    assert_eq!(save("good", &from_scene(&fixture(), "Main")), 0);
    let dir = s.0.join("templates");
    std::fs::write(dir.join("garbage.ftemplate.json"), "{{{").unwrap();
    std::fs::write(dir.join("empty.ftemplate.json"), "").unwrap();
    std::fs::write(dir.join("binary.ftemplate.json"), [0xff, 0xfe, 0x00]).unwrap();
    std::fs::write(dir.join("wrongschema.ftemplate.json"), r#"{"schema":"x"}"#).unwrap();
    std::fs::write(dir.join("a:b.ftemplate.json"), "{}").ok();
    std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
    std::fs::create_dir(dir.join("folder.ftemplate.json")).unwrap();
    let l = list();
    let rows = l["templates"].as_array().unwrap();
    let ok: Vec<&str> = rows
        .iter()
        .filter(|r| r["ok"] == true)
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(ok, ["good"]);
    for name in ["garbage", "empty", "binary", "wrongschema"] {
        let row = rows
            .iter()
            .find(|r| r["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(row["ok"], false);
        assert!(row["error"].as_str().unwrap().len() > 3);
        assert_eq!(load(name).0, FERROUS_TEMPLATES_E_CORRUPT, "{name}");
    }
    assert!(!rows
        .iter()
        .any(|r| r["name"] == "notes" || r["name"] == "folder"));
    // A corrupt entry can be deleted.
    let n = c("garbage");
    assert_eq!(unsafe { ferrous_templates_delete(n.as_ptr()) }, 0);
}

#[test]
fn store_import_and_export_move_files() {
    let s = Store::new("io");
    let t = from_scene(&fixture(), "Main");
    let file = s.0.join("shared.json");
    std::fs::create_dir_all(&s.0).unwrap();
    std::fs::write(&file, t.to_string()).unwrap();
    let p = c(file.to_str().unwrap());
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_templates_import(p.as_ptr(), &mut out) }, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&take(out)).unwrap()["name"],
        "Main"
    );
    // Importing the same name again is a conflict.
    assert_eq!(
        unsafe { ferrous_templates_import(p.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_CONFLICT
    );
    // A template whose display name is not a legal file name gets a safe store name.
    let mut odd = t.clone();
    odd["name"] = json!("Alerts/Overlay: v2?");
    let f2 = s.0.join("odd.json");
    std::fs::write(&f2, odd.to_string()).unwrap();
    let p2 = c(f2.to_str().unwrap());
    assert_eq!(
        unsafe { ferrous_templates_import(p2.as_ptr(), &mut out) },
        0
    );
    assert_eq!(
        serde_json::from_str::<Value>(&take(out)).unwrap()["name"],
        "Alerts_Overlay_ v2_"
    );
    // Bad files.
    let junk = s.0.join("junk.json");
    std::fs::write(&junk, "nope").unwrap();
    let pj = c(junk.to_str().unwrap());
    assert_eq!(
        unsafe { ferrous_templates_import(pj.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_MALFORMED
    );
    let missing = c(s.0.join("missing.json").to_str().unwrap());
    assert_eq!(
        unsafe { ferrous_templates_import(missing.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_NOT_FOUND
    );
    let big = s.0.join("big.json");
    std::fs::write(&big, vec![b' '; 8 * 1024 * 1024 + 1]).unwrap();
    let pb = c(big.to_str().unwrap());
    assert_eq!(
        unsafe { ferrous_templates_import(pb.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_TOO_LARGE
    );
    // Export writes the stored template, atomically, and refuses folders and missing folders.
    let dest = s.0.join("out.json");
    let (pd, name) = (c(dest.to_str().unwrap()), c("Main"));
    assert_eq!(
        unsafe { ferrous_templates_export(pd.as_ptr(), name.as_ptr()) },
        0
    );
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&dest).unwrap()).unwrap(),
        t
    );
    let nodir = c(s.0.join("nope").join("x.json").to_str().unwrap());
    assert_eq!(
        unsafe { ferrous_templates_export(nodir.as_ptr(), name.as_ptr()) },
        FERROUS_TEMPLATES_E_IO
    );
    let folder = c(s.0.to_str().unwrap());
    assert_eq!(
        unsafe { ferrous_templates_export(folder.as_ptr(), name.as_ptr()) },
        FERROUS_TEMPLATES_E_INVALID
    );
    let ghost = c("Ghost");
    assert_eq!(
        unsafe { ferrous_templates_export(pd.as_ptr(), ghost.as_ptr()) },
        FERROUS_TEMPLATES_E_NOT_FOUND
    );
    // The exported file imports into a clean store again.
    let _clean = Store::new("io2");
    assert_eq!(
        unsafe { ferrous_templates_import(pd.as_ptr(), &mut out) },
        0
    );
}

// ---- bounds and arguments --------------------------------------------------------------------

#[test]
fn oversized_input_is_refused_not_parsed() {
    let (huge, t) = (c(&" ".repeat(8 * 1024 * 1024 + 1)), c("{}"));
    let mut out = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_templates_validate_json(huge.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_TOO_LARGE
        );
        assert_eq!(
            ferrous_templates_apply_json(t.as_ptr(), huge.as_ptr(), std::ptr::null(), &mut out),
            FERROUS_TEMPLATES_E_TOO_LARGE
        );
        let big_opts = c(&format!("{{\"scene_name\":\"{}\"}}", "x".repeat(70_000)));
        assert_eq!(
            ferrous_templates_apply_json(t.as_ptr(), t.as_ptr(), big_opts.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_TOO_LARGE
        );
        let sel = c(&"s".repeat(2000));
        assert_eq!(
            ferrous_templates_from_scene_json(t.as_ptr(), sel.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_TOO_LARGE
        );
    }
    assert!(out.is_null());
}

#[test]
fn deeply_nested_json_is_an_error_not_a_crash() {
    let deep = format!("{}1{}", "[".repeat(5000), "]".repeat(5000));
    assert_eq!(validate_text(&deep)["errors"][0]["code"], "malformed_json");
    let (code, _) = from_scene_raw(&json!({ "scenes": [{ "name": "a", "items": [] }] }), "a");
    assert_eq!(code, 0);
    let (c1, s) = (c(&deep), c("a"));
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_templates_from_scene_json(c1.as_ptr(), s.as_ptr(), &mut out) },
        FERROUS_TEMPLATES_E_MALFORMED
    );
}

#[test]
fn null_and_invalid_arguments_are_errors_not_crashes() {
    let (x, empty) = (c("{}"), c(""));
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        let np = std::ptr::null();
        // from_scene
        assert_eq!(
            ferrous_templates_from_scene_json(np, x.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_from_scene_json(x.as_ptr(), np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_from_scene_json(x.as_ptr(), x.as_ptr(), std::ptr::null_mut()),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_from_scene_json(empty.as_ptr(), x.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_from_scene_json(x.as_ptr(), x.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_MALFORMED
        );
        // set_meta, validate
        assert_eq!(
            ferrous_templates_set_meta_json(np, x.as_ptr(), &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_set_meta_json(x.as_ptr(), np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_validate_json(np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_validate_json(x.as_ptr(), std::ptr::null_mut()),
            FERROUS_TEMPLATES_E_INVALID
        );
        // apply, merge: options may be null, the documents may not
        assert_eq!(
            ferrous_templates_apply_json(np, x.as_ptr(), np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_apply_json(x.as_ptr(), np, np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_apply_json(x.as_ptr(), x.as_ptr(), np, std::ptr::null_mut()),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_merge_json(np, x.as_ptr(), np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_merge_json(x.as_ptr(), np, np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_merge_json(x.as_ptr(), x.as_ptr(), np, &mut out),
            FERROUS_TEMPLATES_E_MALFORMED
        );
        // store
        assert_eq!(
            ferrous_templates_save(np, x.as_ptr()),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_save(x.as_ptr(), np),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_load(np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_load(x.as_ptr(), std::ptr::null_mut()),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(ferrous_templates_delete(np), FERROUS_TEMPLATES_E_INVALID);
        assert_eq!(
            ferrous_templates_import(np, &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_export(np, x.as_ptr()),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_export(x.as_ptr(), np),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert_eq!(
            ferrous_templates_list_json(std::ptr::null_mut()),
            FERROUS_TEMPLATES_E_INVALID
        );
        // Not UTF-8.
        let bad = [0x7b_u8, 0xff, 0xfe, 0];
        assert_eq!(
            ferrous_templates_validate_json(bad.as_ptr().cast(), &mut out),
            FERROUS_TEMPLATES_E_INVALID
        );
        assert!(last_error().contains("UTF-8"));
        ferrous_templates_string_free(std::ptr::null_mut());
    }
    assert!(out.is_null());
    assert_eq!(
        ferrous_templates_abi_version(),
        FERROUS_TEMPLATES_ABI_VERSION
    );
    let v = unsafe { CStr::from_ptr(ferrous_templates_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-templates-ffi "));
}

#[test]
fn hostile_collections_never_panic() {
    let t = from_scene(&fixture(), "Main");
    let weird: Vec<Value> = vec![
        json!({}),
        json!({ "scenes": [] }),
        json!({ "scenes": "x" }),
        json!({ "scenes": [1] }),
        json!({ "scenes": [{ "name": "a" }] }),
        json!({ "scenes": [{ "name": 3, "items": [] }] }),
        json!({ "scenes": [{ "name": "a", "items": [{}] }] }),
        json!({ "scenes": [{ "name": "a", "items": [{ "id": u64::MAX, "name": "x", "source": { "kind": "color" } }] }] }),
        json!({ "scenes": [{ "name": "a", "items": [{ "id": -1 }] }] }),
        json!({ "scenes": [{ "name": "a", "items": [] }], "next_id": u64::MAX }),
        json!({ "scenes": [{ "name": "a", "items": [] }], "next_id": "x", "current": "y" }),
    ];
    for w in &weird {
        let (c1, c2) = (apply_raw(w, &t, None).0, merge_raw(w, w, None).0);
        let ok = |c: i32| c == 0 || (-11..0).contains(&c);
        assert!(ok(c1) && ok(c2), "{w}");
        let code = from_scene_raw(w, "a").0;
        assert!(ok(code), "{w}");
    }
    // The largest possible id fails cleanly instead of overflowing the counter.
    let max = &weird[7];
    assert_eq!(apply_raw(max, &t, None).0, FERROUS_TEMPLATES_E_MALFORMED);
    let high = &weird[9];
    let r = apply_raw(high, &t, None);
    assert!(r.0 == 0 || r.0 == FERROUS_TEMPLATES_E_TOO_LARGE);
}

// ---- the real source kinds -----------------------------------------------------------------------

#[test]
fn the_known_kinds_are_exactly_the_core_source_kinds() {
    // Exhaustive: adding or removing a SourceConfig variant stops this compiling until the list and
    // the match are updated.
    fn tag(s: &SourceConfig) -> &'static str {
        match s {
            SourceConfig::DisplayCapture { .. } => "display_capture",
            SourceConfig::DxgiDisplayCapture { .. } => "dxgi_display_capture",
            SourceConfig::WindowCapture { .. } => "window_capture",
            SourceConfig::GameCapture { .. } => "game_capture",
            SourceConfig::Image { .. } => "image",
            SourceConfig::Color { .. } => "color",
            SourceConfig::TestPattern { .. } => "test_pattern",
            SourceConfig::VideoDevice { .. } => "video_device",
            SourceConfig::Text { .. } => "text",
            SourceConfig::Scene { .. } => "scene",
            SourceConfig::Clone { .. } => "clone",
            // Not a template kind: a template carries no groups in v1 (member `parent` ids would
            // need remapping), so `Group` is deliberately absent from `KNOWN_KINDS` and `samples`.
            SourceConfig::Group => "group",
            SourceConfig::Browser { .. } => "browser",
            SourceConfig::LinkReceiver { .. } => "link_receiver",
            SourceConfig::Plugin { .. } => "plugin",
            SourceConfig::ObsPlugin { .. } => "obs_plugin",
            SourceConfig::ApplicationAudio { .. } => "application_audio",
            SourceConfig::Media { .. } => "media",
        }
    }
    let samples = vec![
        SourceConfig::DisplayCapture {
            monitor_index: 0,
            display_id: None,
            capture_cursor: true,
            max_fps: 0,
        },
        SourceConfig::DxgiDisplayCapture {
            monitor_index: 0,
            display_id: None,
            capture_cursor: true,
            max_fps: 0,
        },
        SourceConfig::WindowCapture {
            title_contains: "x".into(),
            window_id: None,
            capture_cursor: true,
            max_fps: 0,
        },
        SourceConfig::GameCapture {
            program: "".into(),
            capture_cursor: true,
            capture_audio: false,
            max_fps: 0,
        },
        SourceConfig::Image {
            path: "a.png".into(),
        },
        SourceConfig::Color {
            bgra: [0; 4],
            width: 1,
            height: 1,
        },
        SourceConfig::TestPattern {
            width: 1,
            height: 1,
        },
        SourceConfig::VideoDevice {
            device: "d".into(),
            device_path: None,
            resolution: None,
            fps: None,
            audio_device: None,
        },
        SourceConfig::Text {
            text: "t".into(),
            from_file: None,
            font: "".into(),
            size: 1.0,
            bgra: [0; 4],
            outline: ([0; 4], 0),
            background: [0; 4],
            align: Default::default(),
            wrap_width: 0,
        },
        SourceConfig::Scene { name: "s".into() },
        SourceConfig::Clone { source: 1 },
        SourceConfig::Browser {
            url: "u".into(),
            width: 1,
            height: 1,
            fps: 0,
            css: "".into(),
            auto_size: true,
        },
        SourceConfig::LinkReceiver {
            sender: "s".into(),
            pin: "".into(),
        },
        SourceConfig::Plugin {
            plugin: "p".into(),
            settings: "".into(),
        },
        SourceConfig::ObsPlugin {
            type_id: "t".into(),
            name: "".into(),
            settings: "".into(),
        },
        SourceConfig::ApplicationAudio {
            process: "p".into(),
        },
        SourceConfig::Media {
            input: "i".into(),
            looping: false,
            hw_decode: true,
        },
    ];
    let mut kinds: Vec<&str> = samples.iter().map(tag).collect();
    kinds.sort();
    assert_eq!(
        kinds,
        model::KNOWN_KINDS,
        "KNOWN_KINDS must list every SourceConfig variant"
    );
    for s in &samples {
        let v = serde_json::to_value(s).unwrap();
        assert_eq!(v["kind"], tag(s), "the serde tag is the kind name");
    }
}

#[test]
fn what_apply_writes_loads_as_a_real_collection_for_every_kind() {
    // One scene with a source of every kind, round-tripped through a template into an empty target.
    let mut items = Vec::new();
    for (i, k) in model::KNOWN_KINDS.iter().enumerate() {
        let id = (i + 1) as u64;
        let source = match *k {
            "clone" => json!({ "kind": "clone", "source": 1 }),
            "scene" => continue,
            "display_capture" | "dxgi_display_capture" => {
                json!({ "kind": k, "monitor_index": 0, "capture_cursor": true, "max_fps": 0 })
            }
            "window_capture" => {
                json!({ "kind": k, "title_contains": "x", "capture_cursor": true, "max_fps": 0 })
            }
            "game_capture" => json!({ "kind": k, "program": "", "capture_cursor": true }),
            "image" => json!({ "kind": k, "path": "a.png" }),
            "color" => json!({ "kind": k, "bgra": [0,0,0,0], "width": 1, "height": 1 }),
            "test_pattern" => json!({ "kind": k, "width": 1, "height": 1 }),
            "video_device" => json!({ "kind": k, "device": "d" }),
            "text" => json!({ "kind": k, "text": "t", "size": 1.0, "bgra": [0,0,0,0] }),
            "browser" => json!({ "kind": k, "url": "u", "width": 1, "height": 1 }),
            "link_receiver" => json!({ "kind": k, "sender": "s" }),
            "plugin" => json!({ "kind": k, "plugin": "p" }),
            "obs_plugin" => json!({ "kind": k, "type_id": "t" }),
            "application_audio" => json!({ "kind": k, "process": "p" }),
            "media" => json!({ "kind": k, "input": "i", "looping": false }),
            other => panic!("{other}"),
        };
        items.push(item(id, k, source));
    }
    // The clone's original is item 1 (application_audio).
    let coll = json!({ "scenes": [{ "name": "Everything", "items": items }], "current": 0, "next_id": 100 });
    as_typed(&coll);
    let t = from_scene(&coll, "Everything");
    let out = apply(
        &json!({ "scenes": [{ "name": "Scene", "items": [] }], "next_id": 1 }),
        &t,
        None,
    );
    let typed = as_typed(&out["collection"]);
    assert_eq!(typed.scenes[1].items.len(), 16);
    assert!(out["report"]["missing_kinds"]
        .as_array()
        .unwrap()
        .is_empty());
    // Every item survives the typed round trip unchanged.
    let again = serde_json::to_value(&typed).unwrap();
    assert_eq!(again["scenes"][1]["items"].as_array().unwrap().len(), 16);
}
