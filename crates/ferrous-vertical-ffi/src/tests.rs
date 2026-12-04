use std::ffi::{c_char, CStr, CString};

use ferrous_core::scene::{Scene, Transform, VerticalPlacement};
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
    unsafe { ferrous_vertical_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_vertical_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn defaults_raw(scene: &str, w: u32, h: u32, mode: &str) -> (i32, Option<String>) {
    let (s, m) = (c(scene), c(mode));
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_vertical_defaults_json(s.as_ptr(), w, h, m.as_ptr(), &mut out) };
    (code, (!out.is_null()).then(|| take(out)))
}

fn defaults(scene: &Value, mode: &str) -> Value {
    let (code, out) = defaults_raw(&scene.to_string(), 1080, 1920, mode);
    assert_eq!(code, 0, "defaults failed: {}", last_error());
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn plan_raw(scene: &str, w: u32, h: u32) -> (i32, Option<String>) {
    let s = c(scene);
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_vertical_plan_json(s.as_ptr(), w, h, &mut out) };
    (code, (!out.is_null()).then(|| take(out)))
}

fn plan(scene: &Value) -> Value {
    let (code, out) = plan_raw(&scene.to_string(), 1080, 1920);
    assert_eq!(code, 0, "plan failed: {}", last_error());
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn validate_at(scene: &Value, w: u32, h: u32) -> Value {
    validate_text(&scene.to_string(), w, h)
}

fn validate_text(scene: &str, w: u32, h: u32) -> Value {
    let s = c(scene);
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vertical_validate_json(s.as_ptr(), w, h, &mut out) },
        0
    );
    serde_json::from_str(&take(out)).unwrap()
}

fn validate(scene: &Value) -> Value {
    validate_at(scene, 1080, 1920)
}

