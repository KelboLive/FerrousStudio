//! Parsing and validation of a `ferrous.multiview/1` document.
//!
//! One pass reads every field with its type, range and enum check (a bad value is reported and
//! replaced by the default so the rest is still checked), then the cross-field rules run. Every
//! issue carries the path of the offending field (`tiles[2].fit`, `projectors[0].window.width`).
//! Unknown fields are errors: the same JSON feeds the Qt panels and the P1-6 renderer, and a typo
//! that silently fell back to a default would make them disagree.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::config::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

struct Ctx {
    issues: Vec<Issue>,
}

impl Ctx {
    fn add(&mut self, path: &str, code: &'static str, message: impl Into<String>) {
        self.issues.push(Issue {
            path: if path.is_empty() {
                "$".into()
            } else {
                path.into()
            },
            code,
            message: message.into(),
        });
    }
}

fn join(base: &str, key: &str) -> String {
    if base.is_empty() {
        key.to_string()
    } else {
        format!("{base}.{key}")
    }
}

fn object<'a>(
    c: &mut Ctx,
    v: &'a Value,
    path: &str,
    known: &[&str],
) -> Option<&'a Map<String, Value>> {
    let Some(m) = v.as_object() else {
        c.add(path, "type", "expected an object");
        return None;
    };
    for k in m.keys() {
        if !known.contains(&k.as_str()) {
            c.add(
                &join(path, k),
                "unknown_field",
                format!("unknown field \"{k}\""),
            );
        }
    }
    Some(m)
}

fn boolean(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str, default: bool) -> bool {
    match m.get(key) {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            c.add(&join(path, key), "type", "expected true or false");
            default
        }
    }
}

/// An integer field. `None` when absent (reported as `missing_field` if `required`) or mistyped.
fn int(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str, required: bool) -> Option<i64> {
    match m.get(key) {
        None => {
            if required {
                c.add(
                    &join(path, key),
                    "missing_field",
                    format!("\"{key}\" is required"),
                );
            }
            None
        }
        Some(v) => match v.as_i64().or_else(|| v.as_u64().map(|_| i64::MAX)) {
            Some(n) => Some(n),
            None => {
                c.add(&join(path, key), "type", "expected an integer");
                None
            }
        },
    }
}

fn uint(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    default: u32,
    (lo, hi): (u32, u32),
) -> u32 {
    match int(c, m, key, path, false) {
        None => default,
        Some(n) if n < i64::from(lo) || n > i64::from(hi) => {
            c.add(
                &join(path, key),
                "out_of_range",
                format!("must be between {lo} and {hi}"),
            );
            default
        }
        Some(n) => n as u32,
    }
}

fn opt_string(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str) -> Option<String> {
    match m.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            c.add(&join(path, key), "type", "expected a string or null");
            None
        }
    }
}

fn choice(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    default: &str,
    allowed: &[&str],
    code: &'static str,
) -> String {
    match m.get(key) {
        None => default.to_string(),
        Some(Value::String(s)) if allowed.contains(&s.as_str()) => s.clone(),
        Some(Value::String(s)) => {
            c.add(
                &join(path, key),
                code,
                format!("\"{s}\" is not one of {}", allowed.join(", ")),
            );
            default.to_string()
        }
        Some(_) => {
            c.add(&join(path, key), "type", "expected a string");
            default.to_string()
        }
    }
}

fn is_color(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 7 || b.len() == 9) && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

