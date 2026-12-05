//! Parsing and validation of a `ferrous.multiview/1` or `ferrous.multiview/2` document.
//!
//! The version is the document's `schema` (absent = `/1`, the pre-v2 behaviour); validation uses
//! that version's field set, so a `/1`-only client keeps working and is never silently upgraded.
//! A field that only the other version knows is reported with a version message
//! (`schema_too_old`), not a bare `unknown_field`.
//!
//! One pass reads every field with its type, range and enum check (a bad value is reported and
//! replaced by the default so the rest is still checked), then the cross-field rules run. Every
//! issue carries the path of the offending field (`tiles[2].fit`, `projectors[0].display`).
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

/// How a field that is unknown in the document's version is explained.
struct Hint {
    field: &'static str,
    code: &'static str,
    message: &'static str,
}

const TOP_V1_HINTS: &[Hint] = &[Hint {
    field: "output",
    code: "schema_too_old",
    message: "\"output\" requires ferrous.multiview/2; this document is ferrous.multiview/1",
}];

const PROJECTOR_V1_HINTS: &[Hint] = &[
    Hint {
        field: "label",
        code: "schema_too_old",
        message: "\"label\" on a projector requires ferrous.multiview/2; this document is ferrous.multiview/1",
    },
    Hint {
        field: "tiles",
        code: "schema_too_old",
        message: "\"tiles\" on a projector requires ferrous.multiview/2; this document is ferrous.multiview/1",
    },
];

