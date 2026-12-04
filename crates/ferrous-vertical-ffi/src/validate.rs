//! Validation of a scene's vertical layout. Problems are data, each with the path of the field.

use ferrous_core::scene::{BlendMode, ScaleFilter, Scene, VerticalPlacement};
use serde_json::{json, Value};

use crate::model::*;
use crate::plan::{aabb, visibility};

pub struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
    pub source: Option<String>,
}

impl Issue {
    fn new(path: impl Into<String>, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            code,
            message: message.into(),
            source: None,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({ "path": self.path, "code": self.code, "message": self.message });
        if let Some(s) = &self.source {
            v["source"] = json!(s);
        }
        v
    }
}

pub struct Outcome {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl Outcome {
    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.errors.is_empty(),
            "errors": self.errors.iter().map(Issue::to_json).collect::<Vec<_>>(),
            "warnings": self.warnings.iter().map(Issue::to_json).collect::<Vec<_>>(),
        })
    }
}

pub fn validate(text: &str, canvas: (u32, u32)) -> Outcome {
    let mut r = Outcome {
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    if canvas.0 == 0 || canvas.1 == 0 {
        r.errors.push(Issue::new(
            "canvas",
            "canvas_zero",
            format!("the canvas is {}x{}", canvas.0, canvas.1),
        ));
    } else if !canvas_ok(canvas.0, canvas.1) {
        r.errors.push(Issue::new(
            "canvas",
            "canvas_range",
            format!(
                "{}x{} is outside {MIN_CANVAS}x{MIN_CANVAS} to {MAX_CANVAS}x{MAX_CANVAS}",
                canvas.0, canvas.1
            ),
        ));
    }
    let doc: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            r.errors
                .push(Issue::new("", "malformed_json", format!("not JSON: {e}")));
            return r;
        }
    };
    let (scene_v, env) = split(&doc);
    let (main, sizes, mode) = options(env);
    if let Some(m) = &mode {
        if Mode::parse(m).is_none() {
            r.errors.push(Issue::new(
                "mode",
                "unsupported_mode",
                format!("\"{m}\" is not one of fit, fill, stretch, centre"),
            ));
        }
    }
    let Some(obj) = scene_v.as_object() else {
        r.errors.push(Issue::new(
            "scene",
            "scene_type",
            "the scene is not a JSON object",
        ));
        return r;
    };
    // The scene without its placements, so a bad placement is reported on its own path.
    let mut without = obj.clone();
    let vertical = without.remove("vertical");
    let scene: Scene = match serde_json::from_value(Value::Object(without)) {
        Ok(s) => s,
        Err(e) => {
            r.errors.push(Issue::new(
                "scene",
                "scene_type",
                format!("does not load as a scene: {e}"),
            ));
            return r;
        }
    };
    if scene.items.len() > MAX_ITEMS {
        r.errors.push(Issue::new(
            "scene.items",
            "too_many",
            format!("more than {MAX_ITEMS} items"),
        ));
        return r;
    }
    let mut seen = std::collections::BTreeSet::new();
    for (i, it) in scene.items.iter().enumerate() {
        if !seen.insert(it.id) {
            r.errors.push(Issue::new(
                format!("scene.items[{i}].id"),
                "duplicate_item_id",
                format!("item id {} is used twice (\"{}\")", it.id, it.name),
            ));
        }
    }
    let mut good: Vec<VerticalPlacement> = Vec::new();
    if let Some(v) = vertical {
        let Some(list) = v.as_array() else {
            r.errors.push(Issue::new(
                "scene.vertical",
                "placement_type",
                "`vertical` is not an array",
            ));
            return r;
        };
        if list.len() > MAX_ITEMS {
            r.errors.push(Issue::new(
                "scene.vertical",
                "too_many",
                format!("more than {MAX_ITEMS} placements"),
            ));
            return r;
        }
        let mut placed = std::collections::BTreeSet::new();
        for (j, p) in list.iter().enumerate() {
            let base = format!("scene.vertical[{j}]");
            let before = r.errors.len();
            if let Some(t) = p.get("transform") {
                if let Some(x) = t.get("scale_filter") {
                    if serde_json::from_value::<ScaleFilter>(x.clone()).is_err() {
                        r.errors.push(Issue::new(
                            format!("{base}.transform.scale_filter"),
                            "unsupported_value",
                            format!("{x} is not a scale filter the engine knows"),
                        ));
                    }
                }
                if let Some(x) = t.get("blend") {
                    if serde_json::from_value::<BlendMode>(x.clone()).is_err() {
                        r.errors.push(Issue::new(
                            format!("{base}.transform.blend"),
                            "unsupported_value",
                            format!("{x} is not a blend mode the engine knows"),
                        ));
                    }
                }
            }
            if r.errors.len() > before {
                continue;
            }
            let typed: VerticalPlacement = match serde_json::from_value(p.clone()) {
                Ok(t) => t,
                Err(e) => {
                    r.errors.push(Issue::new(
                        base,
                        "placement_type",
                        format!("does not load as a vertical placement: {e}"),
                    ));
                    continue;
                }
            };
            if !placed.insert(typed.item_id) {
                r.errors.push(Issue::new(
                    format!("{base}.item_id"),
                    "duplicate_placement",
                    format!("two placements for item {}", typed.item_id),
                ));
                continue;
            }
            let Some(item) = scene.items.iter().find(|i| i.id == typed.item_id) else {
                r.errors.push(Issue::new(
                    format!("{base}.item_id"),
                    "unknown_item",
                    format!("item {} is not in the scene", typed.item_id),
                ));
                continue;
            };
            let t = &typed.transform;
            if t.scale_x == 0.0
                || t.scale_y == 0.0
                || !t.scale_x.is_finite()
                || !t.scale_y.is_finite()
            {
                r.errors.push(Issue::new(
                    format!("{base}.transform.scale_x"),
                    "scale",
                    format!("\"{}\" has a zero or non-finite scale", item.name),
                ));
            }
            if !t.x.is_finite()
                || !t.y.is_finite()
                || !t.rotation.is_finite()
                || !t.opacity.is_finite()
            {
                r.errors.push(Issue::new(
                    format!("{base}.transform"),
                    "non_finite",
                    format!("\"{}\" has a non-finite number", item.name),
                ));
            }
            if t.opacity.is_finite() && !(0.0..=1.0).contains(&t.opacity) {
                r.warnings.push(Issue {
                    source: Some(item.name.clone()),
                    ..Issue::new(
                        format!("{base}.transform.opacity"),
                        "opacity_range",
                        format!("\"{}\" has opacity {} (0 to 1)", item.name, t.opacity),
                    )
                });
            }
            good.push(typed);
        }
    }
    // Where everything lands (own placement, else the engine's automatic layout), for the warnings.
    if r.errors.is_empty() && canvas_ok(canvas.0, canvas.1) {
        let mut full = scene.clone();
        full.vertical = good;
        let input = Input {
            scene: full,
            main: main.unwrap_or(MAIN_DEFAULT),
            sizes,
            mode: None,
        };
        let (top, bottom) = safe_area(canvas.0, canvas.1);
        for (i, item) in input.scene.items.iter().enumerate() {
            let (t, visible) = input.scene.vertical_layout(item, canvas, input.main);
            if !visible || Role::of(&item.source) == Role::NoVideo {
                continue;
            }
            let Some((size, _)) = source_size(item, &input) else {
                continue;
            };
            if item.pending_layout.is_some() {
                continue;
            }
            let vis = visibility(&t, size, canvas);
            let warn = |code: &'static str, msg: String| Issue {
                source: Some(item.name.clone()),
                ..Issue::new(format!("scene.items[{i}]"), code, msg)
            };
            if vis.fraction <= 0.0 {
                r.warnings.push(warn(
                    "outside_canvas",
                    format!(
                        "\"{}\" is entirely outside the {}x{} canvas",
                        item.name, canvas.0, canvas.1
                    ),
                ));
                continue;
            }
            let a = aabb(&t, size);
            if top > 0 && a.bottom() <= top as f64 {
                r.warnings.push(warn(
                    "under_chrome",
                    format!(
                        "\"{}\" is entirely under the top platform chrome (top {top} px)",
                        item.name
                    ),
                ));
            } else if bottom > 0 && a.top() >= (canvas.1 - bottom) as f64 {
                r.warnings.push(warn(
                    "under_chrome",
                    format!(
                        "\"{}\" is entirely under the bottom platform chrome (bottom {bottom} px)",
                        item.name
                    ),
                ));
            }
        }
    }
    r
}
