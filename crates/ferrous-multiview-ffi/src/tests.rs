use std::ffi::{c_char, CStr, CString};

use serde_json::{json, Value};

use crate::config::{Document, MAX_PROJECTORS};
use crate::*;

// ---- helpers ---------------------------------------------------------------------------------

const CANVASES: [(u32, u32); 4] = [(1920, 1080), (1080, 1920), (2560, 1080), (96, 54)];
const COUNTS: [u32; 7] = [1, 2, 3, 4, 5, 9, 16];

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_multiview_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_multiview_last_error();
    assert!(!p.is_null());
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

fn validate(cfg: &Value) -> Value {
    let mut out = std::ptr::null_mut();
    let text = c(&cfg.to_string());
    assert_eq!(
        unsafe { ferrous_multiview_validate_json(text.as_ptr(), &mut out) },
        0
    );
    serde_json::from_str(&take(out)).unwrap()
}

fn geometry(cfg: &Value, w: u32, h: u32) -> Value {
    geometry_text(&cfg.to_string(), w, h)
        .unwrap_or_else(|code| panic!("code {code}: {}", last_error()))
}

fn geometry_text(cfg: &str, w: u32, h: u32) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let text = c(cfg);
    let code = unsafe { ferrous_multiview_geometry_json(text.as_ptr(), w, h, &mut out) };
    if code == 0 {
        Ok(serde_json::from_str(&take(out)).unwrap())
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn defaults() -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_multiview_config_json(&mut out) }, 0);
    serde_json::from_str(&take(out)).unwrap()
}

fn config_v2() -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_multiview_config_v2_json(&mut out) }, 0);
    serde_json::from_str(&take(out)).unwrap()
}

fn validate_displays(cfg: &Value, displays: u32) -> Value {
    let mut out = std::ptr::null_mut();
    let text = c(&cfg.to_string());
    assert_eq!(
        unsafe { ferrous_multiview_validate_displays_json(text.as_ptr(), displays, &mut out) },
        0
    );
    serde_json::from_str(&take(out)).unwrap()
}

