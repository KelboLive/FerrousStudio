//! Validation of a filter chain against the table.
//!
//! The contract: if [`validate_chain`] reports no issues, `serde_json::from_value` into
//! `ferrous_core::filters::VideoFilters` / `AudioFilters` succeeds. The chain operations in `chain`
//! call the real deserializer once more after validation, so a table that drifted from the core
//! types is an error, never a bad chain.

use serde_json::Value;

use crate::table::{Kind, Media, PKind, Param, Status, Table};

pub(crate) const MAX_FILTERS: usize = 64;
pub(crate) const MAX_CHAIN_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    fn new(path: impl Into<String>, code: &'static str, message: impl Into<String>) -> Issue {
        Issue {
            path: path.into(),
            code,
            message: message.into(),
        }
    }

    /// Chain operations tolerate this: the filter is just not finished (no file or plugin chosen).
    pub fn is_incomplete(&self) -> bool {
        self.code == "empty"
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({"path": self.path, "code": self.code, "message": self.message})
    }
}

pub(crate) struct Report {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl Report {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "ok": self.errors.is_empty(),
            "errors": self.errors.iter().map(Issue::to_json).collect::<Vec<_>>(),
            "warnings": self.warnings.iter().map(Issue::to_json).collect::<Vec<_>>(),
        })
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn range_text(p: &Param) -> String {
    format!(
        "{} to {}{}",
        fmt_num(p.min.unwrap_or(f64::MIN)),
        fmt_num(p.max.unwrap_or(f64::MAX)),
        p.unit.map(|u| format!(" {u}")).unwrap_or_default()
    )
}

fn check_param(path: &str, p: &Param, v: &Value, out: &mut Vec<Issue>) {
    match p.kind {
        PKind::Bool => {
            if !v.is_boolean() {
                out.push(Issue::new(
                    path,
                    "type",
                    format!("{} must be true or false", p.label),
                ));
            }
        }
        PKind::Int => {
            let Some(n) = v.as_u64().filter(|n| *n <= u64::from(u32::MAX)) else {
                let code = if v.is_number() && v.as_f64().is_some_and(|f| f < 0.0) {
                    "range"
                } else {
                    "type"
                };
                out.push(Issue::new(
                    path,
                    code,
                    format!("{} must be a whole number from {}", p.label, range_text(p)),
                ));
                return;
            };
            let x = n as f64;
            if p.min.is_some_and(|m| x < m) || p.max.is_some_and(|m| x > m) {
                out.push(Issue::new(
                    path,
                    "range",
                    format!("{} must be from {}", p.label, range_text(p)),
                ));
            }
        }
        PKind::Float => {
            let Some(x) = v.as_f64().filter(|_| v.is_number()) else {
                out.push(Issue::new(
                    path,
                    "type",
                    format!("{} must be a number", p.label),
                ));
                return;
            };
            if !x.is_finite() || p.min.is_some_and(|m| x < m) || p.max.is_some_and(|m| x > m) {
                out.push(Issue::new(
                    path,
                    "range",
                    format!("{} must be from {}", p.label, range_text(p)),
                ));
            }
        }
        PKind::Text | PKind::Path | PKind::Color => {
            let Some(s) = v.as_str() else {
                out.push(Issue::new(
                    path,
                    "type",
                    format!("{} must be text", p.label),
                ));
                return;
            };
            if s.contains('\0') {
                out.push(Issue::new(
                    path,
                    "invalid",
                    format!("{} has a NUL character", p.label),
                ));
            }
            if let Some(max) = p.max_len {
                if s.chars().count() > max {
                    out.push(Issue::new(
                        path,
                        "too_long",
                        format!("{} is longer than {max} characters", p.label),
                    ));
                }
            }
            if p.non_empty && s.trim().is_empty() {
                out.push(Issue::new(path, "empty", format!("{} is not set", p.label)));
            }
            if p.kind == PKind::Color {
                let ok = s.len() == 7
                    && s.starts_with('#')
                    && s[1..].chars().all(|c| c.is_ascii_hexdigit());
                if !ok {
                    out.push(Issue::new(
                        path,
                        "format",
                        format!("{} must look like #RRGGBB", p.label),
                    ));
                }
            }
        }
        PKind::Enum => {
            if !p.options.iter().any(|(_, o)| o == v) {
                let list: Vec<String> = p.options.iter().map(|(_, o)| o.to_string()).collect();
                out.push(Issue::new(
                    path,
                    "enum",
                    format!("{} must be one of {}", p.label, list.join(", ")),
                ));
            }
        }
        PKind::Rgb => {
            let Some(a) = v.as_array().filter(|a| a.len() == 3) else {
                out.push(Issue::new(
                    path,
                    "type",
                    format!("{} must be [red, green, blue]", p.label),
                ));
                return;
            };
            for (i, c) in a.iter().enumerate() {
                match c.as_u64() {
                    Some(n) if n <= 255 => {}
                    Some(_) => out.push(Issue::new(
                        format!("{path}[{i}]"),
                        "range",
                        format!("{} values must be from 0 to 255", p.label),
                    )),
                    None => out.push(Issue::new(
                        format!("{path}[{i}]"),
                        "type",
                        format!("{} values must be whole numbers from 0 to 255", p.label),
                    )),
                }
            }
        }
    }
}