fn codes(v: &Value, list: &str) -> Vec<String> {
    v[list]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

fn xf(x: f64, y: f64, s: f64) -> Value {
    json!({ "x": x, "y": y, "scale_x": s, "scale_y": s })
}

fn item(id: u64, name: &str, source: Value, t: Value) -> Value {
    json!({ "id": id, "name": name, "source": source, "visible": true, "transform": t })
}

fn color(w: u32, h: u32) -> Value {
    json!({ "kind": "color", "bgra": [10, 20, 30, 255], "width": w, "height": h })
}

fn game() -> Value {
    json!({ "kind": "game_capture", "program": "game.exe", "capture_cursor": true })
}

fn cam(res: [u32; 2]) -> Value {
    json!({ "kind": "video_device", "device": "Cam", "resolution": res })
}

/// A main 1920x1080 layout: background colour, the game, a corner webcam, a logo of unknown size,
/// a rotated and cropped banner, a frame overlay on top and an audio-only source.
fn scene() -> Value {
    let mut banner_t = xf(300.0, 100.0, 2.0);
    banner_t["crop"] = json!([10, 0, 10, 0]);
    banner_t["rotation"] = json!(15.0);
    banner_t["opacity"] = json!(0.5);
    banner_t["blend"] = json!("screen");
    json!({
        "name": "Main",
        "items": [
            item(1, "Background", color(1920, 1080), xf(0.0, 0.0, 1.0)),
            item(2, "Game", game(), xf(0.0, 0.0, 1.0)),
            item(3, "Webcam", cam([1920, 1080]), xf(1400.0, 700.0, 0.25)),
            item(4, "Logo", json!({ "kind": "image", "path": "C:\\logo.png" }), xf(50.0, 50.0, 0.5)),
            item(5, "Banner", color(400, 100), banner_t),
            item(6, "Frame", json!({ "kind": "browser", "url": "https://e.com", "width": 1920, "height": 1080 }), xf(0.0, 0.0, 1.0)),
            item(7, "Mic", json!({ "kind": "application_audio", "process": "chrome.exe" }), xf(0.0, 0.0, 1.0)),
        ],
    })
}

fn placement(d: &Value, id: u64) -> VerticalPlacement {
    let p = d["placements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["item_id"] == id)
        .unwrap_or_else(|| panic!("no placement {id}"));
    serde_json::from_value(p.clone()).unwrap()
}

fn meta(d: &Value, id: u64) -> &Value {
    d["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["item_id"] == id)
        .unwrap()
}

/// (left, top, width, height) of the unrotated box, from the transform and the source size.
fn rect(t: &Transform, src: (u32, u32)) -> (f64, f64, f64, f64) {
    let (w, h) = t.output_size(src.0, src.1);
    (t.x as f64, t.y as f64, w as f64, h as f64)
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})");
}

// ---- presets ---------------------------------------------------------------------------------

#[test]
fn presets_are_documented_with_advisory_safe_areas() {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_vertical_presets_json(&mut out) }, 0);
    let text = take(out);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["schema"], "ferrous.vertical.presets/1");
    assert_eq!(v["advisory"], true);
    assert!(v["safe_area_source"].as_str().unwrap().contains("ADVISORY"));
    let by = |id: &str| {
        v["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };
    let dims = |p: &Value| (p["width"].as_u64().unwrap(), p["height"].as_u64().unwrap());
    assert_eq!(dims(&by("9x16-1080")), (1080, 1920));
    assert_eq!(dims(&by("9x16-720")), (720, 1280));
    assert_eq!(dims(&by("1x1-1080")), (1080, 1080));
    assert_eq!(dims(&by("4x5-1080")), (1080, 1350));
    assert_eq!(
        by("9x16-1080")["safe_area"],
        json!({ "top": 220, "bottom": 420 })
    );
    assert_eq!(
        by("9x16-720")["safe_area"],
        json!({ "top": 147, "bottom": 280 })
    );
    assert_eq!(
        by("1x1-1080")["safe_area"],
        json!({ "top": 0, "bottom": 0 })
    );
    assert_eq!(
        by("4x5-1080")["safe_area"],
        json!({ "top": 0, "bottom": 0 })
    );
    assert_eq!(by("portrait-custom")["custom"], true);
    assert_eq!(by("9x16-1080")["aspect"], "9:16");
    for p in v["presets"].as_array().unwrap() {
        assert!(!p["label"].as_str().unwrap().is_empty());
    }
    let mut out2 = std::ptr::null_mut();
    unsafe { ferrous_vertical_presets_json(&mut out2) };
    assert_eq!(text, take(out2), "deterministic");
}

// ---- round trip into the real types ----------------------------------------------------------

#[test]
fn defaults_load_into_the_real_vertical_placement_type_for_every_mode() {
    for mode in ["fit", "fill", "stretch", "centre"] {
        let d = defaults(&scene(), mode);
        assert_eq!(d["schema"], "ferrous.vertical.defaults/1");
        assert_eq!(d["mode"], mode);
        let typed: Vec<VerticalPlacement> =
            serde_json::from_value(d["placements"].clone()).unwrap();
        assert_eq!(
            typed.len(),
            6,
            "{mode}: the audio-only source has no placement"
        );
        // Put them in the real scene and ask the engine's own lookup what it would draw.
        let mut real: Scene = serde_json::from_value(scene()).unwrap();
        real.vertical = typed.clone();
        for it in &real.items {
            if let Some(p) = typed.iter().find(|p| p.item_id == it.id) {
                let (t, visible) = real.vertical_layout(it, (1080, 1920), (1920, 1080));
                assert_eq!(t, p.transform, "{mode} {}", it.name);
                assert_eq!(visible, p.visible);
            }
        }
        // Serialising the typed scene back gives the same placements (the same f32 values).
        let again = serde_json::to_value(&real).unwrap();
        let reread: Vec<VerticalPlacement> =
            serde_json::from_value(again["vertical"].clone()).unwrap();
        assert_eq!(reread, typed, "{mode}: the same fields");
        // The whole scene, placements in, is accepted by validation.
        let mut doc = scene();
        doc["vertical"] = d["placements"].clone();
        let v = validate(&doc);
        assert_eq!(v["ok"], true, "{mode}: {v}");
    }
}

#[test]
fn the_envelope_and_the_bare_scene_are_the_same_scene() {
    let bare = defaults(&scene(), "fit");
    let env = defaults(&json!({ "scene": scene() }), "fit");
    assert_eq!(bare, env);
}

// ---- geometry --------------------------------------------------------------------------------

const MAIN: (u32, u32) = (1920, 1080);

#[test]
fn fit_letterboxes_a_capture_centred() {
    let d = defaults(&scene(), "fit");
    let p = placement(&d, 2);
    let (x, y, w, h) = rect(&p.transform, MAIN);
    near(w / h, 1920.0 / 1080.0, 0.01);
    near(w, 1080.0, 1.0);
    near(h, 607.5, 1.0);
    near(x + w / 2.0, 540.0, 1.0);
    near(y + h / 2.0, 960.0, 1.0);
    assert_eq!(meta(&d, 2)["behaviour"], "contained");
    assert_eq!(meta(&d, 2)["role"], "capture");
    assert!(d["cropped"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["item_id"] != 2));
}

#[test]
fn fill_covers_the_canvas_and_reports_what_it_cut() {
    let d = defaults(&scene(), "fill");
    let p = placement(&d, 2);
    let (x, y, w, h) = rect(&p.transform, MAIN);
    near(h, 1920.0, 1.0);
    near(w / h, 1920.0 / 1080.0, 0.01);
    near(x + w / 2.0, 540.0, 1.0);
    near(y + h / 2.0, 960.0, 1.0);
    assert_eq!(meta(&d, 2)["behaviour"], "covered");
    let cut = d["cropped"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["item_id"] == 2)
        .unwrap();
    assert_eq!(cut["edges"], json!(["left", "right"]));
    near(
        cut["visible_fraction"].as_f64().unwrap(),
        1080.0 / 3413.333,
        0.002,
    );
}

#[test]
fn stretch_fills_the_canvas_without_keeping_the_aspect() {
    let d = defaults(&scene(), "stretch");
    let (x, y, w, h) = rect(&placement(&d, 2).transform, MAIN);
    near(x, 0.0, 1.0);
    near(y, 0.0, 1.0);
    near(w, 1080.0, 1.0);
    near(h, 1920.0, 1.0);
    assert_eq!(meta(&d, 2)["behaviour"], "stretched");
}

#[test]
fn centre_keeps_native_size_and_centres() {
    let d = defaults(&scene(), "centre");
    let t = placement(&d, 2).transform;
    assert_eq!((t.scale_x, t.scale_y), (1.0, 1.0));
    near(t.x as f64, (1080.0 - 1920.0) / 2.0, 0.01);
    near(t.y as f64, (1920.0 - 1080.0) / 2.0, 0.01);
    assert_eq!(meta(&d, 2)["behaviour"], "mapped");
}

#[test]
fn a_widget_keeps_its_place_in_the_main_layout() {
    // Logo of unknown size: the plain mapping (k = 0.5625, centred vertically).
    let d = defaults(&scene(), "fit");
    let t = placement(&d, 4).transform;
    near(t.x as f64, 50.0 * 0.5625, 0.01);
    near(t.y as f64, 50.0 * 0.5625 + 656.25, 0.01);
    near(t.scale_x as f64, 0.5 * 0.5625, 1e-5);
    assert_eq!(meta(&d, 4)["size"], Value::Null);
}

#[test]
fn a_frame_filling_camera_fills_the_safe_area_not_the_chrome() {
    let mut s = scene();
    s["items"] = json!([item(1, "Face", cam([1920, 1080]), xf(0.0, 0.0, 1.0))]);
    for mode in ["fit", "fill"] {
        let d = defaults(&s, mode);
        let (x, y, w, h) = rect(&placement(&d, 1).transform, MAIN);
        // The safe rows at 1080x1920 are 220..1500.
        near(y, 220.0, 1.0);
        near(y + h, 1500.0, 1.0);
        near(w / h, 1920.0 / 1080.0, 0.01);
        near(x + w / 2.0, 540.0, 1.0);
        assert_eq!(meta(&d, 1)["behaviour"], "camera_safe");
    }
    // Stretch is the user's explicit choice: the camera covers everything.
    let d = defaults(&s, "stretch");
    let (_, y, _, h) = rect(&placement(&d, 1).transform, MAIN);
    near(y, 0.0, 1.0);
    near(h, 1920.0, 1.0);
}

#[test]
fn a_camera_is_never_left_under_the_chrome() {
    // Centre mode puts a corner webcam at y = 900 + 420 = 1320, 270 tall: bottom 1590, under 1500.
    let mut s = scene();
    s["items"] = json!([item(1, "Cam", cam([1920, 1080]), xf(1400.0, 900.0, 0.25))]);
    let d = defaults(&s, "centre");
    let (_, y, _, h) = rect(&placement(&d, 1).transform, MAIN);
    near(y + h, 1500.0, 1.0);
    near(h, 270.0, 1.0);
    assert_eq!(meta(&d, 1)["behaviour"], "camera_clamped");
    // One that is taller than the safe rows is scaled down to fit them, keeping its aspect.
    s["items"] = json!([item(1, "Big", cam([1920, 1080]), xf(0.0, 0.0, 1.5))]);
    let d = defaults(&s, "centre");
    let (_, y, w, h) = rect(&placement(&d, 1).transform, MAIN);
    near(h, 1280.0, 1.0);
    near(w / h, 16.0 / 9.0, 0.01);
    assert!(y >= 219.0 && y + h <= 1501.0);
    // Under the top chrome: moved down.
    s["items"] = json!([item(1, "High", cam([1920, 1080]), xf(1400.0, -420.0, 0.25))]);
    let d = defaults(&s, "centre");
    near(rect(&placement(&d, 1).transform, MAIN).1, 220.0, 1.0);
}

#[test]
fn safe_area_holds_for_every_mode_and_a_rotated_camera() {
    for mode in ["fit", "fill", "centre"] {
        for (x, y, s, rot) in [
            (0.0, 0.0, 1.0, 0.0),
            (1400.0, 900.0, 0.25, 0.0),
            (700.0, 800.0, 0.5, 30.0),
            (0.0, 0.0, 1.0, 90.0),
        ] {
            let mut t = xf(x, y, s);
            t["rotation"] = json!(rot);
            let sc = json!({ "name": "S", "items": [item(1, "Cam", cam([1920, 1080]), t)] });
            let d = defaults(&sc, mode);
            let tr = placement(&d, 1).transform;
            let a = crate::plan::aabb(&tr, MAIN);
            assert!(
                a.top() >= 219.0 && a.bottom() <= 1501.0,
                "{mode} {x} {y} {s} {rot}: {} .. {}",
                a.top(),
                a.bottom()
            );
            assert_eq!(tr.rotation, rot as f32, "rotation preserved");
        }
    }
}

#[test]
fn full_frame_graphics_are_backgrounds_overlays_or_hidden() {
    let d = defaults(&scene(), "fit");
    // Under the game: a background, covering the whole canvas so the bars are not empty.
    let (x, y, w, h) = rect(&placement(&d, 1).transform, MAIN);
    near(x + w / 2.0, 540.0, 1.0);
    near(y + h / 2.0, 960.0, 1.0);
    assert!(h >= 1919.0);
    assert_eq!(meta(&d, 1)["behaviour"], "covered");
    // On top of everything: a 16:9 overlay that cannot sit right on a 9:16 canvas is hidden.
    assert!(!placement(&d, 6).visible);
    let hidden = d["hidden"].as_array().unwrap();
    assert!(
        hidden
            .iter()
            .any(|x| x["item_id"] == 6 && x["reason"] == "full_frame_overlay"),
        "{hidden:?}"
    );
    // Stretch stretches it; fill covers it.
    let s = defaults(&scene(), "stretch");
    assert!(placement(&s, 6).visible);
    let (_, _, w, h) = rect(&placement(&s, 6).transform, MAIN);
    assert_eq!((w.round(), h.round()), (1080.0, 1920.0));
    let f = defaults(&scene(), "fill");
    assert_eq!(meta(&f, 6)["behaviour"], "covered");
}

#[test]
fn rotation_crop_opacity_and_blend_survive_untouched() {
    let d = defaults(&scene(), "fit");
    let t = placement(&d, 5).transform;
    let orig: Transform = serde_json::from_value::<Scene>(scene()).unwrap().items[4].transform;
    assert_eq!(t.crop, [10, 0, 10, 0]);
    assert_eq!(t.rotation, 15.0);
    assert_eq!(t.opacity, 0.5);
    assert_eq!(t.blend, orig.blend);
    assert_eq!(t.scale_filter, orig.scale_filter);
    // Uniform scale: the ratio of the scales is exactly the mapping factor.
    near(t.scale_x as f64 / orig.scale_x as f64, 0.5625, 1e-5);
    near(t.scale_x as f64, t.scale_y as f64, 1e-6);
    // The box centre maps like a point, so rotating about it lands where the main layout put it.
    let (a, b) = (
        crate::plan::aabb(&orig, (400, 100)),
        crate::plan::aabb(&t, (400, 100)),
    );
    near(b.cx, a.cx * 0.5625, 0.01);
    near(b.cy, a.cy * 0.5625 + 656.25, 0.01);
    // Stretch with a rotation is an approximation, and says so.
    let s = defaults(&scene(), "stretch");
    assert_eq!(
        meta(&s, 5)["approximations"],
        json!(["rotation_with_stretch"])
    );
}

#[test]
fn hidden_items_stay_hidden_and_off_canvas_ones_are_hidden_with_a_reason() {
    let mut s = scene();
    s["items"][3]["visible"] = json!(false);
    let d = defaults(&s, "fit");
    assert!(!placement(&d, 4).visible);
    assert!(d["hidden"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["item_id"] == 4 && x["reason"] == "hidden_in_main"));
    // Fill pushes a widget at the far left of the main layout off the narrow window of the canvas.
    let s2 = json!({ "name": "S", "items": [
        item(1, "Left", color(100, 100), xf(0.0, 500.0, 1.0)),
        item(2, "Mid", color(100, 100), xf(900.0, 500.0, 1.0)),
    ]});
    let d = defaults(&s2, "fill");
    assert!(d["hidden"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["item_id"] == 1 && x["reason"] == "outside_canvas"));
    assert!(placement(&d, 2).visible);
}

#[test]
fn sizes_in_the_envelope_make_unknown_sources_frame_filling() {
    let s = json!({ "name": "S", "items": [
        item(1, "Photo", json!({ "kind": "image", "path": "C:\\p.png" }), xf(0.0, 0.0, 1.0)),
        item(2, "Game", game(), xf(0.0, 0.0, 1.0)),
    ]});
    let without = defaults(&s, "fit");
    assert_eq!(
        meta(&without, 1)["behaviour"],
        "mapped",
        "size unknown: the plain mapping"
    );
    let with = defaults(
        &json!({ "scene": s, "sizes": { "1": [1920, 1080] } }),
        "fit",
    );
    assert_eq!(meta(&with, 1)["behaviour"], "covered");
    assert_eq!(meta(&with, 1)["size_basis"], "given");
    // A capture of unknown size is assumed to be the main canvas, and the plan says so.
    assert_eq!(meta(&with, 2)["size_basis"], "assumed");
    assert!(with["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "assumed_size" && n["item_id"] == 2));
    // Another main canvas changes the mapping.
    let d = defaults(&json!({ "scene": s, "main_canvas": [1280, 720] }), "fit");
    let t = placement(&d, 1).transform;
    near(t.scale_x as f64, 1080.0 / 1280.0, 1e-5);
}

// ---- plan ------------------------------------------------------------------------------------

#[test]
fn plan_keeps_what_the_user_placed_and_defaults_the_rest() {
    let mut s = scene();
    s["vertical"] = json!([
        { "item_id": 4, "visible": true, "transform": xf(10.0, 20.0, 0.3) },
        { "item_id": 3, "visible": false, "transform": xf(0.0, 0.0, 1.0) },
        { "item_id": 99, "visible": true, "transform": xf(0.0, 0.0, 1.0) },
    ]);
    let p = plan(&s);
    assert_eq!(p["schema"], "ferrous.vertical.plan/1");
    assert_eq!(p["mode"], "fit");
    let logo = placement(&p, 4);
    assert_eq!(
        (logo.transform.x, logo.transform.y, logo.transform.scale_x),
        (10.0, 20.0, 0.3)
    );
    assert_eq!(meta(&p, 4)["origin"], "existing");
    assert_eq!(meta(&p, 2)["origin"], "default");
    assert!(p["hidden"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["item_id"] == 3 && x["reason"] == "hidden_by_placement"));
    assert!(p["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "orphan_placement" && n["item_id"] == 99));
    assert!(p["placements"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| x["item_id"] != 99));
    assert_eq!(
        p["skipped"],
        json!([{ "item_id": 7, "name": "Mic", "reason": "no_video" }])
    );
    // The envelope's mode drives the defaults.
    let p = plan(&json!({ "scene": s, "mode": "stretch" }));
    assert_eq!(p["mode"], "stretch");
    assert_eq!(meta(&p, 2)["behaviour"], "stretched");
    let (code, _) = plan_raw(
        &json!({ "scene": s, "mode": "zoom" }).to_string(),
        1080,
        1920,
    );
    assert_eq!(code, FERROUS_VERTICAL_E_MODE);
}

#[test]
fn plan_explains_a_pending_layout() {
    let mut s = scene();
    s["items"][1]["pending_layout"] = json!({ "align": 5, "bounds": null });
    let p = plan(&s);
    assert!(p["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "pending_layout" && n["item_id"] == 2));
    assert_eq!(meta(&p, 2)["behaviour"], "mapped");
}

#[test]
fn output_is_deterministic() {
    for mode in ["fit", "fill", "stretch", "centre"] {
        let a = defaults_raw(&scene().to_string(), 1080, 1920, mode)
            .1
            .unwrap();
        let b = defaults_raw(&scene().to_string(), 1080, 1920, mode)
            .1
            .unwrap();
        assert_eq!(a, b);
    }
    assert_eq!(
        plan_raw(&scene().to_string(), 720, 1280).1,
        plan_raw(&scene().to_string(), 720, 1280).1
    );
    // Numbers read like numbers, not like f32 noise.
    let text = defaults_raw(&scene().to_string(), 1080, 1920, "fit")
        .1
        .unwrap();
    assert!(!text.contains("00000"), "{text}");
}

#[test]
fn other_canvases_scale_the_safe_area_and_the_geometry() {
    let mut s = scene();
    s["items"] = json!([item(1, "Face", cam([1920, 1080]), xf(0.0, 0.0, 1.0))]);
    let (code, out) = defaults_raw(&s.to_string(), 720, 1280, "fit");
    assert_eq!(code, 0);
    let d: Value = serde_json::from_str(&out.unwrap()).unwrap();
    assert_eq!(
        d["safe_area"],
        json!({ "top": 147, "bottom": 280, "advisory": true })
    );
    let (_, y, _, h) = rect(&placement(&d, 1).transform, MAIN);
    near(y, 147.0, 1.0);
    near(y + h, 1000.0, 1.0);
    // A square canvas has no chrome: the camera covers it (contain on height).
    let (_, out) = defaults_raw(&s.to_string(), 1080, 1080, "fit");
    let d: Value = serde_json::from_str(&out.unwrap()).unwrap();
    assert_eq!(d["safe_area"]["top"], 0);
}

// ---- validation ------------------------------------------------------------------------------

#[test]
fn a_clean_scene_validates() {
    let v = validate(&scene());
    assert_eq!(v["ok"], true, "{v}");
}

#[test]
fn validation_reports_errors_with_paths() {
    let mut s = scene();
    s["items"][2]["id"] = json!(1);
    s["vertical"] = json!([
        { "item_id": 4, "visible": true, "transform": xf(0.0, 0.0, 1.0) },
        { "item_id": 4, "visible": true, "transform": xf(0.0, 0.0, 1.0) },
        { "item_id": 77, "visible": true, "transform": xf(0.0, 0.0, 1.0) },
        { "item_id": 2, "visible": true, "transform": { "x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "scale_filter": "sparkle" } },
        { "item_id": 5, "visible": true, "transform": { "x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "blend": "melt" } },
        { "item_id": 6 },
        { "item_id": 7, "visible": true, "transform": xf(0.0, 0.0, 0.0) },
    ]);
    let v = validate(&s);
    assert_eq!(v["ok"], false);
    let e = v["errors"].as_array().unwrap();
    let has = |path: &str, code: &str| e.iter().any(|x| x["path"] == path && x["code"] == code);
    assert!(has("scene.items[2].id", "duplicate_item_id"), "{v}");
    assert!(
        has("scene.vertical[1].item_id", "duplicate_placement"),
        "{v}"
    );
    assert!(has("scene.vertical[2].item_id", "unknown_item"), "{v}");
    assert!(
        has(
            "scene.vertical[3].transform.scale_filter",
            "unsupported_value"
        ),
        "{v}"
    );
    assert!(
        has("scene.vertical[4].transform.blend", "unsupported_value"),
        "{v}"
    );
    assert!(has("scene.vertical[5]", "placement_type"), "{v}");
    assert!(has("scene.vertical[6].transform.scale_x", "scale"), "{v}");
}

#[test]
fn validation_covers_the_canvas_and_the_document() {
    assert!(codes(&validate_at(&scene(), 0, 1920), "errors").contains(&"canvas_zero".to_string()));
    assert!(codes(&validate_at(&scene(), 1080, 0), "errors").contains(&"canvas_zero".to_string()));
    assert!(codes(&validate_at(&scene(), 20, 20), "errors").contains(&"canvas_range".to_string()));
    assert!(
        codes(&validate_at(&scene(), 99999, 1920), "errors").contains(&"canvas_range".to_string())
    );
    assert_eq!(
        validate_text("{nope", 1080, 1920)["errors"][0]["code"],
        "malformed_json"
    );
    assert_eq!(
        validate_text("[1,2]", 1080, 1920)["errors"][0]["code"],
        "scene_type"
    );
    assert_eq!(
        validate_text(r#"{"name":"x"}"#, 1080, 1920)["errors"][0]["code"],
        "scene_type"
    );
    let v = validate(&json!({ "scene": scene(), "mode": "zoom" }));
    assert!(v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["path"] == "mode" && e["code"] == "unsupported_mode"));
    assert_eq!(
        validate(&json!({ "scene": scene(), "mode": "fill" }))["ok"],
        true
    );
}

#[test]
fn validation_warns_about_sources_off_canvas_or_under_the_chrome_by_name() {
    let mut s = scene();
    s["items"] = json!([
        item(1, "Off to the side", color(100, 100), xf(0.0, 0.0, 1.0)),
        item(2, "Under the top", color(200, 100), xf(0.0, 0.0, 1.0)),
        item(3, "Under the bottom", color(200, 100), xf(0.0, 0.0, 1.0)),
        item(4, "Fine", color(200, 100), xf(0.0, 0.0, 1.0)),
        item(5, "Кам 🎥 摄像头", color(100, 100), xf(0.0, 0.0, 1.0)),
    ]);
    s["vertical"] = json!([
        { "item_id": 1, "visible": true, "transform": xf(2000.0, 100.0, 1.0) },
        { "item_id": 2, "visible": true, "transform": xf(100.0, 10.0, 1.0) },
        { "item_id": 3, "visible": true, "transform": xf(100.0, 1600.0, 1.0) },
        { "item_id": 4, "visible": true, "transform": xf(100.0, 800.0, 1.0) },
        { "item_id": 5, "visible": true, "transform": xf(-500.0, 0.0, 1.0) },
    ]);
    let v = validate(&s);
    assert_eq!(v["ok"], true, "warnings do not fail validation: {v}");
    let w = v["warnings"].as_array().unwrap();
    let find = |code: &str, name: &str| w.iter().any(|x| x["code"] == code && x["source"] == name);
    assert!(find("outside_canvas", "Off to the side"), "{v}");
    assert!(find("under_chrome", "Under the top"), "{v}");
    assert!(find("under_chrome", "Under the bottom"), "{v}");
    assert!(
        find("outside_canvas", "Кам 🎥 摄像头"),
        "unicode names survive: {v}"
    );
    assert!(!w.iter().any(|x| x["source"] == "Fine"));
    let msg = w.iter().find(|x| x["source"] == "Under the top").unwrap()["message"]
        .as_str()
        .unwrap();
    assert!(msg.contains("Under the top") && msg.contains("top"));
    // A hidden placement is not warned about; a square canvas has no chrome.
    s["vertical"][1]["visible"] = json!(false);
    assert!(!validate(&s)["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["source"] == "Under the top"));
    let sq = validate_at(&s, 1080, 1080);
    assert!(!sq["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["code"] == "under_chrome"));
}

#[test]
fn automatic_layout_is_checked_too() {
    // No placements at all: the engine's own fallback layout is what gets checked.
    let s =
        json!({ "name": "S", "items": [item(1, "Wide", color(100, 100), xf(1800.0, 500.0, 1.0))] });
    let v = validate_at(&s, 144, 256);
    assert_eq!(v["ok"], true);
}

// ---- unicode, hostile input, bounds ------------------------------------------------------------

#[test]
fn unicode_names_are_reported_intact() {
    let mut s = scene();
    s["items"][2]["name"] = json!("Webcam — 摄像头 \u{1F3A5} \"quoted\"");
    s["items"][2]["transform"] = xf(0.0, 0.0, 4.0);
    let d = defaults(&s, "fill");
    let item = d["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item_id"] == 3)
        .unwrap();
    assert_eq!(item["name"], "Webcam — 摄像头 \u{1F3A5} \"quoted\"");
}

#[test]
fn hostile_scenes_never_panic() {
    let weird: Vec<Value> = vec![
        json!({ "name": "s", "items": [] }),
        json!({ "name": "s", "items": [item(1, "z", color(0, 0), xf(0.0, 0.0, 1.0))] }),
        json!({ "name": "s", "items": [item(1, "huge", color(u32::MAX, u32::MAX), xf(1e30, -1e30, 1e30))] }),
        json!({ "name": "s", "items": [item(1, "zero", game(), xf(0.0, 0.0, 0.0))] }),
        json!({ "name": "s", "items": [item(1, "neg", game(), xf(0.0, 0.0, -1.0))] }),
        json!({ "name": "s", "items": [item(1, "cropped", json!({ "kind": "color", "bgra": [0,0,0,0], "width": 10, "height": 10 }), { let mut t = xf(0.0, 0.0, 1.0); t["crop"] = json!([u32::MAX, u32::MAX, u32::MAX, u32::MAX]); t })] }),
        json!({ "name": "s", "items": [item(u64::MAX, "maxid", game(), xf(0.0, 0.0, 1.0))] }),
    ];
    for w in &weird {
        for mode in ["fit", "fill", "stretch", "centre"] {
            let (code, out) = defaults_raw(&w.to_string(), 1080, 1920, mode);
            assert_eq!(code, 0, "{w}");
            serde_json::from_str::<Value>(&out.unwrap()).unwrap();
        }
        assert_eq!(plan_raw(&w.to_string(), 1080, 1920).0, 0);
        validate(w);
    }
    // Not a scene.
    for bad in [
        "{}",
        "[]",
        "3",
        "\"x\"",
        "{\"scene\": 3}",
        "{\"name\":\"s\",\"items\":[{}]}",
        "nope",
    ] {
        assert_eq!(
            defaults_raw(bad, 1080, 1920, "fit").0,
            FERROUS_VERTICAL_E_SCENE,
            "{bad}"
        );
        assert_eq!(
            plan_raw(bad, 1080, 1920).0,
            FERROUS_VERTICAL_E_SCENE,
            "{bad}"
        );
    }
    assert!(last_error().contains("scene") || last_error().contains("JSON"));
}

#[test]
fn canvas_and_mode_are_checked() {
    let s = scene().to_string();
    for (w, h) in [(0, 1920), (1080, 0), (143, 1920), (1080, 16385)] {
        assert_eq!(
            defaults_raw(&s, w, h, "fit").0,
            FERROUS_VERTICAL_E_RANGE,
            "{w}x{h}"
        );
        assert_eq!(plan_raw(&s, w, h).0, FERROUS_VERTICAL_E_RANGE);
    }
    assert_eq!(
        defaults_raw(&s, 1080, 1920, "zoom").0,
        FERROUS_VERTICAL_E_MODE
    );
    assert_eq!(defaults_raw(&s, 1080, 1920, "").0, FERROUS_VERTICAL_E_MODE);
    assert_eq!(
        defaults_raw(&s, 1080, 1920, "FIT").0,
        FERROUS_VERTICAL_E_MODE,
        "modes are lower case"
    );
    assert!(last_error().contains("fit, fill, stretch, centre"));
    assert_eq!(defaults_raw(&s, 144, 144, "fit").0, 0);
    assert_eq!(defaults_raw(&s, 16384, 16384, "fit").0, 0);
}

#[test]
fn oversized_scenes_are_refused_not_parsed() {
    let huge = " ".repeat(8 * 1024 * 1024 + 1);
    assert_eq!(
        defaults_raw(&huge, 1080, 1920, "fit").0,
        FERROUS_VERTICAL_E_TOO_LARGE
    );
    assert_eq!(plan_raw(&huge, 1080, 1920).0, FERROUS_VERTICAL_E_TOO_LARGE);
    let h = c(&huge);
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_vertical_validate_json(h.as_ptr(), 1080, 1920, &mut out) },
        FERROUS_VERTICAL_E_TOO_LARGE
    );
    assert!(out.is_null());
    // Too many items inside the limit is an error too.
    let items: Vec<Value> = (1..=10_001u64).map(|i| json!({ "id": i, "name": "c", "source": { "kind": "test_pattern", "width": 4, "height": 4 }, "visible": true, "transform": xf(0.0, 0.0, 1.0) })).collect();
    let big = json!({ "name": "s", "items": items });
    assert_eq!(
        defaults_raw(&big.to_string(), 1080, 1920, "fit").0,
        FERROUS_VERTICAL_E_SCENE
    );
    assert!(codes(&validate(&big), "errors").contains(&"too_many".to_string()));
}

#[test]
fn null_and_invalid_arguments_are_errors_not_crashes() {
    let (x, m) = (c("{}"), c("fit"));
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        let np = std::ptr::null();
        assert_eq!(
            ferrous_vertical_presets_json(std::ptr::null_mut()),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_defaults_json(np, 1080, 1920, m.as_ptr(), &mut out),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_defaults_json(x.as_ptr(), 1080, 1920, np, &mut out),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_defaults_json(
                x.as_ptr(),
                1080,
                1920,
                m.as_ptr(),
                std::ptr::null_mut()
            ),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_validate_json(np, 1080, 1920, &mut out),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_validate_json(x.as_ptr(), 1080, 1920, std::ptr::null_mut()),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_plan_json(np, 1080, 1920, &mut out),
            FERROUS_VERTICAL_E_INVALID
        );
        assert_eq!(
            ferrous_vertical_plan_json(x.as_ptr(), 1080, 1920, std::ptr::null_mut()),
            FERROUS_VERTICAL_E_INVALID
        );
        let bad = [0x7b_u8, 0xff, 0xfe, 0];
        assert_eq!(
            ferrous_vertical_validate_json(bad.as_ptr().cast(), 1080, 1920, &mut out),
            FERROUS_VERTICAL_E_INVALID
        );
        assert!(last_error().contains("UTF-8"));
        assert_eq!(
            ferrous_vertical_defaults_json(x.as_ptr(), 1080, 1920, bad.as_ptr().cast(), &mut out),
            FERROUS_VERTICAL_E_INVALID
        );
        ferrous_vertical_string_free(std::ptr::null_mut());
    }
    assert!(out.is_null());
    assert_eq!(ferrous_vertical_abi_version(), FERROUS_VERTICAL_ABI_VERSION);
    let v = unsafe { CStr::from_ptr(ferrous_vertical_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-vertical-ffi "));
}
