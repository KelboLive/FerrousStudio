//! Chain operations on plain JSON, and the one-line row summaries. No engine, no state: a chain
//! goes in as text and the edited chain comes out as text.
//!
//! Every operation validates its result. Two things are deliberately tolerated, because the egui
//! editor stores them and the Qt panel needs them while a user is mid-edit: an *incomplete* filter
//! (a LUT with no file yet, a plugin with no id: issue code `empty`). `ferrous_filters_validate_json`
//! still reports those, so "Apply" can refuse to save them. Everything else (type, range, enum,
//! unknown setting, a second Background Removal, too many filters) is refused.

use anyhow::Context;
use serde_json::{json, Map, Value};

use crate::error::*;
use crate::table::{Kind, Media, PKind, Param, Summary, Table};
use crate::validate::{validate_chain, Issue, MAX_CHAIN_BYTES, MAX_FILTERS};

pub(crate) type Fail = (FerrousFiltersCode, String);

pub(crate) fn invalid(msg: impl Into<String>) -> Fail {
    (FERROUS_FILTERS_E_INVALID, msg.into())
}

pub(crate) fn parse_media(kind: &str) -> Result<Media, Fail> {
    Media::parse(kind).ok_or_else(|| invalid("kind must be \"video\" or \"audio\""))
}

pub(crate) fn parse_json(text: &str, what: &str) -> Result<Value, Fail> {
    if text.len() > MAX_CHAIN_BYTES {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("{what} is larger than {MAX_CHAIN_BYTES} bytes"),
        ));
    }
    serde_json::from_str(text).map_err(|e| {
        invalid(format!(
            "{what} is not valid JSON (line {}, column {})",
            e.line(),
            e.column()
        ))
    })
}

pub(crate) fn parse_chain(text: &str) -> Result<Vec<Value>, Fail> {
    match parse_json(text, "the chain")? {
        Value::Array(a) => Ok(a),
        _ => Err(invalid("the chain must be a JSON array of filters")),
    }
}

/// The real deserializer: the last line of defense behind the table.
pub(crate) fn typed_check(media: Media, chain: &Value) -> anyhow::Result<()> {
    match media {
        Media::Video => {
            serde_json::from_value::<ferrous_core::filters::VideoFilters>(chain.clone()).map(drop)
        }
        Media::Audio => {
            serde_json::from_value::<ferrous_core::filters::AudioFilters>(chain.clone()).map(drop)
        }
    }
    .context("the chain does not match ferrous-core's filter types")
}

/// Blocking issues of `chain` (everything but incomplete filters), or the first as a failure.
fn accept(table: &Table, media: Media, items: Vec<Value>) -> Result<String, Fail> {
    let chain = Value::Array(items);
    let report = validate_chain(table, media, &chain);
    if let Some(e) = report.errors.iter().find(|e| !e.is_incomplete()) {
        let at = if e.path.is_empty() {
            String::new()
        } else {
            format!("{}: ", e.path)
        };
        return Err(invalid(format!("{at}{}", e.message)));
    }
    typed_check(media, &chain).map_err(|e| invalid(format!("{e:#}")))?;
    Ok(chain.to_string())
}

fn index_check(len: usize, index: u32, what: &str) -> Result<usize, Fail> {
    let i = index as usize;
    if i < len {
        Ok(i)
    } else {
        Err((
            FERROUS_FILTERS_E_RANGE,
            format!(
                "{what} {index} is outside the chain, which has {len} {}",
                if len == 1 { "filter" } else { "filters" }
            ),
        ))
    }
}

/// Appends a filter. Missing settings take the schema default and a missing `enabled` is `true`,
/// so `{"kind":"scroll"}` is a complete request.
pub(crate) fn add(table: &Table, media: Media, chain: &str, filter: &str) -> Result<String, Fail> {
    let mut items = parse_chain(chain)?;
    let Value::Object(mut f) = parse_json(filter, "the filter")? else {
        return Err(invalid("the filter must be a JSON object"));
    };
    if let Some(kind) = f
        .get("kind")
        .and_then(Value::as_str)
        .and_then(|k| table.find(media, k))
    {
        if kind.implemented() {
            f.entry("enabled").or_insert(Value::Bool(true));
            for p in &kind.params {
                f.entry(p.id).or_insert_with(|| p.default.clone());
            }
        }
    }
    items.push(Value::Object(f));
    accept(table, media, items)
}

pub(crate) fn remove(table: &Table, media: Media, chain: &str, index: u32) -> Result<String, Fail> {
    let mut items = parse_chain(chain)?;
    let i = index_check(items.len(), index, "index")?;
    items.remove(i);
    accept(table, media, items)
}

/// Moves the filter at `from` so it ends up at index `to`. `from == to` changes nothing.
pub(crate) fn move_to(
    table: &Table,
    media: Media,
    chain: &str,
    from: u32,
    to: u32,
) -> Result<String, Fail> {
    let mut items = parse_chain(chain)?;
    let f = index_check(items.len(), from, "from index")?;
    let t = index_check(items.len(), to, "to index")?;
    let item = items.remove(f);
    items.insert(t, item);
    accept(table, media, items)
}

pub(crate) fn set_enabled(
    table: &Table,
    media: Media,
    chain: &str,
    index: u32,
    enabled: bool,
) -> Result<String, Fail> {
    let mut items = parse_chain(chain)?;
    let i = index_check(items.len(), index, "index")?;
    match items[i].as_object_mut() {
        Some(o) => {
            o.insert("enabled".into(), Value::Bool(enabled));
        }
        None => return Err(invalid(format!("[{i}]: A filter is a JSON object"))),
    }
    accept(table, media, items)
}

