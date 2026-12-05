use std::ffi::{c_char, CStr, CString};

use ferrous_core::scene::SceneCollection;
use serde_json::{json, Value};

use crate::*;

// ---- fixtures and helpers --------------------------------------------------------------------

fn transform() -> Value {
    json!({ "x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "crop": [0, 0, 0, 0], "opacity": 1.0 })
}

fn item(id: u64, name: &str, source: Value) -> Value {
    json!({
        "id": id, "name": name, "source": source, "visible": true, "locked": false,
        "keep_running": false, "transform": transform(), "video_filters": [], "audio_filters": [],
        "audio_tracks": 1, "audio_monitor": 0, "audio_volume": 1.0, "audio_muted": false,
        "audio_sync_ms": 0
    })
}

fn color() -> Value {
    json!({ "kind": "color", "bgra": [0, 0, 0, 255], "width": 100, "height": 50 })
}

fn nest(scene: &str) -> Value {
    json!({ "kind": "scene", "name": scene })
}

fn scene(name: &str, items: Vec<Value>) -> Value {
    json!({ "name": name, "items": items })
}

fn coll(scenes: Vec<Value>) -> Value {
    json!({ "scenes": scenes, "current": 0, "next_id": 100, "transition": serde_json::to_value(ferrous_core::scene::Transition::default()).unwrap() })
}

/// A collection with nothing wrong in it.
fn valid() -> Value {
    coll(vec![
        scene(
            "Main",
            vec![item(1, "Cam", color()), item(2, "Alerts", nest("Alerts"))],
        ),
        scene("Alerts", vec![item(3, "Box", color())]),
    ])
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    // SAFETY: produced by the library under test.
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_scenecheck_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_scenecheck_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn run_check_text(c: &str, opts: Option<&str>) -> (i32, Option<String>) {
    let (c, o) = (cstr(c), opts.map(cstr));
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_scenecheck_json(
            c.as_ptr(),
            o.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
            &mut out,
        )
    };
    (code, (!out.is_null()).then(|| take(out)))
}

fn check_with(c: &Value, opts: Option<&str>) -> Value {
    let (code, text) = run_check_text(&c.to_string(), opts);
    assert_eq!(code, 0, "{}", last_error());
    serde_json::from_str(&text.unwrap()).unwrap()
}

fn check(c: &Value) -> Value {
    check_with(c, None)
}

fn fix_with(c: &Value, ids: &[&str], opts: Option<&str>) -> Value {
    let (c, i, o) = (
        cstr(&c.to_string()),
        cstr(&json!(ids).to_string()),
        opts.map(cstr),
    );
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_scenecheck_fix_json(
            c.as_ptr(),
            i.as_ptr(),
            o.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
            &mut out,
        )
    };
    assert_eq!(code, 0, "{}", last_error());
    serde_json::from_str(&take(out)).unwrap()
}

fn fix(c: &Value, ids: &[&str]) -> Value {
    fix_with(c, ids, None)
}

fn findings(r: &Value) -> &Vec<Value> {
    r["findings"].as_array().unwrap()
}

fn find<'a>(r: &'a Value, code: &str) -> Vec<&'a Value> {
    findings(r).iter().filter(|f| f["code"] == code).collect()
}

/// The one finding with this code, which must exist exactly once.
fn one<'a>(r: &'a Value, code: &str) -> &'a Value {
    let all = find(r, code);
    assert_eq!(all.len(), 1, "{code}: {:#?}", findings(r));
    all[0]
}

fn codes(r: &Value) -> Vec<String> {
    findings(r)
        .iter()
        .map(|f| f["code"].as_str().unwrap().to_string())
        .collect()
}

