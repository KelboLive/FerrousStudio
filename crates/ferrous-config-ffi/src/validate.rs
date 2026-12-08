//! `ferrous_config_validate_json`: checks a settings patch (or a whole settings object) before it
//! is applied.
//!
//! Layers, in order: shape and per-field rules from the schema (type, range, enum membership,
//! text limits); the typed model (`Settings` must deserialise); cross-field rules the UI can get
//! wrong. The validator never touches the file system: whether the recording folder exists is the
//! shell's question, not this function's.
//!
//! Optional context, passed as a top-level `"$context"` object that is removed before checking:
//! `{"streaming": bool, "recording": bool}` says what the user is about to do. Without it the
//! "stream key is missing" and "recording folder is empty" findings are *warnings* (a fresh
//! install legitimately has no key yet); with it they are errors.

use ferrous_core::{LinkCodec, Settings};
use serde_json::{json, Value};

use crate::schema::{
    schema, Field, Kind, Schema, ALLOWED_FPS, MAX_LIST, MAX_PATH, MAX_TEXT, TRACK_COUNT,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Default, Debug)]
pub struct Report {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl Report {
    fn err(&mut self, path: impl Into<String>, code: &'static str, message: impl Into<String>) {
        self.errors.push(Issue {
            path: path.into(),
            code,
            message: message.into(),
        });
    }
    fn warn(&mut self, path: impl Into<String>, code: &'static str, message: impl Into<String>) {
        self.warnings.push(Issue {
            path: path.into(),
            code,
            message: message.into(),
        });
    }
    fn has_error_at(&self, path: &str) -> bool {
        self.errors.iter().any(|i| i.path == path)
    }
    /// An error when `strict`, a warning otherwise.
    fn issue(
        &mut self,
        strict: bool,
        path: impl Into<String>,
        code: &'static str,
        message: impl Into<String>,
    ) {
        if strict {
            self.err(path, code, message);
        } else {
            self.warn(path, code, message);
        }
    }