fn upgrade(cfg: &Value) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let text = c(&cfg.to_string());
    let code = unsafe { ferrous_multiview_upgrade_json(text.as_ptr(), &mut out) };
    if code == 0 {
        Ok(serde_json::from_str(&take(out)).unwrap())
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

/// The default config with `n` tiles, indices 0..n, scenes "Scene 0".. and the given overrides.
fn with_tiles(n: u32, fit: &str) -> Value {
    let mut v = defaults();
    v["tiles"] = (0..n)
        .map(|i| json!({ "index": i, "scene": format!("Scene {i}"), "fit": fit }))
        .collect();
    v
}

/// A `ferrous.multiview/2` config with `n` complete tiles and no projectors.
fn v2_with_tiles(n: u32) -> Value {
    let mut v = config_v2();
    v["tiles"] = (0..n)
        .map(|i| {
            json!({ "index": i, "scene": format!("Scene {i}"), "label_override": null,
                    "fit": "contain", "muted": false })
        })
        .collect();
    v
}

/// A v2 projector with every field present.
fn projector_v2(display: u32, fullscreen: bool, label: Option<&str>, tiles: &[u32]) -> Value {
    json!({
        "display": display,
        "fullscreen": fullscreen,
        "label": label,
        "tiles": tiles,
    })
}

#[derive(Clone, Copy, Debug)]
struct R {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

fn rect(v: &Value) -> R {
    R {
        x: v["x"].as_i64().unwrap(),
        y: v["y"].as_i64().unwrap(),
        w: v["width"].as_i64().unwrap(),
        h: v["height"].as_i64().unwrap(),
    }
}

fn tile_rect(t: &Value) -> R {
    rect(t)
}

fn inside(inner: R, outer: R) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn overlap(a: R, b: R) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn grid_of(g: &Value) -> (u64, u64) {
    (
        g["grid"]["columns"].as_u64().unwrap(),
        g["grid"]["rows"].as_u64().unwrap(),
    )
}

// ---- preamble and defaults -------------------------------------------------------------------

#[test]
fn preamble() {
    assert_eq!(ferrous_multiview_abi_version(), 0x10000);
    let v = unsafe { CStr::from_ptr(ferrous_multiview_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-multiview-ffi "));
    unsafe { ferrous_multiview_string_free(std::ptr::null_mut()) };
}

#[test]
fn defaults_validate_and_round_trip() {
    let d = defaults();
    assert_eq!(d["schema"], "ferrous.multiview/1");
    assert_eq!(d["auto_grid"], true);
    assert_eq!(d["labels"]["position"], "bottom-left");
    assert_eq!(d["tiles"], json!([]));
    assert_eq!(d["projectors"], json!([]));
    let r = validate(&d);
    assert_eq!(
        r,
        json!({ "ok": true, "schema": "ferrous.multiview/1", "errors": [] })
    );
    // JSON -> Document -> JSON is the identity, and the text is stable.
    let (doc, issues) = validate::parse(&d.to_string());
    assert!(issues.is_empty());
    assert_eq!(doc.to_json(), d);
    assert_eq!(doc, Document::default());
    let (again, _) = validate::parse(&doc.to_json().to_string());
    assert_eq!(again, doc);
    // A config with tiles and projectors round-trips too.
    let mut full = with_tiles(3, "cover");
    for t in full["tiles"].as_array_mut().unwrap() {
        t["label_override"] = Value::Null;
        t["muted"] = json!(false);
    }
    full["projectors"] = json!([
        { "id": "p1", "target": "scene", "scene": "Scene 0", "display": "DISPLAY2", "fullscreen": false,
          "window": { "x": -1920, "y": 40, "width": 640, "height": 360 } },
        { "id": "p2", "target": "multiview", "scene": null, "display": null, "fullscreen": true, "window": null }
    ]);
    let (doc, issues) = validate::parse(&full.to_string());
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(doc.to_json()["tiles"], full["tiles"]);
    assert_eq!(doc.to_json()["projectors"], full["projectors"]);
    assert_eq!(doc.to_json()["schema"], full["schema"]);
}

#[test]
fn v2_defaults_validate_and_round_trip() {
    let d = config_v2();
    assert_eq!(d["schema"], "ferrous.multiview/2");
    assert_eq!(d["tiles"], json!([]));
    assert_eq!(d["projectors"], json!([]));
    assert_eq!(
        d["output"],
        json!({ "width": 1920, "height": 1080, "fps": 30, "background": null })
    );
    let r = validate(&d);
    assert_eq!(
        r,
        json!({ "ok": true, "schema": "ferrous.multiview/2", "errors": [] })
    );
    let (doc, issues) = validate::parse(&d.to_string());
    assert!(issues.is_empty());
    assert_eq!(doc.to_json(), d);
    // Validation and geometry need no new entry point: the document says which version it is,
    // and `{}` (no schema) is still a valid `/1` document.
    let (plain, _) = validate::parse("{}");
    assert_eq!(plain.version(), "ferrous.multiview/1");
    assert_eq!(validate(&json!({}))["schema"], "ferrous.multiview/1");
}

#[test]
fn partial_documents_take_defaults() {
    let r = validate(&json!({ "tiles": [ { "index": 0, "scene": "A" } ] }));
    assert_eq!(r["ok"], true);
    let (doc, _) = validate::parse(r#"{"tiles":[{"index":0,"scene":"A"}],"columns":2}"#);
    assert_eq!(doc.grid().tiles[0].fit, "contain");
    assert_eq!(doc.grid().gap_px, 4);
    assert_eq!(doc.grid().columns, 2);
}

// ---- validation ------------------------------------------------------------------------------

fn only(cfg: &Value, path: &str, code: &str) {
    let r = validate(cfg);
    assert_eq!(r["ok"], false, "{cfg}");
    let errs = r["errors"].as_array().unwrap();
    assert!(
        errs.iter().any(|e| e["path"] == path && e["code"] == code),
        "wanted {path} {code}, got {errs:?}"
    );
    assert!(errs
        .iter()
        .all(|e| !e["message"].as_str().unwrap().is_empty()));
}

fn tweak(f: impl FnOnce(&mut Value)) -> Value {
    let mut v = with_tiles(2, "contain");
    f(&mut v);
    v
}

#[test]
fn validation_reports_every_error_path() {
    // Grid and spacing.
    only(
        &tweak(|v| v["columns"] = json!(7)),
        "columns",
        "out_of_range",
    );
    only(&tweak(|v| v["rows"] = json!(-1)), "rows", "out_of_range");
    only(
        &tweak(|v| v["gap_px"] = json!(65)),
        "gap_px",
        "out_of_range",
    );
    only(
        &tweak(|v| v["margin_px"] = json!(257)),
        "margin_px",
        "out_of_range",
    );
    only(&tweak(|v| v["columns"] = json!(2.5)), "columns", "type");
    only(
        &tweak(|v| v["auto_grid"] = json!("yes")),
        "auto_grid",
        "type",
    );
    only(
        &tweak(|v| v["background"] = json!("red")),
        "background",
        "bad_color",
    );
    only(
        &tweak(|v| v["background"] = json!("#12345")),
        "background",
        "bad_color",
    );
    only(
        &tweak(|v| v["schema"] = json!("ferrous.multiview/3")),
        "schema",
        "unsupported_schema",
    );
    only(
        &tweak(|v| v["colums"] = json!(3)),
        "colums",
        "unknown_field",
    );
    // Labels.
    only(
        &tweak(|v| v["labels"]["position"] = json!("middle")),
        "labels.position",
        "unknown_position",
    );
    only(
        &tweak(|v| v["labels"]["max_chars"] = json!(0)),
        "labels.max_chars",
        "out_of_range",
    );
    only(
        &tweak(|v| v["labels"]["max_chars"] = json!(129)),
        "labels.max_chars",
        "out_of_range",
    );
    only(
        &tweak(|v| v["labels"]["enabled"] = json!(1)),
        "labels.enabled",
        "type",
    );
    only(
        &tweak(|v| v["labels"]["bold"] = json!(true)),
        "labels.bold",
        "unknown_field",
    );
    // Tiles.
    only(
        &tweak(|v| v["tiles"][1]["index"] = json!(0)),
        "tiles[1].index",
        "duplicate_index",
    );
    only(
        &tweak(|v| v["tiles"][0]["index"] = json!(36)),
        "tiles[0].index",
        "out_of_range",
    );
    only(
        &tweak(|v| v["tiles"][0]["scene"] = Value::Null),
        "tiles[0].scene",
        "missing_source",
    );
    only(
        &tweak(|v| v["tiles"][1]["scene"] = json!("  ")),
        "tiles[1].scene",
        "missing_source",
    );
    only(
        &tweak(|v| {
            v["tiles"][1].as_object_mut().unwrap().remove("scene");
        }),
        "tiles[1].scene",
        "missing_source",
    );
    only(
        &tweak(|v| v["tiles"][1]["fit"] = json!("zoom")),
        "tiles[1].fit",
        "unknown_fit",
    );
    only(
        &tweak(|v| v["tiles"][0]["fit"] = json!(3)),
        "tiles[0].fit",
        "type",
    );
    only(
        &tweak(|v| {
            v["tiles"][0].as_object_mut().unwrap().remove("index");
        }),
        "tiles[0].index",
        "missing_field",
    );
    only(
        &tweak(|v| v["tiles"][0]["label_override"] = json!("x".repeat(129))),
        "tiles[0].label_override",
        "too_long",
    );
    only(
        &tweak(|v| v["tiles"][0]["muted"] = json!("no")),
        "tiles[0].muted",
        "type",
    );
    only(
        &tweak(|v| v["tiles"][0]["extra"] = json!(1)),
        "tiles[0].extra",
        "unknown_field",
    );
    only(&tweak(|v| v["tiles"] = json!({})), "tiles", "type");
    only(&tweak(|v| v["tiles"] = json!([5])), "tiles[0]", "type");
    only(&with_tiles(37, "contain"), "tiles", "too_many_tiles");
    // Manual grid.
    only(
        &tweak(|v| {
            v["auto_grid"] = json!(false);
            v["columns"] = json!(1);
            v["rows"] = json!(1);
        }),
        "tiles[1].index",
        "index_out_of_grid",
    );
    let mut v = with_tiles(20, "contain");
    v["auto_grid"] = json!(false);
    v["columns"] = json!(2);
    only(&v, "rows", "grid_too_small");
    v["columns"] = json!(0);
    v["rows"] = json!(2);
    only(&v, "columns", "grid_too_small");
    // Whole document.
    let r = validate(&json!([1]));
    assert_eq!(
        r["errors"][0],
        json!({ "path": "$", "code": "type", "message": "expected an object" })
    );
    let mut out = std::ptr::null_mut();
    for bad in ["", "{", "nope"] {
        let t = c(bad);
        assert_eq!(
            unsafe { ferrous_multiview_validate_json(t.as_ptr(), &mut out) },
            0
        );
        let r: Value = serde_json::from_str(&take(out)).unwrap();
        assert_eq!(r["errors"][0]["code"], "invalid_json", "{bad:?}");
        assert_eq!(r["errors"][0]["path"], "$");
    }
}

fn proj(v: Value) -> Value {
    let mut cfg = defaults();
    cfg["projectors"] = json!([v]);
    cfg
}

#[test]
fn projector_validation() {
    let ok = json!({ "id": "p", "target": "program" });
    assert_eq!(validate(&proj(ok))["ok"], true);
    only(
        &proj(json!({ "target": "program" })),
        "projectors[0].id",
        "missing_id",
    );
    only(
        &proj(json!({ "id": " ", "target": "program" })),
        "projectors[0].id",
        "missing_id",
    );
    only(
        &proj(json!({ "id": "x".repeat(65), "target": "program" })),
        "projectors[0].id",
        "too_long",
    );
    only(
        &proj(json!({ "id": "p" })),
        "projectors[0].target",
        "missing_target",
    );
    only(
        &proj(json!({ "id": "p", "target": null })),
        "projectors[0].target",
        "missing_target",
    );
    only(
        &proj(json!({ "id": "p", "target": "" })),
        "projectors[0].target",
        "missing_target",
    );
    only(
        &proj(json!({ "id": "p", "target": "preview" })),
        "projectors[0].target",
        "unknown_target",
    );
    only(
        &proj(json!({ "id": "p", "target": 4 })),
        "projectors[0].target",
        "type",
    );
    only(
        &proj(json!({ "id": "p", "target": "scene" })),
        "projectors[0].scene",
        "missing_scene",
    );
    only(
        &proj(json!({ "id": "p", "target": "scene", "scene": "" })),
        "projectors[0].scene",
        "missing_scene",
    );
    assert_eq!(
        validate(&proj(json!({ "id": "p", "target": "scene", "scene": "A" })))["ok"],
        true
    );
    // A scene on a non-scene target is ignored, not an error.
    assert_eq!(
        validate(&proj(
            json!({ "id": "p", "target": "program", "scene": "A" })
        ))["ok"],
        true
    );
    only(
        &proj(json!({ "id": "p", "target": "program", "display": "" })),
        "projectors[0].display",
        "bad_display",
    );
    only(
        &proj(json!({ "id": "p", "target": "program", "fullscreen": 1 })),
        "projectors[0].fullscreen",
        "type",
    );
    only(
        &proj(json!({ "id": "p", "target": "program", "zorder": 1 })),
        "projectors[0].zorder",
        "unknown_field",
    );
    let win = |w: Value| proj(json!({ "id": "p", "target": "program", "window": w }));
    only(
        &win(json!({ "x": 0, "y": 0, "width": 159, "height": 90 })),
        "projectors[0].window.width",
        "window_too_small",
    );
    only(
        &win(json!({ "x": 0, "y": 0, "width": 160, "height": 89 })),
        "projectors[0].window.height",
        "window_too_small",
    );
    only(
        &win(json!({ "x": 0, "y": 0, "width": 0, "height": 0 })),
        "projectors[0].window.width",
        "window_too_small",
    );
    only(
        &win(json!({ "x": 0, "y": 0, "width": 16385, "height": 90 })),
        "projectors[0].window.width",
        "window_too_large",
    );
    only(
        &win(json!({ "x": 40000, "y": 0, "width": 160, "height": 90 })),
        "projectors[0].window.x",
        "out_of_range",
    );
    only(
        &win(json!({ "x": 0, "width": 160, "height": 90 })),
        "projectors[0].window.y",
        "missing_field",
    );
    only(
        &win(json!({ "x": 0, "y": 0, "width": "a", "height": 90 })),
        "projectors[0].window.width",
        "type",
    );
    only(&win(json!(5)), "projectors[0].window", "type");
    only(
        &win(json!({ "x": 0, "y": 0, "width": 160, "height": 90, "dpi": 1 })),
        "projectors[0].window.dpi",
        "unknown_field",
    );
    assert_eq!(
        validate(&win(
            json!({ "x": -1920, "y": -40, "width": 160, "height": 90 })
        ))["ok"],
        true
    );
    // Fullscreen with a window is allowed (the window is ignored).
    assert_eq!(
        validate(&proj(
            json!({ "id": "p", "target": "program", "fullscreen": true, "window": { "x": 0, "y": 0, "width": 800, "height": 450 } })
        ))["ok"],
        true
    );
    // Duplicate ids point at the later projector.
    let mut v = defaults();
    v["projectors"] =
        json!([{ "id": "a", "target": "program" }, { "id": "a", "target": "multiview" }]);
    only(&v, "projectors[1].id", "duplicate_id");
}

// ---- ferrous.multiview/2 ---------------------------------------------------------------------

fn v2_proj(p: Value) -> Value {
    let mut cfg = v2_with_tiles(2);
    cfg["projectors"] = json!([p]);
    cfg
}

#[test]
fn v2_two_projectors_validate_and_geometry_stays_inside_the_output() {
    let mut cfg = v2_with_tiles(4);
    cfg["output"] = json!({ "width": 2560, "height": 1440, "fps": 60, "background": "#000000" });
    cfg["projectors"] = json!([
        projector_v2(0, true, Some("Grid"), &[0, 1, 2, 3]),
        projector_v2(1, false, None, &[2]),
    ]);
    let r = validate(&cfg);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["schema"], "ferrous.multiview/2");
    let r = validate_displays(&cfg, 2);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["displays"], json!([0, 1]));
    // The document is the identity through the canonical model.
    let (doc, issues) = validate::parse(&cfg.to_string());
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(doc.to_json(), cfg);
    // The flattened grid is laid out at `output` (2560x1440) and every rectangle is inside it.
    let (w, h) = (2560i64, 1440i64);
    let g = geometry(&cfg, w as u32, h as u32);
    let canvas = R { x: 0, y: 0, w, h };
    assert_eq!(g["tiles"].as_array().unwrap().len(), 4);
    for t in g["tiles"].as_array().unwrap() {
        assert!(inside(tile_rect(t), canvas));
        assert!(inside(rect(&t["dest_rect"]), tile_rect(t)));
    }
}

#[test]
fn v2_validation_errors_name_the_path() {
    // The display index: required, integer, bounded, unique.
    only(
        &v2_proj(json!({ "display": 16, "tiles": [0] })),
        "projectors[0].display",
        "out_of_range",
    );
    only(
        &v2_proj(json!({ "tiles": [0] })),
        "projectors[0].display",
        "missing_field",
    );
    only(
        &v2_proj(json!({ "display": "0", "tiles": [0] })),
        "projectors[0].display",
        "type",
    );
    let mut dup = v2_with_tiles(2);
    dup["projectors"] = json!([
        projector_v2(0, true, None, &[0]),
        projector_v2(0, false, None, &[1]),
    ]);
    only(&dup, "projectors[1].display", "duplicate_display");
    // Tile sets: at least one, unique, and present in `tiles[]`.
    only(
        &v2_proj(projector_v2(0, true, None, &[])),
        "projectors[0].tiles",
        "missing_tiles",
    );
    only(
        &v2_proj(json!({ "display": 0 })),
        "projectors[0].tiles",
        "missing_tiles",
    );
    only(
        &v2_proj(projector_v2(0, true, None, &[0, 0])),
        "projectors[0].tiles[1]",
        "duplicate_tile",
    );
    only(
        &v2_proj(projector_v2(0, true, None, &[2])),
        "projectors[0].tiles[0]",
        "unknown_tile",
    );
    only(
        &v2_proj(projector_v2(0, true, None, &[0, 99])),
        "projectors[0].tiles[1]",
        "out_of_range",
    );
    only(
        &v2_proj(json!({ "display": 0, "tiles": [0.5] })),
        "projectors[0].tiles[0]",
        "type",
    );
    // Labels.
    only(
        &v2_proj(projector_v2(0, true, Some(" "), &[0])),
        "projectors[0].label",
        "bad_label",
    );
    only(
        &v2_proj(projector_v2(0, true, Some("x".repeat(129).as_str()), &[0])),
        "projectors[0].label",
        "too_long",
    );
    only(
        &v2_proj(json!({ "display": 0, "tiles": [0], "fullscreen": 1 })),
        "projectors[0].fullscreen",
        "type",
    );
    // Unknown fields are still rejected in v2, including the v1 projector shape.
    only(
        &v2_proj(json!({ "display": 0, "tiles": [0], "zorder": 1 })),
        "projectors[0].zorder",
        "unknown_field",
    );
    let r = validate(&v2_proj(json!({ "display": 0, "tiles": [0], "id": "p" })));
    assert_eq!(r["errors"][0]["path"], "projectors[0].id");
    assert_eq!(r["errors"][0]["code"], "unknown_field");
    assert_eq!(
        r["errors"][0]["message"],
        "\"id\" is the ferrous.multiview/1 projector shape; /2 projectors are {display, fullscreen, label, tiles}"
    );
    let mut typo = v2_with_tiles(1);
    typo["outpu"] = json!({});
    only(&typo, "outpu", "unknown_field");
    // The cap.
    let mut many = v2_with_tiles(1);
    many["projectors"] = (0..=MAX_PROJECTORS)
        .map(|d| projector_v2(d, false, None, &[0]))
        .collect();
    only(&many, "projectors", "too_many_projectors");
    // `output` fields.
    let out = |f: fn(&mut Value)| {
        let mut cfg = v2_with_tiles(1);
        f(&mut cfg["output"]);
        cfg
    };
    only(
        &out(|o| o["width"] = json!(63)),
        "output.width",
        "out_of_range",
    );
    only(&out(|o| o["fps"] = json!(0)), "output.fps", "out_of_range");
    only(
        &out(|o| o["fps"] = json!(241)),
        "output.fps",
        "out_of_range",
    );
    only(
        &out(|o| o["background"] = json!("red")),
        "output.background",
        "bad_color",
    );
    only(
        &out(|o| o["height"] = json!("1080")),
        "output.height",
        "type",
    );
    // A v2 document keeps the v1 tile rules.
    let mut tiles = v2_with_tiles(2);
    tiles["tiles"][1]["index"] = json!(0);
    only(&tiles, "tiles[1].index", "duplicate_index");
}

#[test]
fn display_indexes_are_checked_against_the_shell_list() {
    let mut cfg = v2_with_tiles(2);
    cfg["projectors"] = json!([
        projector_v2(0, true, None, &[0]),
        projector_v2(2, false, None, &[1]),
    ]);
    // Without a display list only the structural bound applies.
    assert_eq!(validate(&cfg)["ok"], true);
    let r = validate_displays(&cfg, 2);
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["displays"], json!([0, 1]));
    let e = r["errors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["code"] == "display_missing")
        .unwrap();
    assert_eq!(e["path"], "projectors[1].display");
    assert!(e["message"].as_str().unwrap().contains("display 2"));
    assert_eq!(validate_displays(&cfg, 3)["ok"], true);
    // A count of zero is an argument error, not "no displays exist".
    let mut out = std::ptr::null_mut();
    let t = c(&cfg.to_string());
    assert_eq!(
        unsafe { ferrous_multiview_validate_displays_json(t.as_ptr(), 0, &mut out) },
        FERROUS_MULTIVIEW_E_INVALID
    );
    assert!(out.is_null());
    assert!(last_error().contains("display_count"));
    // A `/1` projector names its display by id, so the count does not apply to it.
    assert_eq!(validate_displays(&with_tiles(1, "contain"), 1)["ok"], true);
}

#[test]
fn v1_client_rejects_v2_only_fields_with_a_version_message() {
    // `output` is a `/2` field.
    let mut cfg = with_tiles(1, "contain");
    cfg["output"] = json!({ "width": 1280, "height": 720, "fps": 30, "background": null });
    let r = validate(&cfg);
    assert_eq!(r["ok"], false);
    assert_eq!(r["schema"], "ferrous.multiview/1");
    assert_eq!(r["errors"][0]["path"], "output");
    assert_eq!(r["errors"][0]["code"], "schema_too_old");
    assert!(r["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("ferrous.multiview/2"));
    // The `/2` projector fields, on a `/1` projector.
    for field in ["tiles", "label"] {
        let mut cfg = with_tiles(1, "contain");
        let mut p = json!({ "id": "p", "target": "program" });
        p[field] = if field == "tiles" {
            json!([0])
        } else {
            json!("Program")
        };
        cfg["projectors"] = json!([p]);
        let r = validate(&cfg);
        assert_eq!(r["errors"][0]["path"], format!("projectors[0].{field}"));
        assert_eq!(r["errors"][0]["code"], "schema_too_old");
        assert!(r["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("ferrous.multiview/2"));
    }
    // The version is not silently upgraded by validate or geometry.
    let (doc, _) = validate::parse(&with_tiles(1, "contain").to_string());
    assert_eq!(doc.version(), "ferrous.multiview/1");
}

#[test]
fn v1_documents_upgrade_to_v2_without_projectors() {
    let mut v1 = with_tiles(3, "cover");
    for t in v1["tiles"].as_array_mut().unwrap() {
        t["label_override"] = Value::Null;
        t["muted"] = json!(false);
    }
    v1["projectors"] = json!([
        { "id": "main", "target": "scene", "scene": "Scene 0", "display": "DISPLAY1",
          "fullscreen": true, "window": null }
    ]);
    assert_eq!(validate(&v1)["ok"], true);
    let up = upgrade(&v1).unwrap();
    assert_eq!(up["schema"], "ferrous.multiview/2");
    assert_eq!(up["tiles"], v1["tiles"]);
    assert_eq!(up["projectors"], json!([]));
    assert_eq!(
        up["output"],
        json!({ "width": 1920, "height": 1080, "fps": 30, "background": null })
    );
    assert_eq!(validate(&up)["ok"], true);
    // Idempotent on a `/2` document, including its own output and projectors.
    let mut real_v2 = v2_with_tiles(2);
    real_v2["output"] = json!({ "width": 1600, "height": 900, "fps": 50, "background": "#202020" });
    real_v2["projectors"] = json!([projector_v2(2, true, Some("Two"), &[0, 1])]);
    assert_eq!(validate(&real_v2)["ok"], true);
    assert_eq!(upgrade(&real_v2).unwrap(), real_v2);
    assert_eq!(
        upgrade(&up).unwrap(),
        up,
        "upgrade of an upgraded document is the identity"
    );
    // The grid and tiles mean exactly the same thing: same geometry bytes from either version.
    assert_eq!(geometry(&v1, 1920, 1080), geometry(&up, 1920, 1080));
    // An invalid document is not upgraded, and the first path is named.
    let mut bad = v1.clone();
    bad["tiles"][1]["fit"] = json!("zoom");
    assert_eq!(upgrade(&bad), Err(FERROUS_MULTIVIEW_E_CONFIG));
    assert!(last_error().contains("tiles[1].fit"));
}

#[test]
fn several_errors_are_all_reported_in_a_stable_order() {
    let mut v = with_tiles(2, "zoom");
    v["columns"] = json!(9);
    v["tiles"][1]["index"] = json!(0);
    v["tiles"][0]["scene"] = Value::Null;
    let r = validate(&v);
    let got: Vec<(String, String)> = r["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].as_str().unwrap().into(),
                e["code"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("columns", "out_of_range"),
            ("tiles[0].fit", "unknown_fit"),
            ("tiles[1].fit", "unknown_fit"),
            ("tiles[0].scene", "missing_source"),
            ("tiles[1].index", "duplicate_index"),
        ]
        .map(|(a, b)| (a.to_string(), b.to_string()))
    );
    assert_eq!(validate(&v).to_string(), r.to_string());
}

// ---- geometry invariants ---------------------------------------------------------------------

#[test]
fn geometry_invariants_across_counts_and_canvases() {
    for (cw, ch) in CANVASES {
        let canvas = R {
            x: 0,
            y: 0,
            w: cw as i64,
            h: ch as i64,
        };
        for n in COUNTS {
            for fit in ["contain", "cover", "stretch"] {
                let g = geometry(&with_tiles(n, fit), cw, ch);
                let tiles = g["tiles"].as_array().unwrap();
                let what = format!("{n} tiles {fit} on {cw}x{ch}");
                assert_eq!(tiles.len(), n as usize, "{what}");
                let (cols, rows) = grid_of(&g);
                assert!(cols * rows >= n as u64, "{what}");
                let gap = g["grid"]["gap"].as_i64().unwrap();
                let (tw, th) = (
                    g["grid"]["tile_width"].as_i64().unwrap(),
                    g["grid"]["tile_height"].as_i64().unwrap(),
                );
                assert!(tw >= 1 && th >= 1, "{what}");

                let rects: Vec<R> = tiles.iter().map(tile_rect).collect();
                for (i, t) in tiles.iter().enumerate() {
                    let r = rects[i];
                    assert_eq!((r.w, r.h), (tw, th), "uniform tiles: {what}");
                    assert!(inside(r, canvas), "tile {i} outside: {what}");
                    assert!(
                        inside(rect(&t["dest_rect"]), r),
                        "dest outside tile: {what}"
                    );
                    assert!(
                        inside(rect(&t["safe_rect"]), r),
                        "safe outside tile: {what}"
                    );
                    assert!(
                        inside(rect(&t["label_rect"]), r),
                        "label outside tile: {what}"
                    );
                    assert_eq!(t["index"], i, "ordered by index: {what}");
                }
                for i in 0..rects.len() {
                    for j in i + 1..rects.len() {
                        assert!(
                            !overlap(rects[i], rects[j]),
                            "tiles {i} and {j} overlap: {what}"
                        );
                    }
                }
                // Gaps are exactly the effective gap between neighbours in a row and in a column.
                for i in 0..rects.len() {
                    let (col, row) = (i as u64 % cols, i as u64 / cols);
                    if col + 1 < cols && i + 1 < rects.len() {
                        assert_eq!(rects[i + 1].x - (rects[i].x + rects[i].w), gap, "{what}");
                        assert_eq!(rects[i + 1].y, rects[i].y, "{what}");
                    }
                    let below = i + cols as usize;
                    if row + 1 < rows && below < rects.len() {
                        assert_eq!(rects[below].y - (rects[i].y + rects[i].h), gap, "{what}");
                        assert_eq!(rects[below].x, rects[i].x, "{what}");
                    }
                }
                // Empty cells fill the rest of the grid and do not overlap tiles.
                let empties: Vec<R> = g["empty_cells"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(rect)
                    .collect();
                assert_eq!(empties.len() as u64 + n as u64, cols * rows, "{what}");
                for e in &empties {
                    assert!(inside(*e, canvas), "{what}");
                    assert!(rects.iter().all(|r| !overlap(*e, *r)), "{what}");
                }
                // The grid is centred: the leftover is split evenly (within 1 px).
                let left = rects
                    .iter()
                    .map(|r| r.x)
                    .chain(empties.iter().map(|r| r.x))
                    .min()
                    .unwrap();
                let right = rects
                    .iter()
                    .map(|r| r.x + r.w)
                    .chain(empties.iter().map(|r| r.x + r.w))
                    .max()
                    .unwrap();
                assert!(
                    (left - (canvas.w - right)).abs() <= 1,
                    "{what}: {left} vs {}",
                    canvas.w - right
                );
            }
        }
    }
}

#[test]
fn margin_and_gap_are_honoured_when_they_fit() {
    let mut cfg = with_tiles(4, "contain");
    cfg["margin_px"] = json!(20);
    cfg["gap_px"] = json!(10);
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(grid_of(&g), (2, 2));
    assert_eq!(g["grid"]["gap"], 10);
    assert_eq!(g["grid"]["margin"], 20);
    assert_eq!(g["warnings"], json!([]));
    // 1920 - 40 - 10 = 1870 -> 935 per tile; 1080 - 40 - 10 = 1030 -> 515.
    assert_eq!(
        (
            g["grid"]["tile_width"].as_i64().unwrap(),
            g["grid"]["tile_height"].as_i64().unwrap()
        ),
        (935, 515)
    );
    let t = &g["tiles"];
    assert_eq!(
        (t[0]["x"].as_i64().unwrap(), t[0]["y"].as_i64().unwrap()),
        (20, 20)
    );
    assert_eq!(t[1]["x"], 20 + 935 + 10);
    assert_eq!(t[2]["y"], 20 + 515 + 10);
    assert_eq!(t[3]["x"].as_i64().unwrap() + 935, 1920 - 20);
    // Zero spacing tiles the canvas edge to edge.
    cfg["margin_px"] = json!(0);
    cfg["gap_px"] = json!(0);
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(
        g["tiles"][3]["x"].as_i64().unwrap() + g["tiles"][3]["width"].as_i64().unwrap(),
        1920
    );
    assert_eq!(
        g["tiles"][3]["y"].as_i64().unwrap() + g["tiles"][3]["height"].as_i64().unwrap(),
        1080
    );
}

#[test]
fn gaps_shrink_before_tiles_then_margins_then_the_floor() {
    // 9 tiles, 3 x 3, on 240 x 140: a 30 px gap would leave 57 x 24 tiles; the gap shrinks to 12.
    let mut cfg = with_tiles(9, "contain");
    cfg["gap_px"] = json!(30);
    cfg["margin_px"] = json!(4);
    let g = geometry(&cfg, 240, 140);
    assert_eq!(grid_of(&g), (3, 3));
    let (tw, th) = (
        g["grid"]["tile_width"].as_i64().unwrap(),
        g["grid"]["tile_height"].as_i64().unwrap(),
    );
    assert!(tw >= 64 && th >= 36, "{tw}x{th}");
    assert!(g["grid"]["gap"].as_i64().unwrap() < 30);
    assert_eq!(
        g["grid"]["margin"], 4,
        "the margin is untouched while the gap can still give"
    );
    assert_eq!(g["warnings"][0]["code"], "gap_reduced");
    // It is the largest gap that keeps the minimum.
    let gap = g["grid"]["gap"].as_i64().unwrap();
    assert_eq!(gap, 12);
    assert!((240 - 8 - 2 * (gap + 1)) / 3 < 64 || (140 - 8 - 2 * (gap + 1)) / 3 < 36);

    // Margins give next, when the gap is already 0.
    let mut cfg = with_tiles(9, "contain");
    cfg["gap_px"] = json!(8);
    cfg["margin_px"] = json!(60);
    let g = geometry(&cfg, 240, 140);
    assert_eq!(g["grid"]["gap"], 0);
    assert!(g["grid"]["margin"].as_i64().unwrap() < 60);
    let codes: Vec<&str> = g["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["gap_reduced", "margin_reduced"]);
    assert!(
        g["grid"]["tile_width"].as_i64().unwrap() >= 64
            && g["grid"]["tile_height"].as_i64().unwrap() >= 36
    );

    // Below the floor even with no spacing: tiles stay valid (>= 1 px), inside, and the grid warns.
    let g = geometry(&with_tiles(16, "contain"), 64, 36);
    assert_eq!(
        (
            g["grid"]["gap"].as_i64().unwrap(),
            g["grid"]["margin"].as_i64().unwrap()
        ),
        (0, 0)
    );
    assert!(g["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "below_minimum_tile"));
    assert_eq!(g["tiles"].as_array().unwrap().len(), 16);
}

#[test]
fn empty_and_single_tile_grids() {
    for (cw, ch) in CANVASES {
        let g = geometry(&defaults(), cw, ch);
        assert_eq!(grid_of(&g), (1, 1), "{cw}x{ch}");
        assert_eq!(g["tiles"], json!([]));
        assert_eq!(g["empty_cells"].as_array().unwrap().len(), 1);
        let (tw, th) = (
            g["grid"]["tile_width"].as_i64().unwrap(),
            g["grid"]["tile_height"].as_i64().unwrap(),
        );
        assert!(tw > 0 && th > 0);
        assert_eq!(
            grid_of(&geometry(&with_tiles(1, "contain"), cw, ch)),
            (1, 1)
        );
    }
}

// ---- the auto grid ---------------------------------------------------------------------------

#[test]
fn auto_grid_choices_are_documented_and_asserted() {
    // (canvas, [(tile count, columns, rows)]) with the default 4 px gap and 8 px margin.
    type Row = &'static [(u32, u64, u64)];
    let table: [((u32, u32), Row); 4] = [
        (
            (1920, 1080),
            &[
                (1, 1, 1),
                (2, 2, 1),
                (3, 2, 2),
                (4, 2, 2),
                (5, 3, 2),
                (6, 3, 2),
                (7, 3, 3),
                (9, 3, 3),
                (12, 4, 3),
                (16, 4, 4),
                (20, 5, 4),
                (25, 5, 5),
                (36, 6, 6),
            ],
        ),
        (
            (1080, 1920),
            &[
                (1, 1, 1),
                (2, 1, 2),
                (3, 1, 3),
                (4, 1, 4),
                (7, 2, 4),
                (9, 2, 5),
                (16, 3, 6),
                (36, 6, 6),
            ],
        ),
        (
            (2560, 1080),
            &[
                (1, 1, 1),
                (2, 2, 1),
                (3, 2, 2),
                (4, 2, 2),
                (5, 3, 2),
                (7, 4, 2),
                (9, 3, 3),
                (12, 4, 3),
                (16, 4, 4),
            ],
        ),
        (
            (96, 54),
            &[
                (1, 1, 1),
                (2, 2, 1),
                (4, 2, 2),
                (5, 3, 2),
                (9, 3, 3),
                (16, 4, 4),
            ],
        ),
    ];
    for ((cw, ch), rows) in table {
        for &(n, cols, r) in rows {
            let g = geometry(&with_tiles(n, "contain"), cw, ch);
            assert_eq!(grid_of(&g), (cols, r), "{n} tiles on {cw}x{ch}");
            assert_eq!(g["grid"]["auto"], true);
        }
    }
    // The grid never holds more than 6 x 6 and always holds every tile.
    for n in 0..=36 {
        for (cw, ch) in CANVASES {
            let (cols, rows) = grid_of(&geometry(&with_tiles(n, "contain"), cw, ch));
            assert!(
                cols <= 6 && rows <= 6 && cols * rows >= n as u64,
                "{n} on {cw}x{ch}"
            );
        }
    }
    // Wider tiles are not chosen on a tie: side by side beats stacked.
    assert_eq!(
        grid_of(&geometry(&with_tiles(2, "contain"), 1920, 1080)),
        (2, 1)
    );
}

#[test]
fn manual_grids_and_sparse_indices() {
    let mut cfg = with_tiles(5, "contain");
    cfg["auto_grid"] = json!(false);
    cfg["columns"] = json!(2);
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(grid_of(&g), (2, 3));
    assert_eq!(g["grid"]["auto"], false);
    cfg["rows"] = json!(4);
    assert_eq!(grid_of(&geometry(&cfg, 1920, 1080)), (2, 4));
    // Columns and rows are ignored while auto_grid is on.
    cfg["auto_grid"] = json!(true);
    assert_eq!(grid_of(&geometry(&cfg, 1920, 1080)), (3, 2));
    // auto_grid off with both axes 0 is the auto grid.
    cfg["auto_grid"] = json!(false);
    cfg["columns"] = json!(0);
    cfg["rows"] = json!(0);
    assert_eq!(grid_of(&geometry(&cfg, 1920, 1080)), (3, 2));
    // Sparse indices leave blank cells; the grid is sized for the highest index.
    let mut v = defaults();
    v["tiles"] = json!([{ "index": 0, "scene": "A" }, { "index": 5, "scene": "B" }]);
    let g = geometry(&v, 1920, 1080);
    assert_eq!(grid_of(&g), (3, 2));
    assert_eq!(g["tiles"].as_array().unwrap().len(), 2);
    assert_eq!(g["empty_cells"].as_array().unwrap().len(), 4);
    // Input order does not matter; output is ordered by index.
    v["tiles"] = json!([{ "index": 5, "scene": "B" }, { "index": 0, "scene": "A" }]);
    let g2 = geometry(&v, 1920, 1080);
    assert_eq!(g2["tiles"][0]["scene"], "A");
    assert_eq!(g2["tiles"][1]["index"], 5);
}

// ---- fit -------------------------------------------------------------------------------------

#[test]
fn contain_and_cover_keep_the_aspect_within_a_pixel_and_are_centred() {
    for (cw, ch) in CANVASES {
        for n in [1u32, 2, 3, 4, 9] {
            for fit in ["contain", "cover"] {
                let g = geometry(&with_tiles(n, fit), cw, ch);
                for t in g["tiles"].as_array().unwrap() {
                    let tile = rect(
                        &json!({ "x": t["x"], "y": t["y"], "width": t["width"], "height": t["height"] }),
                    );
                    let s = rect(&t["source_rect"]);
                    let what = format!("{fit} {n} on {cw}x{ch}: tile {tile:?} source {s:?}");
                    // The picture has the canvas aspect: each side is within 1 px of the other scaled.
                    let h_exact = s.w as f64 * ch as f64 / cw as f64;
                    let w_exact = s.h as f64 * cw as f64 / ch as f64;
                    assert!((s.h as f64 - h_exact).abs() <= 1.0, "{what}");
                    assert!(
                        (s.w as f64 - w_exact).abs() <= 1.0 * (cw as f64 / ch as f64).max(1.0),
                        "{what}"
                    );
                    // Centred on the tile (within half a pixel plus rounding).
                    let (sx, sy) = (s.x as f64 + s.w as f64 / 2.0, s.y as f64 + s.h as f64 / 2.0);
                    let (tx, ty) = (
                        tile.x as f64 + tile.w as f64 / 2.0,
                        tile.y as f64 + tile.h as f64 / 2.0,
                    );
                    assert!((sx - tx).abs() <= 1.0 && (sy - ty).abs() <= 1.0, "{what}");
                    let d = rect(&t["dest_rect"]);
                    if fit == "contain" {
                        assert!(s.w <= tile.w && s.h <= tile.h, "{what}");
                        assert!(s.w == tile.w || s.h == tile.h, "fills one axis: {what}");
                        assert_eq!((d.x, d.y, d.w, d.h), (s.x, s.y, s.w, s.h), "{what}");
                        assert_eq!(
                            t["uv"],
                            json!({ "u0": 0.0, "v0": 0.0, "u1": 1.0, "v1": 1.0 }),
                            "{what}"
                        );
                    } else {
                        assert!(s.w >= tile.w && s.h >= tile.h, "covers the tile: {what}");
                        assert!(s.w == tile.w || s.h == tile.h, "exact on one axis: {what}");
                        assert_eq!(
                            (d.x, d.y, d.w, d.h),
                            (tile.x, tile.y, tile.w, tile.h),
                            "{what}"
                        );
                        // The visible part of the picture matches uv.
                        let uv = &t["uv"];
                        let w =
                            (uv["u1"].as_f64().unwrap() - uv["u0"].as_f64().unwrap()) * s.w as f64;
                        let h =
                            (uv["v1"].as_f64().unwrap() - uv["v0"].as_f64().unwrap()) * s.h as f64;
                        assert!(
                            (w - tile.w as f64).abs() < 0.01 && (h - tile.h as f64).abs() < 0.01,
                            "{what}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn contain_and_cover_exact_cases() {
    // 16:9 canvas, 2 x 1 tiles of 950 x 1064: contain pillar... letterboxes; cover crops the sides.
    let g = geometry(&with_tiles(2, "contain"), 1920, 1080);
    let t = &g["tiles"][0];
    assert_eq!(
        (
            t["x"].as_i64().unwrap(),
            t["y"].as_i64().unwrap(),
            t["width"].as_i64().unwrap(),
            t["height"].as_i64().unwrap()
        ),
        (8, 8, 950, 1064)
    );
    assert_eq!(rect(&t["source_rect"]).w, 950);
    assert_eq!(rect(&t["source_rect"]).h, 534); // 950 * 9 / 16 = 534.375
    assert_eq!(rect(&t["source_rect"]).y, 8 + (1064 - 534) / 2);
    let g = geometry(&with_tiles(2, "cover"), 1920, 1080);
    let s = rect(&g["tiles"][0]["source_rect"]);
    assert_eq!((s.h, s.w), (1064, 1892)); // 1064 * 16 / 9 = 1891.55 -> rounded up
    assert_eq!(s.x, 8 - (1892 - 950) / 2);
    // A tile with the canvas's own aspect: contain, cover and stretch agree.
    let mut cfg = with_tiles(1, "contain");
    cfg["margin_px"] = json!(0);
    for fit in ["contain", "cover", "stretch"] {
        cfg["tiles"][0]["fit"] = json!(fit);
        let g = geometry(&cfg, 1920, 1080);
        let t = &g["tiles"][0];
        assert_eq!(rect(&t["source_rect"]).w, 1920, "{fit}");
        assert_eq!(rect(&t["source_rect"]).h, 1080, "{fit}");
        assert_eq!(rect(&t["source_rect"]).x, 0);
    }
}

#[test]
fn stretch_fills_the_tile() {
    for (cw, ch) in CANVASES {
        let g = geometry(&with_tiles(5, "stretch"), cw, ch);
        for t in g["tiles"].as_array().unwrap() {
            let tile =
                json!({ "x": t["x"], "y": t["y"], "width": t["width"], "height": t["height"] });
            assert_eq!(t["source_rect"], tile);
            assert_eq!(t["dest_rect"], tile);
            assert_eq!(
                t["uv"],
                json!({ "u0": 0.0, "v0": 0.0, "u1": 1.0, "v1": 1.0 })
            );
        }
    }
}

// ---- labels and safe areas -------------------------------------------------------------------

fn label_of(cfg: &Value) -> (String, R) {
    let g = geometry(cfg, 1920, 1080);
    let t = &g["tiles"][0];
    (
        t["label_text"].as_str().unwrap().to_string(),
        rect(&t["label_rect"]),
    )
}

#[test]
fn labels_truncate_at_max_chars_including_the_ellipsis() {
    let mut cfg = with_tiles(1, "contain");
    cfg["tiles"][0]["scene"] = json!("Gameplay Camera Main Overlay");
    cfg["labels"]["max_chars"] = json!(10);
    let (t, _) = label_of(&cfg);
    assert_eq!(t, "Gameplay …");
    assert_eq!(t.chars().count(), 10);
    cfg["labels"]["max_chars"] = json!(28);
    assert_eq!(
        label_of(&cfg).0,
        "Gameplay Camera Main Overlay",
        "exactly max_chars is not cut"
    );
    cfg["labels"]["max_chars"] = json!(27);
    let (t, _) = label_of(&cfg);
    assert_eq!(t.chars().count(), 27);
    assert!(t.ends_with('…'));
    cfg["labels"]["max_chars"] = json!(1);
    assert_eq!(label_of(&cfg).0, "…");
    // Characters, not bytes: 4 two-byte letters are 4 chars.
    cfg["tiles"][0]["scene"] = json!("éééé");
    cfg["labels"]["max_chars"] = json!(4);
    assert_eq!(label_of(&cfg).0, "éééé");
    cfg["tiles"][0]["scene"] = json!("ééééé");
    assert_eq!(label_of(&cfg).0, "ééé…");
    // An override wins, and is truncated the same way; an empty override falls back to the scene.
    cfg["tiles"][0]["label_override"] = json!("Main camera");
    cfg["labels"]["max_chars"] = json!(6);
    assert_eq!(label_of(&cfg).0, "Main …");
    cfg["tiles"][0]["label_override"] = json!("  ");
    assert_eq!(label_of(&cfg).0, "ééééé");
    // Control characters become spaces.
    assert_eq!(geometry::truncate_label("a\nb\tc", 10), "a b c");
    assert_eq!(geometry::truncate_label("", 5), "");
}

#[test]
fn labels_sit_in_the_chosen_corner_and_can_be_off() {
    let mut cfg = with_tiles(1, "contain");
    let g0 = geometry(&cfg, 1920, 1080);
    let tile = rect(
        &json!({ "x": g0["tiles"][0]["x"], "y": g0["tiles"][0]["y"], "width": g0["tiles"][0]["width"], "height": g0["tiles"][0]["height"] }),
    );
    for pos in ["top-left", "top-right", "bottom-left", "bottom-right"] {
        cfg["labels"]["position"] = json!(pos);
        let (text, r) = label_of(&cfg);
        assert_eq!(text, "Scene 0");
        assert!(inside(r, tile), "{pos}");
        assert_eq!(r.h, 28, "tall tiles get the maximum bar height");
        if pos.ends_with("left") {
            assert_eq!(r.x, tile.x + 4, "{pos}");
        } else {
            assert_eq!(r.x + r.w, tile.x + tile.w - 4, "{pos}");
        }
        if pos.starts_with("top") {
            assert_eq!(r.y, tile.y + 4, "{pos}");
        } else {
            assert_eq!(r.y + r.h, tile.y + tile.h - 4, "{pos}");
        }
    }
    // The label box grows with the text, up to the tile width.
    cfg["labels"]["position"] = json!("top-left");
    cfg["tiles"][0]["scene"] = json!("Hi");
    let short = label_of(&cfg).1.w;
    cfg["tiles"][0]["scene"] = json!("A much longer scene name");
    assert!(label_of(&cfg).1.w > short);
    cfg["tiles"][0]["scene"] = json!("x".repeat(200));
    cfg["labels"]["max_chars"] = json!(128);
    assert!(label_of(&cfg).1.w <= tile.w - 8);
    // Off: no text and no rectangle.
    cfg["labels"]["enabled"] = json!(false);
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(g["tiles"][0]["label_text"], Value::Null);
    assert_eq!(g["tiles"][0]["label_rect"], Value::Null);
}

#[test]
fn safe_areas_are_a_five_percent_inset() {
    let mut cfg = with_tiles(4, "contain");
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(g["safe_area"]["enabled"], false);
    // Whole canvas: 5% of 1920 = 96, of 1080 = 54.
    assert_eq!(
        g["safe_area"]["rect"],
        json!({ "x": 96, "y": 54, "width": 1728, "height": 972 })
    );
    // Per tile (950 x 530): 48 and 27 (5% rounded), and the rect is centred in it.
    let t = &g["tiles"][0];
    let tile = tile_rect(t);
    let s = rect(&t["safe_rect"]);
    assert_eq!((tile.w, tile.h), (950, 530));
    assert_eq!((s.x - tile.x, s.y - tile.y), (48, 27));
    assert_eq!(s.w, tile.w - 96);
    assert_eq!(s.h, tile.h - 54);
    // Safe area on: labels anchor in the safe rect instead of the tile.
    let plain = rect(&t["label_rect"]);
    cfg["safe_area"] = json!(true);
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(g["safe_area"]["enabled"], true);
    let t = &g["tiles"][0];
    let l = rect(&t["label_rect"]);
    assert!(inside(l, rect(&t["safe_rect"])));
    assert_eq!(l.x, rect(&t["safe_rect"]).x + 4);
    assert!(l.x > plain.x && l.y < plain.y);
    // The grid itself is not moved by the safe area.
    assert_eq!(g["tiles"][0]["x"], 8);
    // Tiny rects are not inset (under 20 px).
    let g = geometry(&with_tiles(16, "contain"), 64, 36);
    for t in g["tiles"].as_array().unwrap() {
        let (tile, s) = (tile_rect(t), rect(&t["safe_rect"]));
        assert!(inside(s, tile) && s.w >= 1 && s.h >= 1);
        if tile.w < 20 {
            assert_eq!(s.w, tile.w);
        }
    }
}

// ---- determinism, ABI and limits -------------------------------------------------------------

#[test]
fn geometry_is_deterministic() {
    let cfg = with_tiles(7, "cover");
    for (cw, ch) in CANVASES {
        let a = geometry(&cfg, cw, ch).to_string();
        let b = geometry(&cfg, cw, ch).to_string();
        assert_eq!(a, b);
    }
    let g = geometry(&cfg, 1920, 1080);
    assert_eq!(g["schema"], "ferrous.multiview.geometry/1");
    assert_eq!(g["canvas"], json!({ "width": 1920, "height": 1080 }));
    assert_eq!(g["background"], "#101014");
}

#[test]
fn canvas_limits_and_error_codes() {
    let cfg = with_tiles(2, "contain").to_string();
    for (w, h) in [(0, 0), (63, 36), (64, 35), (16385, 1080), (1920, 16385)] {
        assert_eq!(
            geometry_text(&cfg, w, h),
            Err(FERROUS_MULTIVIEW_E_RANGE),
            "{w}x{h}"
        );
        assert!(last_error().contains("outside"));
    }
    assert!(geometry_text(&cfg, 64, 36).is_ok());
    assert!(geometry_text(&cfg, 16384, 16384).is_ok());
    // An invalid config names the first failing path.
    let mut bad = with_tiles(2, "contain");
    bad["tiles"][1]["fit"] = json!("zoom");
    bad["tiles"][0]["scene"] = Value::Null;
    assert_eq!(
        geometry_text(&bad.to_string(), 1920, 1080),
        Err(FERROUS_MULTIVIEW_E_CONFIG)
    );
    let m = last_error();
    assert!(
        m.contains("tiles[1].fit") && m.contains("and 1 more"),
        "{m}"
    );
    assert_eq!(
        geometry_text("not json", 1920, 1080),
        Err(FERROUS_MULTIVIEW_E_CONFIG)
    );
    assert!(last_error().contains("$:"));
}

#[test]
fn null_and_bad_arguments_are_errors_not_crashes() {
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_multiview_config_json(std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_config_v2_json(std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_validate_json(std::ptr::null(), &mut out),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert!(out.is_null());
        assert!(last_error().contains("null"));
        let t = c("{}");
        assert_eq!(
            ferrous_multiview_validate_displays_json(std::ptr::null(), 1, &mut out),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_validate_displays_json(t.as_ptr(), 1, std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_upgrade_json(std::ptr::null(), &mut out),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_upgrade_json(t.as_ptr(), std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_validate_json(t.as_ptr(), std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_geometry_json(std::ptr::null(), 1920, 1080, &mut out),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_geometry_json(t.as_ptr(), 1920, 1080, std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
        // Not UTF-8.
        let bad = [0xffu8, 0xfe, 0];
        assert_eq!(
            ferrous_multiview_validate_json(bad.as_ptr().cast(), &mut out),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert!(last_error().contains("UTF-8"));
        // Over 1 MiB.
        let big = c(&" ".repeat(1024 * 1024 + 1));
        assert_eq!(
            ferrous_multiview_validate_json(big.as_ptr(), &mut out),
            FERROUS_MULTIVIEW_E_TOO_LARGE
        );
        assert!(out.is_null());
        // A previous result pointer is cleared on failure.
        let ok = c(r#"{}"#);
        assert_eq!(ferrous_multiview_validate_json(ok.as_ptr(), &mut out), 0);
        let first = take(out);
        assert!(first.contains("\"ok\":true"));
        // A success does not clear the last error.
        assert!(!last_error().is_empty());
    }
    // An empty document is a result (invalid_json), and `{}` is a valid config with no tiles.
    assert_eq!(validate(&json!({}))["ok"], true);
    let g = geometry(&json!({}), 1280, 720);
    assert_eq!(grid_of(&g), (1, 1));
}

#[test]
fn panics_are_contained() {
    assert_eq!(error::guard(|| panic!("boom")), FERROUS_MULTIVIEW_E_PANIC);
    assert!(last_error().contains("boom"));
}

// ---- sheet (the tile-sized picture a live grid draws) ----------------------------------------

fn sheet_text(cfg: &str, w: u32, h: u32, tile: u32) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let text = c(cfg);
    let code = unsafe { ferrous_multiview_sheet_json(text.as_ptr(), w, h, tile, &mut out) };
    if code == 0 {
        Ok(serde_json::from_str(&take(out)).unwrap())
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn sheet_of(cfg: &Value, w: u32, h: u32, tile: u32) -> Value {
    sheet_text(&cfg.to_string(), w, h, tile)
        .unwrap_or_else(|code| panic!("code {code}: {}", last_error()))
}

#[test]
fn sheet_places_the_same_rectangles_as_the_geometry() {
    for fit in ["contain", "cover", "stretch"] {
        let cfg = with_tiles(9, fit);
        let sheet = sheet_of(&cfg, 600, 338, 320);
        let geom = geometry(&cfg, 600, 338);
        assert_eq!(sheet["schema"], "ferrous.multiview.sheet/1");
        assert_eq!(sheet["tile"]["width"], 320);
        assert_eq!(sheet["tile"]["height"], 180); // 320 * 338 / 600 = 180.3
        let a = sheet["tiles"].as_array().unwrap();
        let b = geom["tiles"].as_array().unwrap();
        assert_eq!(a.len(), 9, "{fit}");
        for (s, g) in a.iter().zip(b) {
            assert_eq!(s["index"], g["index"]);
            assert_eq!(s["dest_rect"], g["dest_rect"], "{fit}");
            assert_eq!(s["uv"], g["uv"], "{fit}");
            assert_eq!(s["label_text"], g["label_text"]);
        }
        assert_eq!(sheet["empty_cells"], geom["empty_cells"]);
    }
}

#[test]
fn sheet_cost_is_the_arithmetic_the_budget_quotes() {
    let cfg = with_tiles(9, "contain");
    let sheet = sheet_of(&cfg, 1280, 720, 320);
    let cost = &sheet["cost"];
    // docs/wip/perf/MULTIVIEW-DESIGN.md 3: one 320x180 compose is 6.25 % of a 1280x720 pass.
    assert_eq!(cost["composePixels"], 57_600);
    assert_eq!(cost["sheetPixels"], 921_600);
    assert_eq!(cost["composeFractionOfSheet"], 0.0625);
    // The tiles partition the sheet, so the scaled copies cost at most one sheet's fill.
    let copies = cost["copyPixels"].as_u64().unwrap();
    assert!(copies > 0 && copies <= 921_600, "{copies}");
    assert!(cost["copyFractionOfSheet"].as_f64().unwrap() <= 1.0);
    // A 320-wide BGRA8 row is already 256-byte aligned.
    assert_eq!(cost["readbackRowBytes"], 1280);
    assert_eq!(cost["readbackBytes"], 230_400);
    assert_eq!(cost["ringVramBytes"], 691_200);
}

#[test]
fn sheet_range_and_config_errors() {
    let cfg = with_tiles(2, "contain").to_string();
    for (w, h) in [(0, 0), (63, 36), (16385, 1080)] {
        assert_eq!(
            sheet_text(&cfg, w, h, 320),
            Err(FERROUS_MULTIVIEW_E_RANGE),
            "{w}x{h}"
        );
        assert!(last_error().contains("outside"));
    }
    for tile in [0u32, 8, 4097] {
        assert_eq!(
            sheet_text(&cfg, 1280, 720, tile),
            Err(FERROUS_MULTIVIEW_E_RANGE),
            "tile {tile}"
        );
        assert!(last_error().contains("tile width"));
    }
    // An invalid config is the geometry's error, not a range error.
    let mut bad = with_tiles(2, "contain");
    bad["tiles"][1]["fit"] = json!("zoom");
    assert_eq!(
        sheet_text(&bad.to_string(), 1280, 720, 320),
        Err(FERROUS_MULTIVIEW_E_CONFIG)
    );
    assert!(last_error().contains("tiles[1].fit"));
    // Null arguments are errors, not crashes.
    let mut out: *mut c_char = std::ptr::null_mut();
    let text = c(&cfg);
    unsafe {
        assert_eq!(
            ferrous_multiview_sheet_json(std::ptr::null(), 1280, 720, 320, &mut out),
            FERROUS_MULTIVIEW_E_INVALID
        );
        assert_eq!(
            ferrous_multiview_sheet_json(text.as_ptr(), 1280, 720, 320, std::ptr::null_mut()),
            FERROUS_MULTIVIEW_E_INVALID
        );
    }
}

#[test]
fn sheet_is_deterministic_and_reports_no_tiles_as_empty() {
    let cfg = with_tiles(4, "contain");
    let a = sheet_of(&cfg, 1920, 1080, 320).to_string();
    let b = sheet_of(&cfg, 1920, 1080, 320).to_string();
    assert_eq!(a, b);
    let none = sheet_of(&json!({}), 600, 338, 320);
    assert_eq!(none["tiles"].as_array().unwrap().len(), 0);
    assert_eq!(none["cost"]["copyPixels"], 0);
    assert_eq!(none["cost"]["composePixels"], 57_600);
}