/// Parses and checks `text`. The returned config is meaningful only when the issue list is empty.
pub fn parse(text: &str) -> (Config, Vec<Issue>) {
    let mut c = Ctx { issues: Vec::new() };
    let mut cfg = Config::default();
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            c.add("", "invalid_json", format!("not valid JSON: {e}"));
            return (cfg, c.issues);
        }
    };
    let Some(m) = object(
        &mut c,
        &v,
        "",
        &[
            "schema",
            "auto_grid",
            "columns",
            "rows",
            "gap_px",
            "margin_px",
            "background",
            "labels",
            "safe_area",
            "tiles",
            "projectors",
        ],
    ) else {
        return (cfg, c.issues);
    };

    match m.get("schema") {
        None => {}
        Some(Value::String(s)) if s == SCHEMA => {}
        Some(Value::String(s)) => c.add(
            "schema",
            "unsupported_schema",
            format!("\"{s}\" is not {SCHEMA}"),
        ),
        Some(_) => c.add("schema", "type", "expected a string"),
    }
    cfg.auto_grid = boolean(&mut c, m, "auto_grid", "", cfg.auto_grid);
    cfg.columns = uint(&mut c, m, "columns", "", 0, (0, MAX_GRID));
    cfg.rows = uint(&mut c, m, "rows", "", 0, (0, MAX_GRID));
    cfg.gap_px = uint(&mut c, m, "gap_px", "", cfg.gap_px, (0, MAX_GAP_PX));
    cfg.margin_px = uint(
        &mut c,
        m,
        "margin_px",
        "",
        cfg.margin_px,
        (0, MAX_MARGIN_PX),
    );
    match m.get("background") {
        None => {}
        Some(Value::String(s)) if is_color(s) => cfg.background = s.clone(),
        Some(Value::String(_)) => c.add("background", "bad_color", "expected #RRGGBB or #RRGGBBAA"),
        Some(_) => c.add("background", "type", "expected a string"),
    }
    if let Some(l) = m.get("labels") {
        if let Some(lm) = object(&mut c, l, "labels", &["enabled", "position", "max_chars"]) {
            cfg.labels.enabled = boolean(&mut c, lm, "enabled", "labels", true);
            cfg.labels.position = choice(
                &mut c,
                lm,
                "position",
                "labels",
                "bottom-left",
                &POSITIONS,
                "unknown_position",
            );
            cfg.labels.max_chars =
                uint(&mut c, lm, "max_chars", "labels", 24, (1, MAX_LABEL_CHARS));
        }
    }
    cfg.safe_area = boolean(&mut c, m, "safe_area", "", false);

    match m.get("tiles") {
        None => {}
        Some(Value::Array(a)) => {
            for (i, t) in a.iter().enumerate() {
                cfg.tiles
                    .push(parse_tile(&mut c, t, &format!("tiles[{i}]")));
            }
        }
        Some(_) => c.add("tiles", "type", "expected an array"),
    }
    match m.get("projectors") {
        None => {}
        Some(Value::Array(a)) => {
            for (i, p) in a.iter().enumerate() {
                cfg.projectors
                    .push(parse_projector(&mut c, p, &format!("projectors[{i}]")));
            }
        }
        Some(_) => c.add("projectors", "type", "expected an array"),
    }

    cross_checks(&mut c, &cfg);
    (cfg, c.issues)
}

fn parse_tile(c: &mut Ctx, v: &Value, path: &str) -> Tile {
    let mut t = Tile::default();
    let Some(m) = object(
        c,
        v,
        path,
        &["index", "scene", "label_override", "fit", "muted"],
    ) else {
        return t;
    };
    t.index = int(c, m, "index", path, true)
        .map(|n| {
            if (0..i64::from(MAX_TILES)).contains(&n) {
                n as u32
            } else {
                c.add(
                    &join(path, "index"),
                    "out_of_range",
                    format!("must be between 0 and {}", MAX_TILES - 1),
                );
                0
            }
        })
        .unwrap_or(0);
    t.scene = opt_string(c, m, "scene", path);
    t.label_override = opt_string(c, m, "label_override", path);
    if let Some(l) = &t.label_override {
        if l.chars().count() > MAX_LABEL_CHARS as usize {
            c.add(
                &join(path, "label_override"),
                "too_long",
                format!("at most {MAX_LABEL_CHARS} characters"),
            );
        }
    }
    t.fit = choice(c, m, "fit", path, "contain", &FITS, "unknown_fit");
    t.muted = boolean(c, m, "muted", path, false);
    t
}

fn parse_projector(c: &mut Ctx, v: &Value, path: &str) -> Projector {
    let mut p = Projector::default();
    let Some(m) = object(
        c,
        v,
        path,
        &["id", "target", "scene", "display", "fullscreen", "window"],
    ) else {
        return p;
    };
    match m.get("id") {
        None => c.add(&join(path, "id"), "missing_id", "\"id\" is required"),
        Some(Value::String(s)) if s.trim().is_empty() => {
            c.add(&join(path, "id"), "missing_id", "the id is empty")
        }
        Some(Value::String(s)) if s.chars().count() > MAX_ID_CHARS => c.add(
            &join(path, "id"),
            "too_long",
            format!("at most {MAX_ID_CHARS} characters"),
        ),
        Some(Value::String(s)) => p.id = s.clone(),
        Some(_) => c.add(&join(path, "id"), "type", "expected a string"),
    }
    match m.get("target") {
        None | Some(Value::Null) => c.add(
            &join(path, "target"),
            "missing_target",
            "a projector needs a target: scene, program or multiview",
        ),
        Some(Value::String(s)) if s.is_empty() => c.add(
            &join(path, "target"),
            "missing_target",
            "a projector needs a target: scene, program or multiview",
        ),
        Some(Value::String(s)) if TARGETS.contains(&s.as_str()) => p.target = s.clone(),
        Some(Value::String(s)) => c.add(
            &join(path, "target"),
            "unknown_target",
            format!("\"{s}\" is not one of {}", TARGETS.join(", ")),
        ),
        Some(_) => c.add(&join(path, "target"), "type", "expected a string"),
    }
    p.scene = opt_string(c, m, "scene", path);
    p.display = opt_string(c, m, "display", path);
    if p.display.as_deref().is_some_and(|d| d.trim().is_empty()) {
        c.add(
            &join(path, "display"),
            "bad_display",
            "use null for the default display, or the display's id",
        );
    }
    p.fullscreen = boolean(c, m, "fullscreen", path, false);
    match m.get("window") {
        None | Some(Value::Null) => {}
        Some(w) => p.window = parse_window(c, w, &join(path, "window")),
    }
    p
}

