//! End-to-end tests through the C ABI, on the fixtures under `tests/fixtures`.

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::ptr;

use ferrous_core::{SceneCollection, Settings, SourceConfig};
use ferrous_obsimport_ffi::*;
use serde_json::Value;

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(rel)
}

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    let p = ferrous_obsimport_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Calls an ABI function that fills `out`; frees the string; returns (code, text).
fn call(f: impl FnOnce(*mut *mut c_char) -> i32) -> (i32, Option<String>) {
    let mut out: *mut c_char = ptr::null_mut();
    let code = f(&mut out);
    let text = if out.is_null() {
        None
    } else {
        let t = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
        unsafe { ferrous_obsimport_string_free(out) };
        Some(t)
    };
    (code, text)
}

fn ok_json(r: (i32, Option<String>)) -> Value {
    assert_eq!(r.0, FERROUS_OBSIMPORT_OK, "error: {}", last_error());
    serde_json::from_str(&r.1.expect("out string")).unwrap()
}

fn import_file(rel: &str) -> Value {
    let p = cs(fixture(rel).to_str().unwrap());
    ok_json(call(|o| unsafe { ferrous_obs_import_file(p.as_ptr(), o) }))
}

fn collection_of(v: &Value) -> SceneCollection {
    serde_json::from_value(v["collection"].clone()).expect("collection deserialises")
}

fn row<'a>(v: &'a Value, scene: &str, item: &str) -> &'a Value {
    v["report"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["scene"] == scene && r["item"] == item)
        .unwrap_or_else(|| panic!("no row {scene}/{item}"))
}

// ---- preamble ----