const PROJECTOR_V2_HINTS: &[Hint] = &[
    Hint {
        field: "id",
        code: "unknown_field",
        message: "\"id\" is the ferrous.multiview/1 projector shape; /2 projectors are {display, fullscreen, label, tiles}",
    },
    Hint {
        field: "target",
        code: "unknown_field",
        message: "\"target\" is the ferrous.multiview/1 projector shape; /2 projectors are {display, fullscreen, label, tiles}",
    },
    Hint {
        field: "scene",
        code: "unknown_field",
        message: "\"scene\" is the ferrous.multiview/1 projector shape; /2 projectors show tiles",
    },
    Hint {
        field: "window",
        code: "unknown_field",
        message: "\"window\" is the ferrous.multiview/1 projector shape; /2 projectors are placed by display and fullscreen",
    },
];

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
    hints: &[Hint],
) -> Option<&'a Map<String, Value>> {
    let Some(m) = v.as_object() else {
        c.add(path, "type", "expected an object");
        return None;
    };
    for k in m.keys() {
        if known.contains(&k.as_str()) {
            continue;
        }
        match hints.iter().find(|h| h.field == k.as_str()) {
            Some(h) => c.add(&join(path, k), h.code, h.message),
            None => c.add(
                &join(path, k),
                "unknown_field",
                format!("unknown field \"{k}\""),
            ),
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

/// A required unsigned integer in `lo..=hi`.
fn required_uint(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    (lo, hi): (u32, u32),
) -> u32 {
    match int(c, m, key, path, true) {
        None => lo,
        Some(n) if n < i64::from(lo) || n > i64::from(hi) => {
            c.add(
                &join(path, key),
                "out_of_range",
                format!("must be between {lo} and {hi}"),
            );
            lo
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

/// Parses and checks `text` as the version its `schema` names. The returned document is
/// meaningful only when the issue list is empty.
pub fn parse(text: &str) -> (Document, Vec<Issue>) {
    parse_with(text, None)
}

/// [`parse`], plus "does this display index exist": the shell passes its display count. A `/1`
/// document names displays by string id, so the count only applies to `/2` projectors.
pub fn parse_with_displays(text: &str, displays: u32) -> (Document, Vec<Issue>) {
    parse_with(text, Some(displays))
}

fn parse_with(text: &str, displays: Option<u32>) -> (Document, Vec<Issue>) {
    let mut c = Ctx { issues: Vec::new() };
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            c.add("", "invalid_json", format!("not valid JSON: {e}"));
            return (Document::default(), c.issues);
        }
    };
    if !v.is_object() {
        c.add("", "type", "expected an object");
        return (Document::default(), c.issues);
    }

    // The version first: it decides which fields are known and what the projectors mean. A
    // missing schema is `/1`, which is what a pre-v2 client sends.
    let version = match v.get("schema") {
        None => DocumentVersion::V1,
        Some(Value::String(s)) if s == SCHEMA_V1 => DocumentVersion::V1,
        Some(Value::String(s)) if s == SCHEMA_V2 => DocumentVersion::V2,
        Some(Value::String(s)) => {
            c.add(
                "schema",
                "unsupported_schema",
                format!("\"{s}\" is not {SCHEMA_V1} or {SCHEMA_V2}"),
            );
            DocumentVersion::V1
        }
        Some(_) => {
            c.add("schema", "type", "expected a string");
            DocumentVersion::V1
        }
    };

    let (known, hints): (&[&str], &[Hint]) = match version {
        DocumentVersion::V1 => (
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
            TOP_V1_HINTS,
        ),
        DocumentVersion::V2 => (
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
                "output",
                "tiles",
                "projectors",
            ],
            &[],
        ),
    };
    let Some(m) = object(&mut c, &v, "", known, hints) else {
        return (Document::default(), c.issues);
    };

    let grid = parse_grid(&mut c, m);
    let doc = match version {
        DocumentVersion::V1 => {
            let mut projectors = Vec::new();
            match m.get("projectors") {
                None => {}
                Some(Value::Array(a)) => {
                    for (i, p) in a.iter().enumerate() {
                        projectors.push(parse_projector(&mut c, p, &format!("projectors[{i}]")));
                    }
                }
                Some(_) => c.add("projectors", "type", "expected an array"),
            }
            Document::V1 { grid, projectors }
        }
        DocumentVersion::V2 => {
            let output = parse_output(&mut c, m);
            let mut projectors = Vec::new();
            match m.get("projectors") {
                None => {}
                Some(Value::Array(a)) => {
                    for (i, p) in a.iter().enumerate() {
                        projectors.push(parse_projector_v2(&mut c, p, &format!("projectors[{i}]")));
                    }
                }
                Some(_) => c.add("projectors", "type", "expected an array"),
            }
            Document::V2 {
                grid,
                output,
                projectors,
            }
        }
    };
    cross_checks(&mut c, &doc, displays);
    (doc, c.issues)
}

#[derive(Clone, Copy, PartialEq)]
enum DocumentVersion {
    V1,
    V2,
}

fn parse_grid(c: &mut Ctx, m: &Map<String, Value>) -> Grid {
    let mut g = Grid::default();
    g.auto_grid = boolean(c, m, "auto_grid", "", g.auto_grid);
    g.columns = uint(c, m, "columns", "", 0, (0, MAX_GRID));
    g.rows = uint(c, m, "rows", "", 0, (0, MAX_GRID));
    g.gap_px = uint(c, m, "gap_px", "", g.gap_px, (0, MAX_GAP_PX));
    g.margin_px = uint(c, m, "margin_px", "", g.margin_px, (0, MAX_MARGIN_PX));
    match m.get("background") {
        None => {}
        Some(Value::String(s)) if is_color(s) => g.background = s.clone(),
        Some(Value::String(_)) => c.add("background", "bad_color", "expected #RRGGBB or #RRGGBBAA"),
        Some(_) => c.add("background", "type", "expected a string"),
    }
    if let Some(l) = m.get("labels") {
        if let Some(lm) = object(c, l, "labels", &["enabled", "position", "max_chars"], &[]) {
            g.labels.enabled = boolean(c, lm, "enabled", "labels", true);
            g.labels.position = choice(
                c,
                lm,
                "position",
                "labels",
                "bottom-left",
                &POSITIONS,
                "unknown_position",
            );
            g.labels.max_chars = uint(c, lm, "max_chars", "labels", 24, (1, MAX_LABEL_CHARS));
        }
    }
    g.safe_area = boolean(c, m, "safe_area", "", false);

    match m.get("tiles") {
        None => {}
        Some(Value::Array(a)) => {
            for (i, t) in a.iter().enumerate() {
                g.tiles.push(parse_tile(c, t, &format!("tiles[{i}]")));
            }
        }
        Some(_) => c.add("tiles", "type", "expected an array"),
    }
    g
}

fn parse_output(c: &mut Ctx, m: &Map<String, Value>) -> Output {
    let mut out = Output::default();
    match m.get("output") {
        None | Some(Value::Null) => {}
        Some(v) => {
            let Some(om) = object(
                c,
                v,
                "output",
                &["width", "height", "fps", "background"],
                &[],
            ) else {
                return out;
            };
            out.width = uint(
                c,
                om,
                "width",
                "output",
                DEFAULT_OUTPUT_W,
                (MIN_CANVAS_W, MAX_CANVAS),
            );
            out.height = uint(
                c,
                om,
                "height",
                "output",
                DEFAULT_OUTPUT_H,
                (MIN_CANVAS_H, MAX_CANVAS),
            );
            out.fps = uint(c, om, "fps", "output", DEFAULT_FPS, (MIN_FPS, MAX_FPS));
            match om.get("background") {
                None | Some(Value::Null) => {}
                Some(Value::String(s)) if is_color(s) => out.background = Some(s.clone()),
                Some(Value::String(_)) => c.add(
                    "output.background",
                    "bad_color",
                    "expected #RRGGBB, #RRGGBBAA or null",
                ),
                Some(_) => c.add("output.background", "type", "expected a string or null"),
            }
        }
    }
    out
}

fn parse_tile(c: &mut Ctx, v: &Value, path: &str) -> Tile {
    let mut t = Tile::default();
    let Some(m) = object(
        c,
        v,
        path,
        &["index", "scene", "label_override", "fit", "muted"],
        &[],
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

fn parse_projector(c: &mut Ctx, v: &Value, path: &str) -> ProjectorV1 {
    let mut p = ProjectorV1::default();
    let Some(m) = object(
        c,
        v,
        path,
        &["id", "target", "scene", "display", "fullscreen", "window"],
        PROJECTOR_V1_HINTS,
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

/// A `ferrous.multiview/2` projector: `{display, fullscreen, label, tiles}`.
fn parse_projector_v2(c: &mut Ctx, v: &Value, path: &str) -> Projector {
    let mut p = Projector::default();
    let Some(m) = object(
        c,
        v,
        path,
        &["display", "fullscreen", "label", "tiles"],
        PROJECTOR_V2_HINTS,
    ) else {
        return p;
    };
    p.display = required_uint(c, m, "display", path, (0, MAX_DISPLAY));
    p.fullscreen = boolean(c, m, "fullscreen", path, false);
    p.label = opt_string(c, m, "label", path);
    if let Some(l) = &p.label {
        if l.trim().is_empty() {
            c.add(
                &join(path, "label"),
                "bad_label",
                "use null for no label, or non-empty text",
            );
        } else if l.chars().count() > MAX_LABEL_CHARS as usize {
            c.add(
                &join(path, "label"),
                "too_long",
                format!("at most {MAX_LABEL_CHARS} characters"),
            );
        }
    }
    match m.get("tiles") {
        None | Some(Value::Null) => c.add(
            &join(path, "tiles"),
            "missing_tiles",
            "a projector shows at least one tile; use the tile indexes from tiles[]",
        ),
        Some(Value::Array(a)) => {
            for (j, t) in a.iter().enumerate() {
                let tp = format!("{path}.tiles[{j}]");
                match t.as_i64().or_else(|| t.as_u64().map(|_| i64::MAX)) {
                    Some(n) if (0..i64::from(MAX_TILES)).contains(&n) => p.tiles.push(n as u32),
                    Some(_) => c.add(
                        &tp,
                        "out_of_range",
                        format!("must be between 0 and {}", MAX_TILES - 1),
                    ),
                    None => c.add(&tp, "type", "expected an integer tile index"),
                }
            }
        }
        Some(_) => c.add(&join(path, "tiles"), "type", "expected an array"),
    }
    p
}

fn parse_window(c: &mut Ctx, v: &Value, path: &str) -> Option<Window> {
    let m = object(c, v, path, &["x", "y", "width", "height"], &[])?;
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

fn cross_checks(c: &mut Ctx, doc: &Document, displays: Option<u32>) {
    let grid = doc.grid();
    if grid.tiles.len() as u32 > MAX_TILES {
        c.add(
            "tiles",
            "too_many_tiles",
            format!("at most {MAX_TILES} tiles (a 6 x 6 grid)"),
        );
    }
    let manual = !grid.auto_grid && grid.columns > 0 && grid.rows > 0;
    let mut seen = BTreeSet::new();
    for (i, t) in grid.tiles.iter().enumerate() {
        let p = format!("tiles[{i}]");
        if !seen.insert(t.index) {
            c.add(
                &format!("{p}.index"),
                "duplicate_index",
                format!("index {} is used by an earlier tile", t.index),
            );
        }
        if manual && t.index >= grid.columns * grid.rows {
            c.add(
                &format!("{p}.index"),
                "index_out_of_grid",
                format!(
                    "index {} does not fit a {} x {} grid",
                    t.index, grid.columns, grid.rows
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
    if !grid.auto_grid && (grid.columns > 0) != (grid.rows > 0) {
        let cells = crate::grid::cells_needed(&grid.tiles);
        let (fixed, other) = if grid.columns > 0 {
            (grid.columns, "rows")
        } else {
            (grid.rows, "columns")
        };
        if cells.div_ceil(fixed) > MAX_GRID {
            c.add(
                other,
                "grid_too_small",
                format!("{cells} tiles do not fit {MAX_GRID} {other}; raise the fixed axis"),
            );
        }
    }
    match doc {
        Document::V1 { projectors, .. } => {
            let mut ids = BTreeSet::new();
            for (i, p) in projectors.iter().enumerate() {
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
        Document::V2 { projectors, .. } => {
            if projectors.len() as u32 > MAX_PROJECTORS {
                c.add(
                    "projectors",
                    "too_many_projectors",
                    format!("at most {MAX_PROJECTORS} projector windows"),
                );
            }
            let mut used_displays = BTreeSet::new();
            let tile_indexes: BTreeSet<u32> = grid.tiles.iter().map(|t| t.index).collect();
            for (i, p) in projectors.iter().enumerate() {
                let path = format!("projectors[{i}]");
                if let Some(n) = displays {
                    if p.display >= n {
                        let list = display_list(n);
                        c.add(
                            &format!("{path}.display"),
                            "display_missing",
                            format!(
                                "display {} does not exist; the {} connected display(s) are {list}",
                                p.display, n
                            ),
                        );
                    }
                }
                if !used_displays.insert(p.display) {
                    c.add(
                        &format!("{path}.display"),
                        "duplicate_display",
                        format!(
                            "display {} is already used by an earlier projector",
                            p.display
                        ),
                    );
                }
                if p.tiles.is_empty() {
                    c.add(
                        &format!("{path}.tiles"),
                        "missing_tiles",
                        "a projector shows at least one tile",
                    );
                }
                let mut shown = BTreeSet::new();
                for (j, t) in p.tiles.iter().enumerate() {
                    let tp = format!("{path}.tiles[{j}]");
                    if !shown.insert(*t) {
                        c.add(
                            &tp,
                            "duplicate_tile",
                            format!("tile {t} is already shown by this projector"),
                        );
                    }
                    if !tile_indexes.contains(t) {
                        c.add(&tp, "unknown_tile", format!("tile {t} is not in tiles[]"));
                    }
                }
            }
        }
    }
}

/// `0, 1, 2` — the display list an error and the validate result carry.
fn display_list(n: u32) -> String {
    (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
}