/// Shallow merge of `patch` into the filter at `index`. `kind` may be repeated but not changed;
/// settings the kind does not have are refused.
pub(crate) fn patch(
    table: &Table,
    media: Media,
    chain: &str,
    index: u32,
    patch: &str,
) -> Result<String, Fail> {
    let mut items = parse_chain(chain)?;
    let i = index_check(items.len(), index, "index")?;
    let Value::Object(p) = parse_json(patch, "the patch")? else {
        return Err(invalid("the patch must be a JSON object"));
    };
    let Some(target) = items[i].as_object_mut() else {
        return Err(invalid(format!("[{i}]: A filter is a JSON object")));
    };
    for (k, v) in p {
        if k == "kind" {
            if target.get("kind") != Some(&v) {
                return Err(invalid(
                    "a filter's kind cannot be changed; add a new filter instead",
                ));
            }
            continue;
        }
        target.insert(k, v);
    }
    accept(table, media, items)
}

// ---------------------------------------------------------------------------------------- rows

fn num_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn with_unit(text: String, unit: Option<&str>) -> String {
    match unit {
        None => text,
        Some(u) if u.starts_with([':', '°', '%', '/']) => format!("{text}{u}"),
        Some(u) => format!("{text} {u}"),
    }
}

fn shorten(s: &str) -> String {
    if s.chars().count() > 40 {
        let head: String = s.chars().take(39).collect();
        format!("{head}…")
    } else {
        s.to_string()
    }
}

fn file_name(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

/// One summary part, or `None` when there is nothing to say.
fn part(kind: &Kind, p: &Param, v: &Value) -> Option<String> {
    let label = p.label.to_lowercase();
    let named = label != kind.label.to_lowercase();
    let labelled = |value: String| {
        if named {
            format!("{label} {value}")
        } else {
            value
        }
    };
    match p.kind {
        PKind::Int | PKind::Float => {
            let x = v.as_f64()?;
            Some(labelled(with_unit(num_text(x), p.unit)))
        }
        PKind::Bool => Some(if v.as_bool()? {
            label
        } else {
            format!("{label} off")
        }),
        PKind::Path => {
            let s = v.as_str()?;
            Some(if s.trim().is_empty() {
                "no file chosen".to_string()
            } else {
                shorten(file_name(s))
            })
        }
        PKind::Text | PKind::Color | PKind::Enum => {
            let s = v.as_str()?;
            if s.trim().is_empty() {
                p.non_empty.then(|| "not set".to_string())
            } else {
                Some(shorten(s))
            }
        }
        PKind::Rgb => {
            let a = v.as_array()?;
            let c: Vec<u64> = a.iter().filter_map(Value::as_u64).collect();
            (c.len() == 3).then(|| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]))
        }
    }
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

fn summary_of(kind: &Kind, obj: &Map<String, Value>) -> String {
    fn get<'a>(obj: &'a Map<String, Value>, p: &'a Param) -> &'a Value {
        obj.get(p.id).unwrap_or(&p.default)
    }
    let parts: Vec<String> = match kind.summary {
        Summary::Fixed(ids) => ids
            .iter()
            .filter_map(|id| kind.param(id))
            .filter_map(|p| part(kind, p, get(obj, p)))
            .collect(),
        Summary::Changed => {
            let v: Vec<String> = kind
                .params
                .iter()
                .filter(|p| !same_value(get(obj, p), &p.default))
                .filter_map(|p| part(kind, p, get(obj, p)))
                .take(3)
                .collect();
            if v.is_empty() {
                vec!["no changes".to_string()]
            } else {
                v
            }
        }
    };
    if parts.is_empty() {
        kind.label.to_string()
    } else {
        format!("{} · {}", kind.label, parts.join(", "))
    }
}

fn issues_for(issues: &[Issue], i: usize) -> impl Iterator<Item = &Issue> {
    let prefix = format!("[{i}]");
    issues.iter().filter(move |e| {
        e.path
            .strip_prefix(&prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('['))
    })
}

/// `{"schema":"ferrous.filters.rows/1","rows":[{index,id,label,enabled,summary,incomplete,valid,
/// error}]}`: one row per filter, for the list UI. Lenient: a filter that is not valid still gets
/// a row, with `valid:false` and the first problem in `error`.
pub(crate) fn describe(table: &Table, media: Media, chain: &str) -> Result<Value, Fail> {
    let items = parse_chain(chain)?;
    if items.len() > MAX_FILTERS {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("a chain holds at most {MAX_FILTERS} filters"),
        ));
    }
    let value = Value::Array(items.clone());
    let report = validate_chain(table, media, &value);
    let mut rows = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let mine: Vec<&Issue> = issues_for(&report.errors, i).collect();
        let incomplete = mine.iter().any(|e| e.is_incomplete());
        let first_bad = mine.iter().find(|e| !e.is_incomplete());
        let obj = item.as_object();
        let kind = obj
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            .and_then(|k| table.find(media, k));
        let enabled = obj
            .and_then(|o| o.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let (id, label, summary) = match (kind, obj) {
            (Some(k), Some(o)) => (k.id.to_string(), k.label.to_string(), summary_of(k, o)),
            _ => {
                let raw = obj
                    .and_then(|o| o.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                (
                    raw.to_string(),
                    "Unknown filter".to_string(),
                    format!("Unknown filter · {}", shorten(raw)),
                )
            }
        };
        rows.push(json!({
            "index": i,
            "id": id,
            "label": label,
            "enabled": enabled,
            "summary": summary,
            "incomplete": incomplete,
            "valid": first_bad.is_none() && kind.is_some(),
            "error": first_bad.map(|e| e.message.clone()),
        }));
    }
    Ok(json!({"schema": "ferrous.filters.rows/1", "rows": rows}))
}