fn ids_of(c: &Value) -> Vec<u64> {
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

fn id_of(f: &Value) -> &str {
    f["id"].as_str().unwrap()
}

// ---- the valid collection --------------------------------------------------------------------

#[test]
fn a_valid_collection_has_no_findings() {
    let r = check(&valid());
    assert_eq!(r["ok"], true);
    assert_eq!(findings(&r).len(), 0, "{r}");
    assert_eq!(r["counts"], json!({ "error": 0, "warn": 0, "info": 0 }));
    assert_eq!(r["truncated"], false);
}

#[test]
fn the_fixtures_are_what_the_app_loads() {
    // The fixture is only worth testing against if the real model reads it.
    let typed: SceneCollection =
        serde_json::from_value(valid()).expect("fixture is a real collection");
    assert_eq!(typed.scenes.len(), 2);
    // And what the real model writes passes: the default collection and one built by the API.
    let mut c = SceneCollection::default();
    let b = c.add_scene("B");
    c.add_item_to(
        b,
        "Nested",
        ferrous_core::scene::SourceConfig::Scene {
            name: "Scene".into(),
        },
    );
    let r = check(&serde_json::to_value(&c).unwrap());
    assert_eq!(findings(&r).len(), 0, "{r}");
}

// ---- one fixture per code, with its severity and path ----------------------------------------

#[test]
fn duplicate_scene_names_are_errors_with_a_rename() {
    let c = coll(vec![
        scene("A", vec![item(1, "x", color())]),
        scene("B", vec![item(2, "x", color())]),
        scene("A", vec![item(3, "x", color())]),
    ]);
    let r = check(&c);
    let f = one(&r, "scene_name_duplicate");
    assert_eq!(f["severity"], "error");
    assert_eq!(f["path"], "scenes[2].name");
    assert_eq!(f["id"], "scene_name_duplicate@scenes[2].name");
    assert_eq!(f["fix"]["kind"], "rename_scene");
    assert!(f["fix"]["label"].as_str().unwrap().contains("A (2)"));
    assert_eq!(r["ok"], false);
}

#[test]
fn duplicate_source_ids_are_errors_without_a_fix() {
    let c = coll(vec![
        scene("A", vec![item(7, "x", color())]),
        scene("B", vec![item(7, "y", color()), item(8, "z", color())]),
    ]);
    let r = check(&c);
    let f = one(&r, "source_id_duplicate");
    assert_eq!(f["severity"], "error");
    assert_eq!(f["path"], "scenes[1].items[0]");
    assert!(f["message"]
        .as_str()
        .unwrap()
        .contains("scenes[0].items[0]"));
    assert!(f["fix"].is_null(), "an id is never changed");
}

#[test]
fn duplicate_item_names_are_per_scene_warnings() {
    let c = coll(vec![
        scene("A", vec![item(1, "Cam", color()), item(2, "Cam", color())]),
        scene("B", vec![item(3, "Cam", color())]), // the same name in another scene is fine
    ]);
    let r = check(&c);
    let f = one(&r, "item_name_duplicate");
    assert_eq!(f["severity"], "warn");
    assert_eq!(f["path"], "scenes[0].items[1].name");
    assert!(f["fix"].is_null());
}

#[test]
fn an_empty_scene_is_info() {
    let r = check(&coll(vec![
        scene("A", vec![item(1, "x", color())]),
        scene("Empty", vec![]),
    ]));
    let f = one(&r, "scene_empty");
    assert_eq!(f["severity"], "info");
    assert_eq!(f["path"], "scenes[1]");
    assert_eq!(r["ok"], true, "info does not fail the check");
}

#[test]
fn an_empty_source_name_is_a_warning_with_a_fill() {
    for name in ["", "   "] {
        let r = check(&coll(vec![scene(
            "A",
            vec![item(1, "ok", color()), item(2, name, color())],
        )]));
        let f = one(&r, "source_name_empty");
        assert_eq!(f["severity"], "warn");
        assert_eq!(f["path"], "scenes[0].items[1].name");
        assert_eq!(f["fix"]["kind"], "fill_source_name");
    }
    // A missing name is the same finding.
    let mut it = item(2, "x", color());
    it.as_object_mut().unwrap().remove("name");
    let r = check(&coll(vec![scene("A", vec![it])]));
    assert_eq!(
        one(&r, "source_name_empty")["path"],
        "scenes[0].items[0].name"
    );
}

#[test]
fn supported_kinds_is_checked_only_when_given() {
    let c = coll(vec![scene(
        "A",
        vec![
            item(1, "c", color()),
            item(2, "n", json!({ "kind": "hologram", "depth": 3 })),
        ],
    )]);
    assert_eq!(findings(&check(&c)).len(), 0, "no option, no kind check");
    assert_eq!(findings(&check_with(&c, Some("{}"))).len(), 0);
    assert_eq!(
        findings(&check_with(&c, Some(r#"{"supported_kinds":null}"#))).len(),
        0
    );

    let r = check_with(&c, Some(r#"{"supported_kinds":["color","scene"]}"#));
    let f = one(&r, "source_kind_unsupported");
    assert_eq!(f["severity"], "warn");
    assert_eq!(f["path"], "scenes[0].items[1]");
    assert!(f["message"].as_str().unwrap().contains("hologram"));
    // An empty list means nothing is supported.
    let r = check_with(&c, Some(r#"{"supported_kinds":[]}"#));
    assert_eq!(find(&r, "source_kind_unsupported").len(), 2);
}

#[test]
fn a_nested_scene_that_does_not_exist_is_an_error_with_a_destructive_fix() {
    let c = coll(vec![scene(
        "A",
        vec![item(1, "ok", color()), item(2, "Gone", nest("Nowhere"))],
    )]);
    let r = check(&c);
    let f = one(&r, "nested_scene_missing");
    assert_eq!(f["severity"], "error");
    assert_eq!(f["path"], "scenes[0].items[1]");
    assert!(f["message"].as_str().unwrap().contains("Nowhere"));
    assert_eq!(f["fix"]["kind"], "remove_item");
    assert!(f["fix"]["label"].as_str().unwrap().contains("destructive"));
}

#[test]
fn scene_cycles_are_found_directly_and_through_a_third_scene() {
    // Direct: A nests A.
    let c = coll(vec![scene("A", vec![item(1, "me", nest("A"))])]);
    let r = check(&c);
    let f = one(&r, "scene_cycle");
    assert_eq!(
        (f["severity"].as_str(), f["path"].as_str()),
        (Some("error"), Some("scenes[0].items[0]"))
    );
    assert!(f["message"].as_str().unwrap().contains("nests itself"));
    assert!(f["fix"].is_null());

    // Via a third: A -> B -> C -> A; every nesting on the loop is reported, the way in is not.
    let c = coll(vec![
        scene("Entry", vec![item(9, "in", nest("A"))]),
        scene("A", vec![item(1, "a", nest("B"))]),
        scene("B", vec![item(2, "b", nest("C"))]),
        scene("C", vec![item(3, "c", nest("A"))]),
    ]);
    let r = check(&c);
    let paths: Vec<_> = find(&r, "scene_cycle")
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "scenes[1].items[0]",
            "scenes[2].items[0]",
            "scenes[3].items[0]"
        ]
    );
    assert!(
        findings(&r).iter().all(|f| f["code"] == "scene_cycle"),
        "{r}"
    );
    assert_eq!(r["ok"], false);

    // Two scenes nesting the same third scene is not a cycle.
    let c = coll(vec![
        scene("A", vec![item(1, "x", nest("C"))]),
        scene("B", vec![item(2, "x", nest("C"))]),
        scene("C", vec![item(3, "x", color())]),
    ]);
    assert_eq!(findings(&check(&c)).len(), 0);
    // A long chain is not a cycle, and must not overflow the stack.
    let n = 20_000;
    let scenes: Vec<Value> = (0..n)
        .map(|i| {
            let it = if i + 1 < n {
                item(i as u64 + 1, "n", nest(&format!("S{}", i + 1)))
            } else {
                item(i as u64 + 1, "n", color())
            };
            scene(&format!("S{i}"), vec![it])
        })
        .collect();
    assert_eq!(findings(&check(&coll(scenes))).len(), 0);
}

#[test]
fn bad_transform_numbers_are_errors_with_a_per_field_reset() {
    let mut a = item(1, "nan", color());
    a["transform"]["x"] = Value::Null; // how serde_json writes a NaN
    a["transform"]["scale_y"] = json!(1e39); // past f32: infinite when read
    let mut b = item(2, "zero", color());
    b["transform"]["scale_x"] = json!(0.0);
    b["transform"]["scale_y"] = json!(-1.0); // a flip is legal
    let mut ok = item(3, "ok", color());
    ok["transform"]["x"] = json!(-500.0);
    ok["transform"]["scale_x"] = json!(-2.0);
    let r = check(&coll(vec![scene("A", vec![a, b, ok])]));
    let nf: Vec<_> = find(&r, "transform_non_finite")
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        nf,
        [
            "scenes[0].items[0].transform.x",
            "scenes[0].items[0].transform.scale_y"
        ]
    );
    let z = one(&r, "transform_scale_zero");
    assert_eq!(z["path"], "scenes[0].items[1].transform.scale_x");
    assert_eq!(z["severity"], "error");
    assert_eq!(z["fix"]["kind"], "reset_transform_value");
    assert_eq!(findings(&r).len(), 3, "{r}");
}

#[test]
fn a_crop_that_leaves_nothing_of_a_known_size_source_is_a_warning() {
    let mut a = item(1, "wide", color()); // 100 x 50
    a["transform"]["crop"] = json!([60, 0, 40, 0]); // 100 of 100 wide
    let mut b = item(2, "tall", color());
    b["transform"]["crop"] = json!([0, 30, 0, 21]); // 51 of 50 high
    let mut ok = item(3, "ok", color());
    ok["transform"]["crop"] = json!([49, 24, 50, 25]);
    // A capture has no size in the file: it cannot be judged.
    let mut cap = item(
        4,
        "screen",
        json!({ "kind": "display_capture", "monitor_index": 0, "capture_cursor": true }),
    );
    cap["transform"]["crop"] = json!([100000, 0, 100000, 0]);
    let r = check(&coll(vec![scene("A", vec![a, b, ok, cap])]));
    let paths: Vec<_> = find(&r, "crop_exceeds_source")
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "scenes[0].items[0].transform.crop",
            "scenes[0].items[1].transform.crop"
        ]
    );
    assert_eq!(find(&r, "crop_exceeds_source")[0]["severity"], "warn");
    assert!(find(&r, "crop_exceeds_source")[0]["fix"].is_null());
    assert_eq!(findings(&r).len(), 2);
}

#[test]
fn audio_tracks_and_monitor_ranges() {
    let mut a = item(1, "zero", color());
    a["audio_tracks"] = json!(0);
    let mut b = item(2, "big", color());
    b["audio_tracks"] = json!(64);
    let mut c = item(3, "edge", color());
    c["audio_tracks"] = json!(63);
    let mut d = item(4, "mon", color());
    d["audio_monitor"] = json!(3);
    let mut e = item(5, "mon2", color());
    e["audio_monitor"] = json!(2);
    let r = check(&coll(vec![scene("A", vec![a, b, c, d, e])]));
    let t: Vec<_> = find(&r, "audio_tracks_out_of_range")
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        t,
        [
            "scenes[0].items[0].audio_tracks",
            "scenes[0].items[1].audio_tracks"
        ]
    );
    let m = one(&r, "audio_monitor_out_of_range");
    assert_eq!(m["path"], "scenes[0].items[3].audio_monitor");
    assert_eq!(m["severity"], "warn");
    assert_eq!(m["fix"]["kind"], "clamp_audio_monitor");
    assert_eq!(
        find(&r, "audio_tracks_out_of_range")[0]["fix"]["kind"],
        "clamp_audio_tracks"
    );
    assert_eq!(findings(&r).len(), 3);
}

#[test]
fn keep_running_on_a_hidden_item_is_info() {
    let mut a = item(1, "hidden", color());
    a["visible"] = json!(false);
    a["keep_running"] = json!(true);
    let mut b = item(2, "shown", color());
    b["keep_running"] = json!(true);
    let mut c = item(3, "hidden but idle", color());
    c["visible"] = json!(false);
    let r = check(&coll(vec![scene("A", vec![a, b, c])]));
    let f = one(&r, "keep_running_hidden");
    assert_eq!(
        (f["severity"].as_str(), f["path"].as_str()),
        (Some("info"), Some("scenes[0].items[0]"))
    );
    assert_eq!(r["ok"], true);
}

#[test]
fn a_vertical_placement_for_an_item_not_in_the_scene_is_a_warning() {
    let mut s = scene("A", vec![item(1, "x", color()), item(2, "y", color())]);
    s["vertical"] = json!([
        { "item_id": 1, "visible": true, "transform": transform() },
        { "item_id": 99, "visible": true, "transform": transform() },
        { "item_id": 3, "visible": true, "transform": transform() }
    ]);
    // Item 3 exists, but in another scene: still not this scene's.
    let r = check(&coll(vec![s, scene("B", vec![item(3, "z", color())])]));
    let paths: Vec<_> = find(&r, "vertical_item_missing")
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["scenes[0].vertical[1]", "scenes[0].vertical[2]"]);
    assert_eq!(find(&r, "vertical_item_missing")[0]["severity"], "warn");
    assert!(
        find(&r, "vertical_item_missing")[0]["fix"].is_null(),
        "placements are never repaired"
    );
}

#[test]
fn a_current_scene_out_of_range_is_a_warning_with_a_clamp() {
    let mut c = valid();
    c["current"] = json!(5);
    let r = check(&c);
    let f = one(&r, "current_out_of_range");
    assert_eq!(
        (f["severity"].as_str(), f["path"].as_str()),
        (Some("warn"), Some("current"))
    );
    assert_eq!(f["fix"]["kind"], "clamp_current");
    c["current"] = json!(1);
    assert_eq!(findings(&check(&c)).len(), 0, "the last scene is in range");
    c["current"] = json!(2);
    assert_eq!(find(&check(&c), "current_out_of_range").len(), 1);
    // A saved file without `current` is the default (0), not a finding.
    c.as_object_mut().unwrap().remove("current");
    assert_eq!(findings(&check(&c)).len(), 0);
}

#[test]
fn extra_findings_beyond_the_brief_list() {
    // A collection with no scenes (the app would add one on load).
    let r = check(&json!({ "scenes": [] }));
    assert_eq!(one(&r, "collection_no_scenes")["severity"], "error");
    // A clone of an item that is not there.
    let c = coll(vec![scene(
        "A",
        vec![item(1, "c", json!({ "kind": "clone", "source": 42 }))],
    )]);
    let f = check(&c);
    let f = one(&f, "clone_source_missing");
    assert_eq!(
        (f["severity"].as_str(), f["path"].as_str()),
        (Some("warn"), Some("scenes[0].items[0]"))
    );
    // A clone of an item in another scene is fine.
    let c = coll(vec![
        scene(
            "A",
            vec![item(1, "c", json!({ "kind": "clone", "source": 2 }))],
        ),
        scene("B", vec![item(2, "o", color())]),
    ]);
    assert_eq!(findings(&check(&c)).len(), 0);
}

#[test]
fn malformed_pieces_are_structure_findings_not_panics() {
    let c = json!({ "scenes": [
        7,
        { "name": "A", "items": "no" },
        { "items": [] },
        { "name": "B", "items": [ 5, { "name": "x" }, { "id": 1, "name": "n", "source": 3, "transform": 4 },
            { "id": 2, "name": "m", "source": { "kind": "color", "width": 1, "height": 1 },
              "transform": { "x": "far", "crop": [1, 2] } } ] }
    ] });
    let r = check(&c);
    assert!(find(&r, "structure_invalid").len() >= 8, "{r}");
    assert_eq!(r["ok"], false);
    // The input still goes through a repair untouched.
    let out = fix(&c, &["structure_invalid@scenes[0]"]);
    assert_eq!(out["collection"], c);
    assert_eq!(
        out["skipped"][0]["reason"],
        "this finding has no automatic repair"
    );
}

// ---- check_paths -----------------------------------------------------------------------------

#[test]
fn check_paths_stats_media_image_and_lut_paths_only_when_asked() {
    let dir = std::env::temp_dir().join(format!("ferrous-scenecheck-paths-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let here = dir.join("here.png");
    std::fs::write(&here, b"x").unwrap();
    let gone = dir.join("gone.png");
    let (here_s, gone_s) = (here.to_str().unwrap(), gone.to_str().unwrap());
    let lut_gone = dir.join("look.cube");
    let video_gone = dir.join("clip.mp4");

    let mut with_lut = item(5, "graded", color());
    with_lut["video_filters"] = json!([
        { "kind": "scroll", "speed_x": 1.0, "speed_y": 0.0 },
        { "kind": "lut", "path": lut_gone.to_str().unwrap(), "amount": 1.0 }
    ]);
    let c = coll(vec![scene(
        "A",
        vec![
            item(1, "here", json!({ "kind": "image", "path": here_s })),
            item(2, "gone", json!({ "kind": "image", "path": gone_s })),
            item(
                3,
                "clip",
                json!({ "kind": "media", "input": video_gone.to_str().unwrap(), "looping": false }),
            ),
            item(
                4,
                "stream",
                json!({ "kind": "media", "input": "rtmp://example.invalid/live", "looping": false }),
            ),
            with_lut,
            item(6, "blank", json!({ "kind": "image", "path": "" })),
        ],
    )]);

    // Off by default: nothing is stat'ed, nothing is reported.
    assert_eq!(findings(&check(&c)).len(), 0);
    assert_eq!(
        findings(&check_with(&c, Some(r#"{"check_paths":false}"#))).len(),
        0
    );

    let r = check_with(&c, Some(r#"{"check_paths":true}"#));
    let missing = find(&r, "path_missing");
    let paths: Vec<_> = missing
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "scenes[0].items[1].source.path",
            "scenes[0].items[2].source.input",
            "scenes[0].items[4].video_filters[1].path",
            "scenes[0].items[5].source.path",
        ]
    );
    assert!(missing
        .iter()
        .all(|f| f["severity"] == "warn" && f["fix"].is_null()));
    assert!(
        missing[0]["message"].as_str().unwrap().contains(gone_s),
        "the path is in the message"
    );
    assert!(missing[2]["message"]
        .as_str()
        .unwrap()
        .contains("look.cube"));
    assert!(missing[3]["message"].as_str().unwrap().contains("empty"));
    assert_eq!(r["ok"], true, "a missing file is a warning");
    // The checker never created or changed anything.
    assert!(!gone.exists() && here.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- repairs ---------------------------------------------------------------------------------

#[test]
fn a_broken_collection_with_one_of_everything() {
    let c = broken();
    let r = check(&c);
    let mut seen = codes(&r);
    seen.sort();
    seen.dedup();
    for code in [
        "scene_name_duplicate",
        "source_id_duplicate",
        "item_name_duplicate",
        "scene_empty",
        "source_name_empty",
        "nested_scene_missing",
        "scene_cycle",
        "transform_non_finite",
        "transform_scale_zero",
        "crop_exceeds_source",
        "audio_tracks_out_of_range",
        "audio_monitor_out_of_range",
        "keep_running_hidden",
        "vertical_item_missing",
        "current_out_of_range",
    ] {
        assert!(
            seen.contains(&code.to_string()),
            "{code} missing from {seen:?}"
        );
    }
    // Severity by code.
    for f in findings(&r) {
        let want = match f["code"].as_str().unwrap() {
            "scene_name_duplicate"
            | "source_id_duplicate"
            | "nested_scene_missing"
            | "scene_cycle"
            | "transform_non_finite"
            | "transform_scale_zero" => "error",
            "scene_empty" | "keep_running_hidden" => "info",
            _ => "warn",
        };
        assert_eq!(f["severity"], want, "{}", f["code"]);
    }
    let n = |s: &str| r["counts"][s].as_u64().unwrap() as usize;
    assert_eq!(n("error") + n("warn") + n("info"), findings(&r).len());
    // Every id is unique and is code@path.
    let mut ids: Vec<_> = findings(&r).iter().map(|f| id_of(f).to_string()).collect();
    for f in findings(&r) {
        assert_eq!(
            id_of(f),
            format!(
                "{}@{}",
                f["code"].as_str().unwrap(),
                f["path"].as_str().unwrap()
            )
        );
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), findings(&r).len());
}

/// Scenes: 0 Main, 1 Main (duplicate name), 2 Loop, 3 Empty. Items cover every repair.
fn broken() -> Value {
    let mut nan = item(1, "", color());
    nan["transform"]["x"] = Value::Null;
    nan["transform"]["scale_x"] = json!(0.0);
    nan["audio_tracks"] = json!(64);
    nan["audio_monitor"] = json!(9);
    let mut hidden = item(2, "Hidden", color());
    hidden["visible"] = json!(false);
    hidden["keep_running"] = json!(true);
    hidden["transform"]["crop"] = json!([90, 0, 20, 0]);
    let dangling = item(3, "Dangling", nest("Nowhere"));
    let dangling2 = item(4, "Dangling2", nest("AlsoNowhere"));
    let mut main = scene(
        "Main",
        vec![
            nan,
            hidden,
            dangling,
            dangling2,
            item(5, "Twin", color()),
            item(6, "Twin", color()),
        ],
    );
    main["vertical"] = json!([{ "item_id": 77, "visible": true, "transform": transform() }]);
    let mut c = coll(vec![
        main,
        scene("Main", vec![item(2, "Same id", color())]),
        scene("Loop", vec![item(7, "Me", nest("Loop"))]),
        scene("Empty", vec![]),
    ]);
    c["current"] = json!(9);
    c
}

#[test]
fn a_repair_applies_only_the_named_finding() {
    let c = broken();
    let before = ids_of(&c);
    let out = fix(&c, &["source_name_empty@scenes[0].items[0].name"]);
    assert_eq!(out["applied"].as_array().unwrap().len(), 1);
    assert_eq!(out["applied"][0]["kind"], "fill_source_name");
    assert_eq!(out["skipped"], json!([]));
    let mut expect = c.clone();
    expect["scenes"][0]["items"][0]["name"] = json!("Color");
    assert_eq!(out["collection"], expect, "nothing else changed");
    assert_eq!(ids_of(&out["collection"]), before);
}

#[test]
fn each_repair_does_exactly_what_it_says() {
    let c = broken();
    let all = |ids: &[&str]| fix(&c, ids)["collection"].clone();

    let r = all(&["scene_name_duplicate@scenes[1].name"]);
    assert_eq!(r["scenes"][1]["name"], "Main (2)");
    assert_eq!(r["scenes"][0]["name"], "Main");

    let r = all(&["transform_non_finite@scenes[0].items[0].transform.x"]);
    assert_eq!(r["scenes"][0]["items"][0]["transform"]["x"], 0.0);
    assert_eq!(
        r["scenes"][0]["items"][0]["transform"]["scale_x"], 0.0,
        "only the named field"
    );

    let r = all(&["transform_scale_zero@scenes[0].items[0].transform.scale_x"]);
    assert_eq!(r["scenes"][0]["items"][0]["transform"]["scale_x"], 1.0);

    let r = all(&["audio_tracks_out_of_range@scenes[0].items[0].audio_tracks"]);
    assert_eq!(
        r["scenes"][0]["items"][0]["audio_tracks"], 1,
        "64 has no track 1 to 6 bit: falls to track 1"
    );

    let r = all(&["audio_monitor_out_of_range@scenes[0].items[0].audio_monitor"]);
    assert_eq!(r["scenes"][0]["items"][0]["audio_monitor"], 2);

    let r = all(&["current_out_of_range@current"]);
    assert_eq!(r["current"], 0);

    // Clamp keeps the valid bits of a mask: 0b1000001 -> 0b000001 | nothing else; 0b1000110 -> 0b000110.
    let mut m = valid();
    m["scenes"][0]["items"][0]["audio_tracks"] = json!(0b100_0110);
    let r = fix(
        &m,
        &["audio_tracks_out_of_range@scenes[0].items[0].audio_tracks"],
    );
    assert_eq!(
        r["collection"]["scenes"][0]["items"][0]["audio_tracks"],
        0b000_0110
    );
    m["scenes"][0]["items"][0]["audio_tracks"] = json!(0);
    let r = fix(
        &m,
        &["audio_tracks_out_of_range@scenes[0].items[0].audio_tracks"],
    );
    assert_eq!(r["collection"]["scenes"][0]["items"][0]["audio_tracks"], 1);
}

#[test]
fn removing_a_dangling_nested_scene_is_only_for_the_named_finding() {
    let c = broken();
    let n_before = c["scenes"][0]["items"].as_array().unwrap().len();
    // Naming only one removes only that one; the other dangling source stays.
    let out = fix(&c, &["nested_scene_missing@scenes[0].items[3]"]);
    let items = out["collection"]["scenes"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), n_before - 1);
    assert!(
        items.iter().any(|i| i["id"] == 3),
        "the other dangling source is untouched"
    );
    assert!(!items.iter().any(|i| i["id"] == 4));
    assert_eq!(out["applied"][0]["kind"], "remove_item");
    assert!(out["applied"][0]["detail"]
        .as_str()
        .unwrap()
        .contains("Dangling2"));
    // Naming nothing removes nothing, whatever is wrong.
    let none = fix(&c, &[]);
    assert_eq!(none["collection"], c);
    assert_eq!(none["applied"], json!([]));
    // Two removals in one scene, named in either order, take the right items.
    for order in [
        [
            "nested_scene_missing@scenes[0].items[2]",
            "nested_scene_missing@scenes[0].items[3]",
        ],
        [
            "nested_scene_missing@scenes[0].items[3]",
            "nested_scene_missing@scenes[0].items[2]",
        ],
    ] {
        let out = fix(&c, &order);
        let ids: Vec<_> = out["collection"]["scenes"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, [1, 2, 5, 6]);
        let applied: Vec<_> = out["applied"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(applied, order, "reported in the order asked");
    }
}

#[test]
fn skipped_findings_say_why() {
    let c = broken();
    let out = fix(
        &c,
        &[
            "source_id_duplicate@scenes[1].items[0]", // exists, no repair
            "no_such_code@scenes[9]",                 // not a finding
            "scene_name_duplicate@scenes[1].name",    // fine
            "scene_name_duplicate@scenes[1].name",    // twice
            "scene_cycle@scenes[2].items[0]",         // cycles are never auto-fixed
        ],
    );
    let skipped = out["skipped"].as_array().unwrap();
    let reason = |id: &str, nth: usize| {
        skipped
            .iter()
            .filter(|s| s["id"] == id)
            .nth(nth)
            .map(|s| s["reason"].as_str().unwrap().to_string())
    };
    assert_eq!(
        reason("source_id_duplicate@scenes[1].items[0]", 0).unwrap(),
        "this finding has no automatic repair"
    );
    assert!(reason("no_such_code@scenes[9]", 0)
        .unwrap()
        .contains("no finding with this id"));
    assert_eq!(
        reason("scene_name_duplicate@scenes[1].name", 0).unwrap(),
        "named more than once"
    );
    assert_eq!(
        reason("scene_cycle@scenes[2].items[0]", 0).unwrap(),
        "this finding has no automatic repair"
    );
    assert_eq!(out["applied"].as_array().unwrap().len(), 1);
    assert_eq!(out["collection"]["scenes"][1]["name"], "Main (2)");
}

#[test]
fn a_rename_takes_the_next_free_number() {
    let c = coll(vec![
        scene("A", vec![item(1, "x", color())]),
        scene("A", vec![item(2, "x", color())]),
        scene("A (2)", vec![item(3, "x", color())]),
        scene("A", vec![item(4, "x", color())]),
    ]);
    let r = check(&c);
    let ids: Vec<_> = find(&r, "scene_name_duplicate")
        .iter()
        .map(|f| id_of(f).to_string())
        .collect();
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let out = fix(&c, &refs);
    let names: Vec<_> = out["collection"]["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["A", "A (3)", "A (2)", "A (4)"]);
    assert_eq!(findings(&check(&out["collection"])).len(), 0);
}

#[test]
fn a_filled_name_comes_from_the_kind() {
    let kinds = [
        (color(), "Color"),
        (
            json!({ "kind": "display_capture", "monitor_index": 0, "capture_cursor": true }),
            "Display Capture",
        ),
        (json!({ "kind": "hologram", "depth": 3 }), "Hologram"),
        (json!({ "kind": "obs_plugin_thing" }), "Obs plugin thing"),
    ];
    for (i, (src, want)) in kinds.into_iter().enumerate() {
        let c = coll(vec![scene("A", vec![item(1, "", src)])]);
        let out = fix(&c, &["source_name_empty@scenes[0].items[0].name"]);
        assert_eq!(
            out["collection"]["scenes"][0]["items"][0]["name"], want,
            "case {i}"
        );
    }
}

#[test]
fn repairs_never_change_ids_or_touch_filters_and_vertical_placements() {
    let mut c = broken();
    // Give the first item filters and a placement that a repair must leave alone.
    c["scenes"][0]["items"][0]["video_filters"] = json!([{ "kind": "lut", "path": "x.cube", "amount": 0.5 }, { "kind": "mystery", "k": [1, 2] }]);
    c["scenes"][0]["items"][0]["audio_filters"] = json!([{ "kind": "gain", "db": 3.0 }]);
    c["scenes"][0]["vertical"] = json!([
        { "item_id": 1, "visible": true, "transform": { "x": 5.0, "y": 6.0, "scale_x": 0.0, "scale_y": 1.0 } },
        { "item_id": 77, "visible": false, "transform": transform() }
    ]);
    let r = check(&c);
    let every: Vec<String> = findings(&r)
        .iter()
        .filter(|f| !f["fix"].is_null())
        .map(|f| id_of(f).to_string())
        .collect();
    let refs: Vec<&str> = every.iter().map(String::as_str).collect();
    assert!(refs.len() >= 8);
    let out = fix(&c, &refs);
    let fixed = &out["collection"];

    // Ids: the kept items keep theirs, and the removed items are exactly the dangling nests.
    let kept: Vec<u64> = ids_of(fixed);
    let mut expect = ids_of(&c);
    expect.retain(|id| *id != 3 && *id != 4);
    assert_eq!(kept, expect);
    assert_eq!(fixed["next_id"], c["next_id"]);
    // Filters and vertical placements: identical, scene by scene.
    for (a, b) in c["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .zip(fixed["scenes"].as_array().unwrap())
    {
        assert_eq!(a["vertical"], b["vertical"]);
    }
    assert_eq!(
        fixed["scenes"][0]["items"][0]["video_filters"],
        c["scenes"][0]["items"][0]["video_filters"]
    );
    assert_eq!(
        fixed["scenes"][0]["items"][0]["audio_filters"],
        c["scenes"][0]["items"][0]["audio_filters"]
    );
    // A source kind this build does not know passes through.
    let mut u = valid();
    u["scenes"][0]["items"][0]["source"] =
        json!({ "kind": "hologram", "depth": [1, { "z": null }] });
    u["scenes"][0]["items"][0]["name"] = json!("");
    let out = fix(&u, &["source_name_empty@scenes[0].items[0].name"]);
    assert_eq!(
        out["collection"]["scenes"][0]["items"][0]["source"],
        u["scenes"][0]["items"][0]["source"]
    );
}

#[test]
fn after_repairing_every_fixable_finding_none_are_left() {
    let c = broken();
    for _ in 0..1 {
        let r = check(&c);
        let fixable: Vec<String> = findings(&r)
            .iter()
            .filter(|f| !f["fix"].is_null())
            .map(|f| id_of(f).to_string())
            .collect();
        let refs: Vec<&str> = fixable.iter().map(String::as_str).collect();
        let out = fix(&c, &refs);
        assert_eq!(out["skipped"], json!([]), "{}", out["skipped"]);
        assert_eq!(out["applied"].as_array().unwrap().len(), refs.len());
        let again = check(&out["collection"]);
        assert!(
            findings(&again).iter().all(|f| f["fix"].is_null()),
            "fixable findings left: {:#?}",
            findings(&again)
                .iter()
                .filter(|f| !f["fix"].is_null())
                .collect::<Vec<_>>()
        );
        // What is left is what no repair may touch: the duplicate id, the cycle, the item-name
        // duplicate, the vertical placement, the crop, the hidden keep_running, the empty scene.
        let mut left = codes(&again);
        left.sort();
        left.dedup();
        assert_eq!(
            left,
            [
                "crop_exceeds_source",
                "item_name_duplicate",
                "keep_running_hidden",
                "scene_cycle",
                "scene_empty",
                "source_id_duplicate",
                "vertical_item_missing"
            ]
        );
        // And a second run of the same repairs finds nothing to do.
        let second = fix(&out["collection"], &refs);
        assert_eq!(second["applied"], json!([]));
        assert_eq!(second["collection"], out["collection"]);
        assert_eq!(second["skipped"].as_array().unwrap().len(), refs.len());
    }
}

#[test]
fn a_repaired_collection_loads_as_a_real_scene_collection() {
    // Serialise a real collection with a NaN and a zero scale the way the app would write them.
    let mut c = SceneCollection::default();
    c.scenes[0].items[0].transform.scale_x = f32::NAN;
    c.scenes[0].items[0].transform.scale_y = 0.0;
    c.scenes[0].items[0].audio_tracks = 200;
    c.current = 4;
    let text = serde_json::to_string(&c).unwrap();
    assert!(text.contains("null"), "serde_json writes a NaN as null");
    assert!(
        serde_json::from_str::<SceneCollection>(&text).is_err(),
        "and the app cannot read it back"
    );

    let v: Value = serde_json::from_str(&text).unwrap();
    let r = check(&v);
    assert!(
        find(&r, "transform_non_finite").len() == 1 && find(&r, "transform_scale_zero").len() == 1
    );
    let every: Vec<String> = findings(&r)
        .iter()
        .filter(|f| !f["fix"].is_null())
        .map(|f| id_of(f).to_string())
        .collect();
    let refs: Vec<&str> = every.iter().map(String::as_str).collect();
    let out = fix(&v, &refs);
    let typed: SceneCollection =
        serde_json::from_value(out["collection"].clone()).expect("the repaired file loads");
    assert_eq!(typed.scenes[0].items[0].transform.scale_x, 1.0);
    assert_eq!(typed.scenes[0].items[0].transform.scale_y, 1.0);
    assert_eq!(typed.scenes[0].items[0].audio_tracks, 200 & 63);
    assert_eq!(typed.current, 0);
    assert_eq!(typed.scenes[0].items[0].id, c.scenes[0].items[0].id);
    assert_eq!(findings(&check(&out["collection"])).len(), 0);
}

// ---- determinism, limits, arguments ----------------------------------------------------------

#[test]
fn output_is_deterministic() {
    let c = broken();
    let (a, b) = (
        run_check_text(&c.to_string(), None).1.unwrap(),
        run_check_text(&c.to_string(), None).1.unwrap(),
    );
    assert_eq!(a, b);
    // Key order in the input does not matter, and neither does whitespace.
    let pretty = serde_json::to_string_pretty(&c).unwrap();
    assert_eq!(run_check_text(&pretty, None).1.unwrap(), a);
    let ids = [
        "source_name_empty@scenes[0].items[0].name",
        "scene_name_duplicate@scenes[1].name",
    ];
    let (x, y) = (fix(&c, &ids), fix(&c, &ids));
    assert_eq!(x.to_string(), y.to_string());
    // Findings come out in collection order, current first.
    let r = check(&c);
    assert_eq!(findings(&r)[0]["code"], "current_out_of_range");
}

#[test]
fn the_finding_list_is_capped_but_the_counts_are_exact() {
    let scenes: Vec<Value> = (0..10_050)
        .map(|i| scene("Same", vec![item(i as u64 + 1, "x", color())]))
        .collect();
    let r = check(&coll(scenes));
    assert_eq!(findings(&r).len(), 10_000);
    assert_eq!(r["truncated"], true);
    assert_eq!(r["counts"]["error"], 10_049);
    assert_eq!(r["ok"], false);
}

#[test]
fn oversized_and_null_arguments_are_rejected() {
    // Collection over 16 MiB.
    let big = format!(r#"{{"scenes":[],"pad":"{}"}}"#, "x".repeat(MAX_COLLECTION));
    let (code, out) = run_check_text(&big, None);
    assert_eq!(code, FERROUS_SCENECHECK_E_TOO_LARGE);
    assert!(out.is_none());
    assert!(last_error().contains("16777216"));
    // Exactly at the limit is accepted.
    let pad = MAX_COLLECTION - r#"{"scenes":[],"pad":""}"#.len();
    let edge = format!(r#"{{"scenes":[],"pad":"{}"}}"#, "x".repeat(pad));
    assert_eq!(edge.len(), MAX_COLLECTION);
    assert_eq!(run_check_text(&edge, None).0, 0);
    // Options over 64 KiB, ids over 1 MiB.
    let opts = format!(r#"{{"supported_kinds":["{}"]}}"#, "k".repeat(MAX_OPTIONS));
    assert_eq!(
        run_check_text(&valid().to_string(), Some(&opts)).0,
        FERROUS_SCENECHECK_E_TOO_LARGE
    );
    let (c, ids) = (
        cstr(&valid().to_string()),
        cstr(&format!(r#"["{}"]"#, "i".repeat(MAX_IDS))),
    );
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_scenecheck_fix_json(c.as_ptr(), ids.as_ptr(), std::ptr::null(), &mut out)
    };
    assert_eq!(code, FERROUS_SCENECHECK_E_TOO_LARGE);
    assert!(out.is_null());

    // Null arguments.
    let mut out: *mut c_char = std::ptr::dangling_mut(); // must be reset to null on failure
    let good = cstr(&valid().to_string());
    let ids = cstr("[]");
    unsafe {
        assert_eq!(
            ferrous_scenecheck_json(std::ptr::null(), std::ptr::null(), &mut out),
            FERROUS_SCENECHECK_E_INVALID
        );
        assert!(out.is_null());
        assert_eq!(
            ferrous_scenecheck_json(good.as_ptr(), std::ptr::null(), std::ptr::null_mut()),
            FERROUS_SCENECHECK_E_INVALID
        );
        assert_eq!(
            ferrous_scenecheck_fix_json(std::ptr::null(), ids.as_ptr(), std::ptr::null(), &mut out),
            FERROUS_SCENECHECK_E_INVALID
        );
        assert_eq!(
            ferrous_scenecheck_fix_json(
                good.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                &mut out
            ),
            FERROUS_SCENECHECK_E_INVALID
        );
        assert_eq!(
            ferrous_scenecheck_fix_json(
                good.as_ptr(),
                ids.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut()
            ),
            FERROUS_SCENECHECK_E_INVALID
        );
        // Null options are the defaults.
        assert_eq!(
            ferrous_scenecheck_json(good.as_ptr(), std::ptr::null(), &mut out),
            0
        );
        ferrous_scenecheck_string_free(out);
        ferrous_scenecheck_string_free(std::ptr::null_mut());
    }
    // Blank collection, non-UTF-8.
    assert_eq!(run_check_text("", None).0, FERROUS_SCENECHECK_E_INVALID);
    assert_eq!(run_check_text("   ", None).0, FERROUS_SCENECHECK_E_INVALID);
    let bad = [0x7b_u8, 0xff, 0xfe, 0];
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_scenecheck_json(bad.as_ptr().cast(), std::ptr::null(), &mut out) };
    assert_eq!(code, FERROUS_SCENECHECK_E_INVALID);
    assert!(last_error().contains("UTF-8"));
}

#[test]
fn malformed_documents_and_options_are_errors() {
    for text in [
        "not json",
        "[]",
        "{}",
        r#"{"scenes":{}}"#,
        r#"{"scenes":null}"#,
        "7",
    ] {
        let (code, out) = run_check_text(text, None);
        assert_eq!(code, FERROUS_SCENECHECK_E_MALFORMED, "{text}");
        assert!(out.is_none());
    }
    for opts in [
        r#"{"check_path":true}"#, // a misspelt name is not silently ignored
        r#"{"check_paths":"yes"}"#,
        r#"{"supported_kinds":"color"}"#,
        r#"{"supported_kinds":[1]}"#,
        "[]",
        "garbage",
    ] {
        let (code, _) = run_check_text(&valid().to_string(), Some(opts));
        assert_eq!(code, FERROUS_SCENECHECK_E_INVALID, "{opts}");
    }
    assert!(last_error().len() > 3);
    // Blank and null options are the defaults.
    for opts in ["", "  ", "null", "{}"] {
        assert_eq!(
            run_check_text(&valid().to_string(), Some(opts)).0,
            0,
            "{opts:?}"
        );
    }
    // Finding ids must be an array of strings.
    let (c, mut out) = (cstr(&valid().to_string()), std::ptr::null_mut());
    for ids in ["{}", "[1]", "\"x\"", "null", "garbage"] {
        let i = cstr(ids);
        let code = unsafe {
            ferrous_scenecheck_fix_json(c.as_ptr(), i.as_ptr(), std::ptr::null(), &mut out)
        };
        assert_eq!(code, FERROUS_SCENECHECK_E_INVALID, "{ids}");
    }
    assert_eq!(
        ferrous_scenecheck_abi_version(),
        FERROUS_SCENECHECK_ABI_VERSION
    );
    let v = unsafe { CStr::from_ptr(ferrous_scenecheck_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-scenecheck-ffi "));
}

#[test]
fn check_options_must_match_between_check_and_fix() {
    // supported_kinds findings exist only with the option; fixing with it off cannot find them.
    let c = coll(vec![scene(
        "A",
        vec![item(1, "n", json!({ "kind": "hologram" }))],
    )]);
    let id = "source_kind_unsupported@scenes[0].items[0]";
    let out = fix(&c, &[id]);
    assert!(out["skipped"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("no finding"));
    let out = fix_with(&c, &[id], Some(r#"{"supported_kinds":["color"]}"#));
    assert_eq!(
        out["skipped"][0]["reason"],
        "this finding has no automatic repair"
    );
}

#[test]
fn a_group_tree_is_valid_and_a_broken_one_is_a_single_error() {
    // A group with two members (one of them a nested scene) is a legal collection.
    let mut c = valid();
    let group = item(10, "Grp", json!({ "kind": "group" }));
    c["scenes"][0]["items"].as_array_mut().unwrap().push(group);
    for id in [1, 2] {
        let items = c["scenes"][0]["items"].as_array_mut().unwrap();
        let it = items
            .iter_mut()
            .find(|i| i["id"] == json!(id))
            .expect("fixture item");
        it["parent"] = json!(10);
    }
    // The real model agrees the fixture is a group collection.
    let typed: SceneCollection = serde_json::from_value(c.clone()).expect("a real collection");
    assert!(typed.scenes[0].has_groups());
    assert!(
        typed.validate_groups().is_ok(),
        "{:?}",
        typed.validate_groups()
    );

    let r = check(&c);
    assert_eq!(r["ok"], true);
    assert_eq!(findings(&r).len(), 0, "{r}");

    // A group may only scale uniformly: one error, path `scenes`, field named in the message.
    c["scenes"][0]["items"][2]["transform"]["scale_x"] = json!(3.0);
    c["scenes"][0]["items"][2]["transform"]["scale_y"] = json!(2.0);
    let r = check(&c);
    assert_eq!(r["ok"], false);
    let f = one(&r, "group_invalid");
    assert_eq!(f["severity"], "error");
    assert_eq!(f["path"], "scenes");
    let message = f["message"].as_str().unwrap();
    assert!(message.contains("scale_x/scale_y"), "{message}");
    assert!(message.contains("Grp"), "the item is named: {message}");
    assert!(
        f["fix"].is_null(),
        "there is no automatic repair: the model refuses the edit instead"
    );

    // One finding per collection, not per item: a second violation does not add a second error.
    // The Box item lives in the other scene, so its parent names an item that is not in its scene.
    c["scenes"][1]["items"][0]["parent"] = json!(10);
    let r = check(&c);
    assert_eq!(find(&r, "group_invalid").len(), 1, "{r}");
}