/// Checks that need more than one value or a specific kind.
fn check_special(path: &str, kind: &Kind, obj: &serde_json::Map<String, Value>, rep: &mut Report) {
    let text = |k: &str| obj.get(k).and_then(Value::as_str);
    match (kind.media, kind.id) {
        (_, "plugin") => {
            if let Some(s) = text("settings").filter(|s| !s.trim().is_empty()) {
                if !serde_json::from_str::<Value>(s).is_ok_and(|v| v.is_object()) {
                    rep.errors.push(Issue::new(
                        format!("{path}.settings"),
                        "json",
                        "Settings must be a JSON object, or empty",
                    ));
                }
            }
        }
        (Media::Audio, "vst3") => {
            if let Some(c) = text("cid").filter(|c| !c.trim().is_empty()) {
                if c.len() != 32 || !c.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    rep.errors.push(Issue::new(
                        format!("{path}.cid"),
                        "format",
                        "Class id must be 32 hex digits",
                    ));
                }
            }
        }
        (Media::Audio, "noise_gate") => {
            let n = |k: &str| obj.get(k).and_then(Value::as_f64);
            if let (Some(open), Some(close)) = (n("open_db"), n("close_db")) {
                if close > open {
                    rep.warnings.push(Issue::new(
                        format!("{path}.close_db"),
                        "order",
                        "The close threshold is above the open threshold; the engine uses the open threshold for both",
                    ));
                }
            }
        }
        _ => {}
    }
}

/// Validates `chain` (a JSON array of filters) for `media`.
pub(crate) fn validate_chain(table: &Table, media: Media, chain: &Value) -> Report {
    let mut rep = Report {
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    let Some(items) = chain.as_array() else {
        rep.errors
            .push(Issue::new("", "shape", "A filter chain is a JSON array"));
        return rep;
    };
    if items.len() > MAX_FILTERS {
        rep.errors.push(Issue::new(
            "",
            "too_many",
            format!("A chain holds at most {MAX_FILTERS} filters"),
        ));
        return rep;
    }
    let mut first_bg: Option<usize> = None;
    for (i, item) in items.iter().enumerate() {
        let path = format!("[{i}]");
        let Some(obj) = item.as_object() else {
            rep.errors
                .push(Issue::new(&path, "shape", "A filter is a JSON object"));
            continue;
        };
        let Some(kind_id) = obj.get("kind").and_then(Value::as_str) else {
            rep.errors.push(Issue::new(
                format!("{path}.kind"),
                if obj.contains_key("kind") {
                    "type"
                } else {
                    "missing"
                },
                "A filter needs a kind (text)",
            ));
            continue;
        };
        let Some(kind) = table.find(media, kind_id) else {
            rep.errors.push(Issue::new(
                format!("{path}.kind"),
                "unknown_kind",
                format!("There is no {} filter '{kind_id}'", media.name()),
            ));
            continue;
        };
        if let Status::Planned(why) = &kind.status {
            rep.errors.push(Issue::new(
                format!("{path}.kind"),
                "planned",
                format!("{} is not available yet: {why}", kind.label),
            ));
            continue;
        }
        match obj.get("enabled") {
            None => rep.errors.push(Issue::new(
                format!("{path}.enabled"),
                "missing",
                "A filter needs enabled (true or false)",
            )),
            Some(v) if !v.is_boolean() => rep.errors.push(Issue::new(
                format!("{path}.enabled"),
                "type",
                "enabled must be true or false",
            )),
            Some(_) => {}
        }
        for key in obj.keys() {
            if key != "kind" && key != "enabled" && kind.param(key).is_none() {
                rep.errors.push(Issue::new(
                    format!("{path}.{key}"),
                    "unknown_param",
                    format!("{} has no setting '{key}'", kind.label),
                ));
            }
        }
        for p in &kind.params {
            let ppath = format!("{path}.{}", p.id);
            match obj.get(p.id) {
                None if p.required => rep.errors.push(Issue::new(
                    ppath,
                    "missing",
                    format!("{} is missing", p.label),
                )),
                None => {}
                Some(v) => check_param(&ppath, p, v, &mut rep.errors),
            }
        }
        check_special(&path, kind, obj, &mut rep);
        if media == Media::Video && kind.id == "background_removal" {
            match first_bg {
                None => first_bg = Some(i),
                Some(first) => rep.errors.push(Issue::new(
                    &path,
                    "duplicate",
                    format!(
                        "Only one Background Removal filter fits in a chain (there is one at [{first}])"
                    ),
                )),
            }
        }
    }
    rep
}

/// File checks for `ferrous_filters_check_paths_json`: every path param of an enabled filter must
/// name an existing file or folder. Only this function touches the file system.
pub(crate) fn check_paths(table: &Table, media: Media, chain: &Value) -> Vec<Issue> {
    let mut out = Vec::new();
    let Some(items) = chain.as_array() else {
        return out;
    };
    for (i, item) in items.iter().enumerate() {
        let (Some(obj), Some(kind_id)) =
            (item.as_object(), item.get("kind").and_then(Value::as_str))
        else {
            continue;
        };
        let Some(kind) = table.find(media, kind_id) else {
            continue;
        };
        for p in kind.params.iter().filter(|p| p.kind == PKind::Path) {
            if let Some(s) = obj
                .get(p.id)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if !std::path::Path::new(s).exists() {
                    out.push(Issue::new(
                        format!("[{i}].{}", p.id),
                        "missing_file",
                        format!("{} was not found: {s}", p.label),
                    ));
                }
            }
        }
    }
    out
}