#[test]
fn version_and_strings() {
    assert_eq!(ferrous_obsimport_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_obsimport_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-obsimport-ffi"));
    assert_eq!(
        ferrous_obsimport_version_string(),
        ferrous_obsimport_version_string()
    );
    unsafe { ferrous_obsimport_string_free(ptr::null_mut()) };
}

#[test]
fn last_error_is_per_thread_and_not_cleared_by_success() {
    let (code, _) = call(|o| unsafe { ferrous_obs_import_json(cs("{").as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_FORMAT);
    let msg = last_error();
    assert!(msg.contains("not valid JSON"), "{msg}");
    // success does not clear it
    let _ = ok_json(call(|o| unsafe {
        ferrous_obs_scan_json(cs("/nonexistent-obs").as_ptr(), o)
    }));
    assert_eq!(last_error(), msg);
    // another thread starts clean
    let other = std::thread::spawn(|| ferrous_obsimport_last_error().is_null())
        .join()
        .unwrap();
    assert!(other);
}

#[test]
fn null_and_empty_arguments() {
    let mut out: *mut c_char = ptr::null_mut();
    let empty = cs("");
    unsafe {
        assert_eq!(
            ferrous_obs_import_file(ptr::null(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_import_file(empty.as_ptr(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_import_json(ptr::null(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_import_json(empty.as_ptr(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_scan_json(ptr::null(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_apply_profile(ptr::null(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_apply_profile(empty.as_ptr(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_apply_profile_onto(empty.as_ptr(), empty.as_ptr(), &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
        // null `out`
        let p = cs("x");
        assert_eq!(
            ferrous_obs_import_json(p.as_ptr(), ptr::null_mut()),
            FERROUS_OBSIMPORT_E_INVALID
        );
        assert_eq!(
            ferrous_obs_detect_json(ptr::null_mut()),
            FERROUS_OBSIMPORT_E_INVALID
        );
        // not UTF-8
        let bad = [0xffu8, 0xfe, 0];
        assert_eq!(
            ferrous_obs_import_file(bad.as_ptr() as *const c_char, &mut out),
            FERROUS_OBSIMPORT_E_INVALID
        );
    }
    assert!(out.is_null());
}

// ---- discovery ----

#[test]
fn detect_reports_a_well_formed_result() {
    // An installed OBS is a normal outcome too: assert the contract, not this machine.
    let v = ok_json(call(|o| unsafe { ferrous_obs_detect_json(o) }));
    assert!(v["found"].is_boolean(), "found must be a boolean");
    if v["found"] == false {
        assert!(v["install"].is_null());
    } else {
        assert!(v["install"].is_object(), "a found install is an object");
        assert!(v["install"]["root"].is_string(), "an install has a root");
    }
}

#[test]
fn scan_of_an_empty_directory_is_found_false() {
    // `scan` takes an explicit root, so the negative case does not depend on the machine.
    let empty = tempdir("scan-none");
    let p = cs(empty.to_str().unwrap());
    let v = ok_json(call(|o| unsafe { ferrous_obs_scan_json(p.as_ptr(), o) }));
    assert_eq!(v["found"], false);
    assert!(v["install"].is_null());
}

#[test]
fn scan_fixture_directory() {
    let root = fixture("obs-home");
    let p = cs(root.to_str().unwrap());
    let v = ok_json(call(|o| unsafe { ferrous_obs_scan_json(p.as_ptr(), o) }));
    assert_eq!(v["found"], true);
    let i = &v["install"];
    assert_eq!(i["root"], root.to_str().unwrap());
    let names = |k: &str| -> Vec<String> {
        i[k].as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names("scenes"), ["Empty", "Odd Setup", "Streaming"]);
    assert_eq!(names("profiles"), ["Bare", "Streaming"]);
    for e in i["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .chain(i["profiles"].as_array().unwrap())
    {
        assert!(std::path::Path::new(e["path"].as_str().unwrap()).exists());
    }
}

#[test]
fn scan_of_a_folder_that_is_not_obs_is_found_false() {
    for p in ["/nonexistent-obs-dir", env!("CARGO_MANIFEST_DIR")] {
        let c = cs(p);
        let v = ok_json(call(|o| unsafe { ferrous_obs_scan_json(c.as_ptr(), o) }));
        assert_eq!(v["found"], false, "{p}");
    }
}

// ---- import ----

#[test]
fn three_scene_collection_maps_every_kind() {
    let v = import_file("streaming-three-scenes.json");
    assert_eq!(v["schema"], "ferrous.obsimport/1");
    let c = collection_of(&v);
    let names: Vec<_> = c.scenes.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["Gameplay", "Starting Soon", "Just Chatting", "Cam Group"]
    );
    assert_eq!(c.current, 0);
    assert_eq!(c.transition.duration_ms, 450);

    let kind = |scene: &str, item: &str| {
        row(&v, scene, item)["ferrous_kind"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(kind("Gameplay", "Game"), "game_capture");
    assert_eq!(kind("Gameplay", "Screen"), "display_capture");
    assert_eq!(kind("Gameplay", "Cam Group"), "scene");
    assert_eq!(kind("Gameplay", "Alerts"), "browser");
    assert_eq!(kind("Gameplay", "Chat Tilt"), "text");
    assert_eq!(kind("Gameplay", "Game Audio"), "application_audio");
    assert_eq!(kind("Starting Soon", "Backdrop"), "color");
    assert_eq!(kind("Starting Soon", "Logo"), "image");
    assert_eq!(kind("Starting Soon", "Intro Loop"), "media");
    assert_eq!(kind("Just Chatting", "Gameplay"), "scene");
    assert_eq!(kind("Cam Group", "Webcam"), "video_device");
    assert_eq!(kind("Cam Group", "Cam Frame"), "image");
    for r in v["report"]["sources"].as_array().unwrap() {
        assert_eq!(r["status"], "mapped", "{r}");
        assert!(r["obs_kind"].as_str().unwrap().len() > 2);
    }
    // game capture follows the window only when OBS was in window mode
    let game = c.scenes[0].items.iter().find(|i| i.name == "Game").unwrap();
    match &game.source {
        SourceConfig::GameCapture { program, .. } => assert_eq!(program, "Hades2.exe"),
        other => panic!("{other:?}"),
    }
    // nested scene references resolve to scenes in the collection
    for s in &c.scenes {
        for it in &s.items {
            if let SourceConfig::Scene { name } = &it.source {
                assert!(
                    c.scenes.iter().any(|x| &x.name == name),
                    "dangling nested scene {name}"
                );
            }
        }
    }
}

#[test]
fn counts_and_filters() {
    let v = import_file("streaming-three-scenes.json");
    let r = &v["report"];
    assert_eq!(r["counts"]["scenes"], 4);
    assert_eq!(r["counts"]["items"], 15);
    assert_eq!(r["counts"]["filters"], 4);
    assert_eq!(r["counts"]["mapped"], 15);
    assert_eq!(r["counts"]["unsupported"], 0);
    assert_eq!(r["counts"]["bridged"], 0);
    // sharpen has no Ferrous filter: reported, with the item and a reason
    let f = r["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "filter")
        .expect("filter row");
    assert_eq!(f["item"], "Webcam");
    assert_eq!(f["what"], "sharpness_filter_v2");
    assert_eq!(f["scenes"], serde_json::json!(["Cam Group"]));
    assert!(f["reason"].as_str().unwrap().contains("no equivalent"));
    assert!(f["message"]
        .as_str()
        .unwrap()
        .contains("sharpness_filter_v2"));
    // the filter chain survives on the item
    let c = collection_of(&v);
    let cam = c.scenes[3]
        .items
        .iter()
        .find(|i| i.name == "Webcam")
        .unwrap();
    assert_eq!(cam.video_filters.len(), 2);
    let audio = c.scenes[0]
        .items
        .iter()
        .find(|i| i.name == "Game Audio")
        .unwrap();
    assert_eq!(audio.audio_filters.len(), 2);
    assert_eq!(audio.audio_sync_ms, 150);
    assert!((audio.audio_volume - 0.6).abs() < 1e-6);
    // the global desktop audio device is reported, not dropped
    assert!(r["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["kind"] == "audio_device" && s["item"] == "DesktopAudioDevice1"));
}

#[test]
fn a_repeated_source_name_keeps_both_rows_and_their_kinds() {
    let text = r#"{"name":"x","scene_order":[{"name":"S"}],"sources":[
        {"id":"scene","name":"S","settings":{"items":[
          {"name":"Display","pos":{"x":0,"y":0},"scale":{"x":1,"y":1}},
          {"name":"Display","pos":{"x":100,"y":0},"scale":{"x":1,"y":1}}]}},
        {"id":"monitor_capture","name":"Display","settings":{"monitor":0}},
        {"id":"color_source_v3","name":"Display","settings":{"color":4278190335}}]}"#;
    let t = cs(text);
    let v = ok_json(call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) }));
    let rows = v["report"]["sources"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    // Both OBS items are listed with the source they actually resolved to, not one row twice.
    assert_eq!(rows[0]["obs_kind"], "monitor_capture");
    assert_eq!(rows[1]["obs_kind"], "color_source_v3");
    assert!(rows[0]["item_id"].as_u64() != rows[1]["item_id"].as_u64());
    // The second was imported under a unique name; the report says so in a `rename` entry.
    let renamed = v["report"]["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "rename")
        .expect("rename entry");
    assert_eq!(renamed["item"], "Display");
    assert!(renamed["reason"].as_str().unwrap().contains("Display (2)"));
    // Aligned by pairing, not the `rows_incomplete` fallback.
    assert!(!v["report"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "rows_incomplete"));
}

#[test]
fn transforms_survive() {
    let v = import_file("streaming-three-scenes.json");
    let c = collection_of(&v);
    let tilt = c.scenes[0]
        .items
        .iter()
        .find(|i| i.name == "Chat Tilt")
        .unwrap();
    let t = &tilt.transform;
    assert_eq!((t.x, t.y), (100.5, 400.25));
    assert_eq!((t.scale_x, t.scale_y), (1.5, 0.75));
    assert_eq!(t.crop, [8, 4, 12, 6]);
    assert_eq!(t.rotation, 12.5);
    let cam = c.scenes[3]
        .items
        .iter()
        .find(|i| i.name == "Webcam")
        .unwrap();
    assert_eq!(cam.transform.crop, [40, 10, 40, 10]);
    assert_eq!((cam.transform.x, cam.transform.scale_x), (1500.0, 0.5));
    let screen = c.scenes[0]
        .items
        .iter()
        .find(|i| i.name == "Screen")
        .unwrap();
    assert!(!screen.visible);
}

#[test]
fn ids_are_unique_and_stable() {
    let a = import_file("streaming-three-scenes.json");
    let b = import_file("streaming-three-scenes.json");
    let ids = |v: &Value| -> Vec<u64> {
        collection_of(v)
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().map(|i| i.id))
            .collect()
    };
    let (ia, ib) = (ids(&a), ids(&b));
    assert_eq!(ia, ib, "same input, same ids");
    let mut u = ia.clone();
    u.sort_unstable();
    u.dedup();
    assert_eq!(u.len(), ia.len(), "ids unique across the whole collection");
    assert!(!ia.contains(&0));
    // rows carry the item id the collection holds
    let from_rows: Vec<u64> = a["report"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["item_id"].as_u64().unwrap())
        .collect();
    let mut sorted_rows = from_rows.clone();
    sorted_rows.sort_unstable();
    let mut sorted_ids = ia.clone();
    sorted_ids.sort_unstable();
    assert_eq!(sorted_rows, sorted_ids);
}

#[test]
fn import_file_and_import_json_agree() {
    let path = fixture("streaming-three-scenes.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let a = import_file("streaming-three-scenes.json");
    let t = cs(&text);
    let b = ok_json(call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) }));
    assert_eq!(a, b);
}

#[test]
fn collection_round_trips_through_core_deserialisation() {
    // `ferrous_engine_set_collection` deserialises a `SceneCollection` and validates ids; do both.
    for f in ["streaming-three-scenes.json", "unsupported-items.json"] {
        let v = import_file(f);
        let text = serde_json::to_string(&v["collection"]).unwrap();
        let c: SceneCollection = serde_json::from_str(&text).unwrap();
        assert!(!c.scenes.is_empty());
        let mut seen = std::collections::HashSet::new();
        for s in &c.scenes {
            for it in &s.items {
                assert!(it.id != 0 && seen.insert(it.id), "{f}: id {}", it.id);
            }
        }
        // and again: serialising what core produced gives the same JSON
        assert_eq!(serde_json::to_value(&c).unwrap(), v["collection"], "{f}");
        // fresh ids after import never collide with the imported ones
        let mut c2 = c.clone();
        assert!(
            !seen.contains(&c2.alloc_id()),
            "{f}: next_id was not carried"
        );
    }
}

#[test]
fn unsupported_items_are_enumerated_with_reasons() {
    let v = import_file("unsupported-items.json");
    let r = &v["report"];
    let c = collection_of(&v);
    // nothing dropped silently: every OBS item has a row
    assert_eq!(r["sources"].as_array().unwrap().len(), 5);
    assert_eq!(
        c.scenes[0].items.len(),
        4,
        "Ghost has no source in the file"
    );
    let ghost = row(&v, "Main", "Ghost");
    assert_eq!(
        (ghost["status"].as_str(), ghost["bridged"].as_bool()),
        (Some("unsupported"), Some(false))
    );
    assert!(ghost["reason"]
        .as_str()
        .unwrap()
        .contains("not in the OBS file"));
    for (item, kind) in [
        ("Visualizer", "spectralizer"),
        ("Mic", "wasapi_input_capture"),
        ("Slides", "slideshow"),
    ] {
        let row = row(&v, "Main", item);
        assert_eq!(row["status"], "unsupported", "{item}");
        assert_eq!(row["bridged"], true, "{item}");
        assert_eq!(row["ferrous_kind"], "obs_plugin");
        assert_eq!(row["obs_kind"], kind);
        let reason = row["reason"].as_str().unwrap();
        assert!(
            reason.contains(kind) && reason.contains("OBS Studio"),
            "{reason}"
        );
    }
    // a plugin is told apart from an OBS built-in in the reason
    assert!(row(&v, "Main", "Visualizer")["reason"]
        .as_str()
        .unwrap()
        .contains("plugin"));
    assert!(row(&v, "Main", "Mic")["reason"]
        .as_str()
        .unwrap()
        .contains("built-in"));
    assert_eq!(row(&v, "Main", "Plain")["status"], "mapped");
    assert_eq!(r["counts"]["mapped"], 1);
    assert_eq!(r["counts"]["unsupported"], 4);
    assert_eq!(r["counts"]["bridged"], 3);
    let kinds = r["kinds"].as_array().unwrap();
    assert!(kinds
        .iter()
        .any(|k| k["obs_kind"] == "spectralizer" && k["status"] == "unsupported"));
    // skipped: two filters, the transition and both global devices, each with a reason
    let skipped = r["skipped"].as_array().unwrap();
    let kinds_of = |k: &str| skipped.iter().filter(|s| s["kind"] == k).count();
    assert_eq!(kinds_of("filter"), 2);
    assert_eq!(kinds_of("transition"), 1);
    assert_eq!(kinds_of("audio_device"), 2);
    assert_eq!(kinds_of("source"), 1);
    for s in skipped {
        assert!(!s["reason"].as_str().unwrap().is_empty());
        assert!(!s["message"].as_str().unwrap().is_empty());
    }
    let tr = skipped.iter().find(|s| s["kind"] == "transition").unwrap();
    assert_eq!(tr["what"], "spin_transition_plugin");
    assert!(r["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "needs_obs"));
    // an unsupported source still imports as a usable collection
    assert!(matches!(
        c.scenes[0].items[0].source,
        SourceConfig::ObsPlugin { .. }
    ));
}

#[test]
fn missing_source_is_an_unsupported_row_and_skipped_entry() {
    let text = r#"{"name":"x","scene_order":[{"name":"S"}],"sources":[
        {"id":"scene","name":"S","settings":{"items":[
          {"name":"Gone","pos":{"x":0,"y":0},"scale":{"x":1,"y":1}},
          {"name":"Here","pos":{"x":0,"y":0},"scale":{"x":1,"y":1}}]}},
        {"id":"color_source_v3","name":"Here","settings":{}}]}"#;
    let t = cs(text);
    let v = ok_json(call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) }));
    let gone = row(&v, "S", "Gone");
    assert_eq!(gone["status"], "unsupported");
    assert_eq!(gone["bridged"], false);
    assert!(gone["item_id"].is_null());
    let s = &v["report"]["skipped"][0];
    assert_eq!(
        (s["kind"].as_str(), s["item"].as_str()),
        (Some("source"), Some("Gone"))
    );
    assert_eq!(v["report"]["counts"]["items"], 1);
}

#[test]
fn nested_scene_problems_are_warnings() {
    let text = r#"{"name":"x","scene_order":[{"name":"A"},{"name":"B"}],"sources":[
        {"id":"scene","name":"A","settings":{"items":[{"name":"B"}]}},
        {"id":"scene","name":"B","settings":{"items":[{"name":"A"},{"name":"Nowhere"}]}},
        {"id":"scene","name":"Nowhere","settings":{"items":[]}}]}"#;
    let t = cs(text);
    let v = ok_json(call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) }));
    assert!(v["report"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "scene_cycle"));
}

// ---- failure paths ----

#[test]
fn malformed_empty_and_non_object_input_fail_cleanly() {
    let cases: &[(&str, i32, &str)] = &[
        (
            "not json at all",
            FERROUS_OBSIMPORT_E_FORMAT,
            "not valid JSON",
        ),
        (
            "{\"sources\": [",
            FERROUS_OBSIMPORT_E_FORMAT,
            "not valid JSON",
        ),
        ("   \n\t ", FERROUS_OBSIMPORT_E_INVALID, "empty"),
        ("[1,2,3]", FERROUS_OBSIMPORT_E_FORMAT, "JSON object"),
        ("\"text\"", FERROUS_OBSIMPORT_E_FORMAT, "JSON object"),
        ("null", FERROUS_OBSIMPORT_E_FORMAT, "JSON object"),
        ("{}", FERROUS_OBSIMPORT_E_FORMAT, "no scenes"),
        (
            "{\"name\":\"x\",\"sources\":[]}",
            FERROUS_OBSIMPORT_E_FORMAT,
            "no scenes",
        ),
    ];
    for (text, want, needle) in cases {
        let t = cs(text);
        let (code, out) = call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) });
        assert_eq!(code, *want, "{text:?}");
        assert!(out.is_none(), "{text:?}: no output on failure");
        assert!(last_error().contains(needle), "{text:?}: {}", last_error());
    }
}

#[test]
fn oversized_input_is_rejected() {
    // 64 MiB + 1 of valid-looking JSON whitespace around an object.
    let big = format!("{{\"pad\":\"{}\"}}", "x".repeat(64 * 1024 * 1024));
    let t = cs(&big);
    let (code, out) = call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_TOO_LARGE);
    assert!(out.is_none());
    assert!(last_error().contains("limit"), "{}", last_error());
    // the same through a file, which is refused by size before it is read
    let dir = tempdir("big-file");
    let f = dir.join("big.json");
    std::fs::write(&f, &big).unwrap();
    let p = cs(f.to_str().unwrap());
    let (code, _) = call(|o| unsafe { ferrous_obs_import_file(p.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_TOO_LARGE);
    // exactly at the bound is not "too large" (it fails later, as not an OBS collection)
    let at = format!("{{\"pad\":\"{}\"}}", "x".repeat(64 * 1024 * 1024 - 10));
    assert_eq!(at.len(), 64 * 1024 * 1024);
    let t = cs(&at);
    let (code, _) = call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_FORMAT);
}

#[test]
fn missing_and_unreadable_paths() {
    let p = cs("/nonexistent/collection.json");
    let (code, _) = call(|o| unsafe { ferrous_obs_import_file(p.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_NOT_FOUND);
    let dir = cs(env!("CARGO_MANIFEST_DIR"));
    let (code, _) = call(|o| unsafe { ferrous_obs_import_file(dir.as_ptr(), o) });
    assert_eq!(
        code, FERROUS_OBSIMPORT_E_INVALID,
        "a folder is not a collection"
    );
    let e = cs(fixture("obs-home/basic/scenes/Empty.json")
        .to_str()
        .unwrap());
    let (code, _) = call(|o| unsafe { ferrous_obs_import_file(e.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_FORMAT);
    assert!(last_error().contains("no scenes"));
}

#[test]
fn byte_order_mark_is_accepted() {
    let text = format!(
        "\u{feff}{}",
        std::fs::read_to_string(fixture("unsupported-items.json")).unwrap()
    );
    let t = cs(&text);
    let v = ok_json(call(|o| unsafe { ferrous_obs_import_json(t.as_ptr(), o) }));
    assert_eq!(v["report"]["counts"]["scenes"], 1);
}

// ---- profile ----

const KEY: &str = "SECRETKEY";

#[test]
fn apply_profile_maps_what_it_can_and_never_leaks_the_key() {
    let dir = fixture("obs-home/basic/profiles/Streaming");
    let p = cs(dir.to_str().unwrap());
    let (code, text) = call(|o| unsafe { ferrous_obs_apply_profile(p.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_OK, "{}", last_error());
    let text = text.unwrap();
    assert!(
        !text.contains(KEY),
        "the stream key must not appear anywhere in the result"
    );
    assert!(!last_error().contains(KEY));
    let v: Value = serde_json::from_str(&text).unwrap();
    let s: Settings =
        serde_json::from_value(v["settings"].clone()).expect("a whole Settings document");
    assert_eq!((s.video.base_width, s.video.base_height), (2560, 1440));
    assert_eq!((s.video.output_width, s.video.output_height), (1920, 1080));
    assert_eq!(s.video.fps, 60);
    assert_eq!(s.stream.encoder.bitrate_kbps, 6000);
    assert_eq!(s.stream.audio_bitrate_kbps, 160);
    assert_eq!(s.record.folder, PathBuf::from("D:/Recordings"));
    assert_eq!(s.stream.service, "Twitch");
    assert_eq!(s.stream.server, "rtmp://live.example.invalid/app");
    assert!(s.stream.key.is_empty());
    let applied: Vec<&str> = v["applied"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    for want in [
        "Canvas size",
        "Frame rate",
        "Stream video bitrate",
        "Audio bitrate",
        "Recordings folder",
        "Streaming service",
        "Streaming server",
    ] {
        assert!(
            applied.iter().any(|a| a.starts_with(want)),
            "{want} in {applied:?}"
        );
    }
    // the importer's closing note about the encoder choice is a warning
    let warnings = v["warnings"].as_array().unwrap();
    assert!(warnings
        .iter()
        .any(|w| w.as_str().unwrap().starts_with("Encoder choice")));
    assert!(!applied.iter().any(|a| a.starts_with("Encoder choice")));
}

#[test]
fn apply_profile_warns_about_what_the_profile_lacks() {
    let dir = fixture("obs-home/basic/profiles/Bare");
    let p = cs(dir.to_str().unwrap());
    let v = ok_json(call(|o| unsafe {
        ferrous_obs_apply_profile(p.as_ptr(), o)
    }));
    assert!(v["applied"].as_array().unwrap().is_empty());
    let w: Vec<&str> = v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(w.iter().any(|m| m.contains("canvas")), "{w:?}");
    assert!(w.iter().any(|m| m.contains("frame rate")));
    assert!(w.iter().any(|m| m.contains("recording folder")));
    assert!(w.iter().any(|m| m.contains("streaming service")));
    // nothing changed: the document equals the defaults
    assert_eq!(
        v["settings"],
        serde_json::to_value(Settings::default()).unwrap()
    );
}

#[test]
fn apply_profile_onto_keeps_the_callers_settings_and_key() {
    let mut base = Settings::default();
    base.stream.key = "my-own-key-777".into();
    base.video.fps = 24;
    base.stream.audio_bitrate_kbps = 96;
    let base_json = serde_json::to_string(&base).unwrap();
    let dir = fixture("obs-home/basic/profiles/Streaming");
    let (d, b) = (cs(dir.to_str().unwrap()), cs(&base_json));
    let v = ok_json(call(|o| unsafe {
        ferrous_obs_apply_profile_onto(d.as_ptr(), b.as_ptr(), o)
    }));
    let s: Settings = serde_json::from_value(v["settings"].clone()).unwrap();
    assert_eq!(s.video.fps, 60, "profile value wins");
    assert_eq!(
        s.stream.key, "my-own-key-777",
        "the caller's key is preserved inside settings"
    );
    // the caller's key appears only inside `settings`
    let mut rest = v.clone();
    rest.as_object_mut().unwrap().remove("settings");
    assert!(!rest.to_string().contains("my-own-key-777"));
    assert!(!rest.to_string().contains(KEY));
    // bad base documents
    for bad in ["not json", "[1]", "{\"video\": 5}"] {
        let b = cs(bad);
        let (code, _) =
            call(|o| unsafe { ferrous_obs_apply_profile_onto(d.as_ptr(), b.as_ptr(), o) });
        assert_eq!(code, FERROUS_OBSIMPORT_E_INVALID, "{bad}");
    }
}

#[test]
fn apply_profile_bad_folders() {
    let none = cs("/nonexistent/profile");
    let (code, _) = call(|o| unsafe { ferrous_obs_apply_profile(none.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_NOT_FOUND);
    let not_a_profile = cs(env!("CARGO_MANIFEST_DIR"));
    let (code, _) = call(|o| unsafe { ferrous_obs_apply_profile(not_a_profile.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_FORMAT);
    assert!(last_error().contains("basic.ini"));
    let file = cs(fixture("streaming-three-scenes.json").to_str().unwrap());
    let (code, _) = call(|o| unsafe { ferrous_obs_apply_profile(file.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_INVALID);
}

#[test]
fn oversized_profile_file_is_rejected() {
    let dir = tempdir("big-profile");
    std::fs::write(dir.join("basic.ini"), "x".repeat(1024 * 1024 + 1)).unwrap();
    let p = cs(dir.to_str().unwrap());
    let (code, _) = call(|o| unsafe { ferrous_obs_apply_profile(p.as_ptr(), o) });
    assert_eq!(code, FERROUS_OBSIMPORT_E_TOO_LARGE);
}

fn tempdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ferrous_obsimport_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