fn parse_window(c: &mut Ctx, v: &Value, path: &str) -> Option<Window> {
    let m = object(c, v, path, &["x", "y", "width", "height"])?;
    let pos = |key: &str, c: &mut Ctx| -> Option<i32> {
        let n = int(c, m, key, path, true)?;
        if n.abs() > MAX_WINDOW_POS {
            c.add(
                &join(path, key),
                "out_of_range",
                format!("must be within ±{MAX_WINDOW_POS}"),
            );
            return None;
        }
        Some(n as i32)
    };
    let x = pos("x", c);
    let y = pos("y", c);
    let size = |key: &str, min: i64, c: &mut Ctx| -> Option<u32> {
        let n = int(c, m, key, path, true)?;
        if n < min {
            c.add(
                &join(path, key),
                "window_too_small",
                format!("the {key} must be at least {min} px"),
            );
            return None;
        }
        if n > MAX_WINDOW {
            c.add(
                &join(path, key),
                "window_too_large",
                format!("the {key} must be at most {MAX_WINDOW} px"),
            );
            return None;
        }
        Some(n as u32)
    };
    let width = size("width", MIN_WINDOW_W, c);
    let height = size("height", MIN_WINDOW_H, c);
    Some(Window {
        x: x?,
        y: y?,
        width: width?,
        height: height?,
    })
}

fn cross_checks(c: &mut Ctx, cfg: &Config) {
    if cfg.tiles.len() as u32 > MAX_TILES {
        c.add(
            "tiles",
            "too_many_tiles",
            format!("at most {MAX_TILES} tiles (a 6 x 6 grid)"),
        );
    }
    let manual = !cfg.auto_grid && cfg.columns > 0 && cfg.rows > 0;
    let mut seen = BTreeSet::new();
    for (i, t) in cfg.tiles.iter().enumerate() {
        let p = format!("tiles[{i}]");
        if !seen.insert(t.index) {
            c.add(
                &format!("{p}.index"),
                "duplicate_index",
                format!("index {} is used by an earlier tile", t.index),
            );
        }
        if manual && t.index >= cfg.columns * cfg.rows {
            c.add(
                &format!("{p}.index"),
                "index_out_of_grid",
                format!(
                    "index {} does not fit a {} x {} grid",
                    t.index, cfg.columns, cfg.rows
                ),
            );
        }
        if t.scene.as_deref().is_none_or(|s| s.trim().is_empty()) {
            c.add(
                &format!("{p}.scene"),
                "missing_source",
                "a tile needs a scene to show",
            );
        }
    }
    // One axis fixed: the other is derived and must stay within 6.
    if !cfg.auto_grid && (cfg.columns > 0) != (cfg.rows > 0) {
        let cells = crate::grid::cells_needed(&cfg.tiles);
        let (fixed, other) = if cfg.columns > 0 {
            (cfg.columns, "rows")
        } else {
            (cfg.rows, "columns")
        };
        if cells.div_ceil(fixed) > MAX_GRID {
            c.add(
                other,
                "grid_too_small",
                format!("{cells} tiles do not fit {MAX_GRID} {other}; raise the fixed axis"),
            );
        }
    }
    let mut ids = BTreeSet::new();
    for (i, p) in cfg.projectors.iter().enumerate() {
        let path = format!("projectors[{i}]");
        if !p.id.is_empty() && !ids.insert(p.id.clone()) {
            c.add(
                &format!("{path}.id"),
                "duplicate_id",
                format!("the id \"{}\" is used by an earlier projector", p.id),
            );
        }
        if p.target == "scene" && p.scene.as_deref().is_none_or(|s| s.trim().is_empty()) {
            c.add(
                &format!("{path}.scene"),
                "missing_scene",
                "a scene projector needs the scene to show",
            );
        }
    }
}