    pub fn to_json(&self) -> Value {
        let list = |v: &[Issue]| {
            v.iter()
                .map(|i| json!({"path": i.path, "code": i.code, "message": i.message}))
                .collect::<Vec<_>>()
        };
        json!({
            "ok": self.errors.is_empty(),
            "errors": list(&self.errors),
            "warnings": list(&self.warnings),
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Context {
    streaming: bool,
    recording: bool,
}

/// Keys that older files carry but that are not part of the serialised form any more.
const LEGACY_ACCEPTED: &[&str] = &["ui.reduce_motion", "video.conversion"];

/// The settings schema this build writes (`ferrous_core::settings::SCHEMA_VERSION`).
const CURRENT_SCHEMA: u32 = ferrous_core::settings::SCHEMA_VERSION;

/// Validates `text`, which must be a JSON object.
pub fn validate_text(text: &str) -> Report {
    let mut r = Report::default();
    let mut value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            r.err("", "json", format!("not valid JSON: {e}"));
            return r;
        }
    };
    let Some(obj) = value.as_object_mut() else {
        r.err("", "type", "expected a JSON object");
        return r;
    };
    let mut ctx = Context::default();
    if let Some(c) = obj.remove("$context") {
        match c.as_object() {
            Some(m) => {
                for (k, v) in m {
                    match (k.as_str(), v.as_bool()) {
                        ("streaming", Some(b)) => ctx.streaming = b,
                        ("recording", Some(b)) => ctx.recording = b,
                        _ => r.err(
                            format!("$context.{k}"),
                            "context",
                            "expected {\"streaming\": bool, \"recording\": bool}",
                        ),
                    }
                }
            }
            None => r.err("$context", "context", "expected an object"),
        }
    }
    let s = schema();
    walk_object(s, &value, "", &mut r);
    // The profile's schema marker (an internal field, so `walk_object` accepted it). A profile from
    // before the current schema is fine: `ferrous-core` migrates it on its next load, including the
    // defaults the older build wrote. A profile from a **newer** build is refused here rather than
    // silently losing the fields this build does not know.
    if let Some(v) = value.get("schema_version").and_then(Value::as_u64) {
        if v > u64::from(CURRENT_SCHEMA) {
            r.err(
                "schema_version",
                "newer_version",
                format!(
                    "this profile was saved by a newer Ferrous Studio (settings schema {v}; this \
                     build writes {CURRENT_SCHEMA}). Update Ferrous Studio to use it."
                ),
            );
        }
    }
    if !r.errors.is_empty() {
        return r;
    }
    let settings: Settings = match serde_json::from_value(value.clone()) {
        Ok(s) => s,
        Err(e) => {
            locate_type_error(&value, &mut r, &e.to_string());
            return r;
        }
    };
    cross_field(&settings, &value, ctx, &mut r);
    r
}

// --------------------------------------------------------------------------- per-field rules

fn is_branch(path: &str) -> bool {
    let prefix = format!("{path}.");
    let s = schema();
    s.fields().any(|f| f.path.starts_with(&prefix))
        || crate::schema::INTERNAL
            .iter()
            .any(|(p, _)| p.starts_with(&prefix))
}

fn walk_object(s: &Schema, v: &Value, prefix: &str, r: &mut Report) {
    let Some(obj) = v.as_object() else { return };
    for (k, child) in obj {
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let Some(f) = s.find(&path) {
            check_field(f, &path, child, r);
        } else if Schema::is_internal(&path) || LEGACY_ACCEPTED.contains(&path.as_str()) {
            // No Settings control; the typed model checks its shape.
        } else if child.is_object() && is_branch(&path) {
            walk_object(s, child, &path, r);
        } else {
            r.err(path, "unknown_field", "not a setting");
        }
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

fn clean_text(s: &str) -> bool {
    !s.chars().any(|c| c.is_control())
}

fn check_range(f: &Field, path: &str, n: f64, r: &mut Report) {
    if let (Some(lo), Some(hi)) = (f.min.as_ref().and_then(num), f.max.as_ref().and_then(num)) {
        if n < lo || n > hi {
            let unit = f.unit.map(|u| format!(" {u}")).unwrap_or_default();
            r.err(
                path,
                "out_of_range",
                format!("{} must be between {lo}{unit} and {hi}{unit}", f.label),
            );
        }
    }
}

fn check_field(f: &Field, path: &str, v: &Value, r: &mut Report) {
    check_value(f, path, v, r)
}

/// Checks one value against a schema field. `path` is what errors report.
fn check_value(f: &Field, path: &str, v: &Value, r: &mut Report) {
    if v.is_null() {
        if !f.optional {
            r.err(
                path,
                "null_not_allowed",
                format!("{} cannot be empty", f.label),
            );
        }
        return;
    }
    match f.kind {
        Kind::Bool => {
            if !v.is_boolean() {
                r.err(path, "type", format!("{} must be true or false", f.label));
            }
        }
        Kind::Int => match v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)) {
            Some(n) => check_range(f, path, n as f64, r),
            None if v.is_number() => r.err(
                path,
                "not_integer",
                format!("{} must be a whole number", f.label),
            ),
            None => r.err(path, "type", format!("{} must be a number", f.label)),
        },
        Kind::Float => match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => check_range(f, path, n, r),
            None => r.err(path, "type", format!("{} must be a number", f.label)),
        },
        Kind::Text | Kind::Path | Kind::Color => match v.as_str() {
            Some(s) => {
                let max = if f.kind == Kind::Path {
                    MAX_PATH
                } else {
                    MAX_TEXT
                };
                if s.chars().count() > max {
                    r.err(
                        path,
                        "too_long",
                        format!("{} is longer than {max} characters", f.label),
                    );
                } else if !clean_text(s) {
                    r.err(
                        path,
                        "control_chars",
                        format!("{} contains control characters", f.label),
                    );
                }
            }
            None => r.err(path, "type", format!("{} must be text", f.label)),
        },
        Kind::Enum => check_enum(f, path, v, r),
        Kind::Multiselect => match v.as_u64() {
            Some(0) => r.err(
                path,
                "empty_selection",
                format!("{}: choose at least one", f.label),
            ),
            Some(mask) if mask >= (1u64 << TRACK_COUNT) => r.err(
                path,
                "out_of_range",
                format!("{}: only tracks 1 to {TRACK_COUNT} exist", f.label),
            ),
            Some(_) => {}
            None => r.err(path, "type", format!("{} must be a number mask", f.label)),
        },
        Kind::Size => check_size(f, path, v, r),
        Kind::List => check_list(f, path, v, r),
        Kind::Object => {
            if !v.is_object() {
                r.err(path, "type", format!("{} must be an object", f.label));
            }
        }
    }
}

fn check_enum(f: &Field, path: &str, v: &Value, r: &mut Report) {
    if f.options.is_empty() {
        // Options only the shell knows: devices, probed encoders, scenes.
        match v.as_str() {
            Some(s) if s.chars().count() <= MAX_TEXT && clean_text(s) => {
                if f.options_source == Some("probe.encoders") && s.trim().is_empty() {
                    r.err(path, "required", format!("{} is required", f.label));
                }
            }
            Some(_) => r.err(
                path,
                "bad_text",
                format!("{} has an invalid value", f.label),
            ),
            None => r.err(path, "type", format!("{} must be text", f.label)),
        }
        return;
    }
    if !f.options.iter().any(|(_, o)| o == v) {
        let allowed: Vec<String> = f.options.iter().map(|(_, o)| o.to_string()).collect();
        r.err(
            path,
            "not_an_option",
            format!("{} must be one of {}", f.label, allowed.join(", ")),
        );
    }
}

fn check_size(f: &Field, path: &str, v: &Value, r: &mut Report) {
    let Some([w, h]) = v
        .as_array()
        .map(|a| a.as_slice())
        .and_then(|a| <&[Value; 2]>::try_from(a).ok())
    else {
        r.err(path, "type", format!("{} must be [width, height]", f.label));
        return;
    };
    let (Some(wn), Some(hn)) = (w.as_u64(), h.as_u64()) else {
        r.err(path, "type", format!("{} must be whole numbers", f.label));
        return;
    };
    let pick = |v: &Option<Value>, i: usize| v.as_ref().and_then(|a| a.get(i)).and_then(num);
    for (i, (n, label)) in [(wn, "width"), (hn, "height")].into_iter().enumerate() {
        if let (Some(lo), Some(hi)) = (pick(&f.min, i), pick(&f.max, i)) {
            let n = n as f64;
            if n < lo || n > hi {
                r.err(
                    format!("{path}[{i}]"),
                    "out_of_range",
                    format!("{} {label} must be between {lo} and {hi}", f.label),
                );
            }
        }
    }
}

fn check_list(f: &Field, path: &str, v: &Value, r: &mut Report) {
    let Some(items) = v.as_array() else {
        r.err(path, "type", format!("{} must be a list", f.label));
        return;
    };
    if items.len() > MAX_LIST {
        r.err(
            path,
            "too_many",
            format!("{} has more than {MAX_LIST} entries", f.label),
        );
        return;
    }
    for (i, item) in items.iter().enumerate() {
        let item_path = format!("{path}[{i}]");
        match item.as_object() {
            Some(_) => check_item(&f.item, &item_path, "", item, r),
            None => r.err(item_path, "type", "expected an object"),
        }
    }
}

/// Checks one list record. `rel` is the dotted path inside the record; nested objects recurse.
fn check_item(fields: &[Field], item_path: &str, rel: &str, v: &Value, r: &mut Report) {
    let Some(obj) = v.as_object() else { return };
    for (k, child) in obj {
        let rel_path = if rel.is_empty() {
            k.clone()
        } else {
            format!("{rel}.{k}")
        };
        let path = format!("{item_path}.{rel_path}");
        if let Some(f) = fields.iter().find(|f| f.path == rel_path) {
            check_value(f, &path, child, r);
        } else if child.is_object()
            && fields
                .iter()
                .any(|f| f.path.starts_with(&format!("{rel_path}.")))
        {
            check_item(fields, item_path, &rel_path, child, r);
        } else {
            r.err(path, "unknown_field", "not a setting");
        }
    }
}

// ------------------------------------------------------------------------------ typed layer

/// Builds `{a:{b:v}}` for the dotted `path`.
fn nest(path: &[String], v: &Value) -> Value {
    path.iter().rev().fold(v.clone(), |acc, k| {
        let mut m = serde_json::Map::new();
        m.insert(k.clone(), acc);
        Value::Object(m)
    })
}

fn locate_type_error(patch: &Value, r: &mut Report, whole: &str) {
    fn walk(v: &Value, trail: &mut Vec<String>, found: &mut Vec<String>) {
        let Some(obj) = v.as_object() else { return };
        for (k, child) in obj {
            trail.push(k.clone());
            let probe = nest(trail, child);
            if serde_json::from_value::<Settings>(probe).is_err() {
                let before = found.len();
                if child.is_object() {
                    walk(child, trail, found);
                }
                if found.len() == before {
                    found.push(trail.join("."));
                }
            }
            trail.pop();
        }
    }
    let mut found = Vec::new();
    walk(patch, &mut Vec::new(), &mut found);
    if found.is_empty() {
        r.err("", "type", format!("settings are not valid: {whole}"));
    }
    for p in found {
        r.err(p, "type", "has the wrong type or an unknown value");
    }
}

// ----------------------------------------------------------------------- cross-field rules

fn parse_keys(keys: &str) -> Result<(), &'static str> {
    let t = keys.trim();
    if t.is_empty() {
        return Err("keys_required");
    }
    if t.split('+').any(|p| p.trim().is_empty()) {
        return Err("keys_malformed");
    }
    Ok(())
}

fn cross_field(s: &Settings, patch: &Value, ctx: Context, r: &mut Report) {
    let v = &s.video;

    // Frame rate.
    if !ALLOWED_FPS.contains(&v.fps) && !r.has_error_at("video.fps") {
        r.err(
            "video.fps",
            "fps_not_allowed",
            format!("frame rate must be one of {ALLOWED_FPS:?}"),
        );
    }

    // Even dimensions (4:2:0 chroma).
    let even = |path: String, n: u32, zero_ok: bool, r: &mut Report| {
        if n % 2 == 1 && !(zero_ok && n == 0) && !r.has_error_at(&path) {
            r.err(path, "odd_dimension", "must be an even number of pixels");
        }
    };
    even("video.base_width".into(), v.base_width, false, r);
    even("video.base_height".into(), v.base_height, false, r);
    even("video.output_width".into(), v.output_width, false, r);
    even("video.output_height".into(), v.output_height, false, r);
    if let Some((w, h)) = v.vertical {
        even("video.vertical[0]".into(), w, false, r);
        even("video.vertical[1]".into(), h, false, r);
    }
    if let Some((w, h)) = s.record.output_size {
        even("record.output_size[0]".into(), w, false, r);
        even("record.output_size[1]".into(), h, false, r);
    }
    for (i, d) in s.destinations.iter().enumerate() {
        even(
            format!("destinations[{i}].output_width"),
            d.output_width,
            true,
            r,
        );
        even(
            format!("destinations[{i}].output_height"),
            d.output_height,
            true,
            r,
        );
    }
    for (i, l) in s.links.iter().enumerate() {
        even(format!("links[{i}].width"), l.width, true, r);
        even(format!("links[{i}].height"), l.height, true, r);
    }

    // Derived sizes must fit the canvas they are cut from.
    let base = (v.base_width, v.base_height);
    let fits = |size: (u32, u32), canvas: (u32, u32)| size.0 <= canvas.0 && size.1 <= canvas.1;
    if !fits((v.output_width, v.output_height), base) {
        r.warn(
            "video.output_width",
            "output_larger_than_canvas",
            "the output is larger than the canvas, so it is upscaled",
        );
    }
    if let Some(size) = s.record.output_size {
        if !fits(size, base) {
            r.err(
                "record.output_size",
                "larger_than_canvas",
                "the recording size is larger than the canvas",
            );
        }
    }
    for (i, d) in s.destinations.iter().enumerate() {
        let canvas = match d.canvas {
            ferrous_core::Canvas::Main => Some(base),
            ferrous_core::Canvas::Vertical => v.vertical,
        };
        match canvas {
            None => r.warn(
                format!("destinations[{i}].canvas"),
                "vertical_canvas_off",
                "this destination uses the vertical canvas, which is off in Video",
            ),
            Some(c) => {
                if (d.output_width, d.output_height) != (0, 0)
                    && !fits((d.output_width, d.output_height), c)
                {
                    r.err(
                        format!("destinations[{i}].output_width"),
                        "larger_than_canvas",
                        "the output is larger than its canvas",
                    );
                }
            }
        }
    }
    for (i, l) in s.links.iter().enumerate() {
        if (l.width, l.height) != (0, 0) && !fits((l.width, l.height), base) {
            r.err(
                format!("links[{i}].width"),
                "larger_than_canvas",
                "the Link picture is larger than the canvas",
            );
        }
    }
    if s.replay.vertical_too && v.vertical.is_none() {
        r.warn(
            "replay.vertical_too",
            "vertical_canvas_off",
            "needs the vertical canvas in Video",
        );
    }
    if s.record.vertical_too && v.vertical.is_none() {
        r.warn(
            "record.vertical_too",
            "vertical_canvas_off",
            "needs the vertical canvas in Video",
        );
    }
    // A vertical primary output with no vertical canvas cannot start: the engine refuses the start
    // with this same sentence, so the validator says it before the user gets there. A warning, not
    // an error: the shell may still be mid-edit (the canvas is one click away).
    if s.output == ferrous_core::OutputMode::Vertical && v.vertical.is_none() {
        r.warn(
            "output",
            "vertical_canvas_off",
            "a vertical output needs the vertical canvas: turn on the vertical canvas in \
             Settings > Video",
        );
    }

    // Audio tracks.
    let tracks = TRACK_COUNT as usize;
    if s.stream.audio_track >= tracks && !r.has_error_at("stream.audio_track") {
        r.err(
            "stream.audio_track",
            "track_out_of_range",
            format!("only tracks 1 to {tracks} exist"),
        );
    }
    for (i, d) in s.destinations.iter().enumerate() {
        let p = format!("destinations[{i}].audio_track");
        if d.audio_track >= tracks && !r.has_error_at(&p) {
            r.err(
                p,
                "track_out_of_range",
                format!("only tracks 1 to {tracks} exist"),
            );
        }
    }
    for (i, l) in s.links.iter().enumerate() {
        let p = format!("links[{i}].audio_track");
        if l.audio_track >= tracks && !r.has_error_at(&p) {
            r.err(
                p,
                "track_out_of_range",
                format!("only tracks 1 to {tracks} exist"),
            );
        }
    }

    // Recording encoder choice.
    if s.record.same_as_stream {
        let given = patch.pointer("/record/encoder");
        let stream_enc = serde_json::to_value(&s.stream.encoder).ok();
        if let (Some(g), Some(se)) = (given, stream_enc) {
            if *g != se {
                r.warn(
                    "record.encoder",
                    "ignored_when_same_as_stream",
                    "the recording encoder is ignored while 'use the streaming encoder' is on",
                );
            }
        }
    }

    // Streaming.
    let strict = ctx.streaming;
    let main_on = !s.stream.server.trim().is_empty();
    if main_on && s.stream.key.trim().is_empty() {
        r.issue(
            strict,
            "stream.key",
            "key_required",
            "a stream key is needed to go live",
        );
    }
    if main_on && !s.stream.server.contains("://") {
        r.err(
            "stream.server",
            "server_scheme",
            "the server must be a URL such as rtmp://host/app",
        );
    }
    let mut any_destination = main_on;
    for (i, d) in s.destinations.iter().enumerate() {
        if !d.server.trim().is_empty() && !d.server.contains("://") {
            r.err(
                format!("destinations[{i}].server"),
                "server_scheme",
                "the server must be a URL such as rtmp://host/app",
            );
        }
        if d.enabled && (!d.server.trim().is_empty() || d.ask_each_time) {
            any_destination = true;
        }
        if d.enabled && !d.ask_each_time && !d.server.trim().is_empty() && d.key.trim().is_empty() {
            r.issue(
                strict,
                format!("destinations[{i}].key"),
                "key_required",
                "a stream key is needed to go live",
            );
        }
    }
    if ctx.streaming && !any_destination {
        r.err(
            "stream.server",
            "no_destination",
            "no server is set and no destination is enabled",
        );
    }

    // Recording.
    if s.record.folder.as_os_str().is_empty() || s.record.folder.to_string_lossy().trim().is_empty()
    {
        r.issue(
            ctx.recording,
            "record.folder",
            "folder_required",
            "choose a folder for recordings",
        );
    }

    // Remote control.
    if s.remote.enabled && s.remote.allow_network && s.remote.password.is_empty() {
        r.err(
            "remote.password",
            "password_required",
            "set a password before letting other PCs connect",
        );
    }

    // Link outputs.
    let mut seen = std::collections::HashSet::new();
    for (i, l) in s.links.iter().enumerate() {
        if l.name.trim().is_empty() {
            r.err(
                format!("links[{i}].name"),
                "name_required",
                "give the output a name",
            );
        } else if !seen.insert(l.name.trim().to_lowercase()) {
            r.err(
                format!("links[{i}].name"),
                "duplicate_name",
                "another Link output has this name",
            );
        }
        match &l.codec {
            LinkCodec::Jpeg { quality, .. } if !(30..=100).contains(quality) => r.err(
                format!("links[{i}].codec.quality"),
                "out_of_range",
                "JPEG quality must be between 30 and 100",
            ),
            LinkCodec::Hardware {
                encoder,
                bitrate_kbps,
                preset,
            } => {
                if encoder.trim().is_empty() {
                    r.err(
                        format!("links[{i}].codec.encoder"),
                        "required",
                        "choose an encoder",
                    );
                }
                if !(1000..=200_000).contains(bitrate_kbps) {
                    r.err(
                        format!("links[{i}].codec.bitrate_kbps"),
                        "out_of_range",
                        "bitrate must be between 1000 and 200000 kbps",
                    );
                }
                if !(1..=7).contains(preset) {
                    r.err(
                        format!("links[{i}].codec.preset"),
                        "out_of_range",
                        "preset must be between 1 and 7",
                    );
                }
            }
            _ => {}
        }
    }

    // Hotkeys.
    let mut keys_seen = std::collections::HashSet::new();
    for (i, h) in s.hotkeys.iter().enumerate() {
        let path = format!("hotkeys[{i}].keys");
        match parse_keys(&h.keys) {
            Err(code) => r.err(path, code, "enter a key combination such as Ctrl+Shift+R"),
            Ok(()) => {
                let norm = h
                    .keys
                    .split('+')
                    .map(|p| p.trim().to_lowercase())
                    .collect::<Vec<_>>()
                    .join("+");
                if !keys_seen.insert(norm) {
                    r.err(
                        path,
                        "duplicate_keys",
                        "another hotkey uses this combination",
                    );
                }
            }
        }
        use ferrous_core::HotkeyAction as A;
        match &h.action {
            A::SwitchScene { scene } if scene.trim().is_empty() => r.err(
                format!("hotkeys[{i}].scene"),
                "scene_required",
                "choose a scene",
            ),
            A::ToggleSourceVisibility { scene, source } => {
                if scene.trim().is_empty() {
                    r.err(
                        format!("hotkeys[{i}].scene"),
                        "scene_required",
                        "choose a scene",
                    );
                }
                if source.trim().is_empty() {
                    r.err(
                        format!("hotkeys[{i}].source"),
                        "source_required",
                        "choose a source",
                    );
                }
            }
            A::ToggleMute { channel } if channel.trim().is_empty() => r.err(
                format!("hotkeys[{i}].channel"),
                "channel_required",
                "choose a mixer channel",
            ),
            _ => {}
        }
    }
}
