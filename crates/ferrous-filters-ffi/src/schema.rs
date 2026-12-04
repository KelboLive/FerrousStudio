//! `ferrous.filters.schema/1`: what the Qt Filters panel builds its Add menu and parameter editors
//! from.

use serde_json::{json, Value};

use crate::table::{enabled_param, Kind, PKind, Param, Status, Table};
use crate::validate::{MAX_CHAIN_BYTES, MAX_FILTERS};

pub(crate) const SCHEMA: &str = "ferrous.filters.schema/1";

/// Whole numbers print as integers, so an `int` param's range reads `1`, not `1.0`.
fn num(v: f64, int: bool) -> Value {
    if (int || v.fract() == 0.0) && v.abs() < 9e15 {
        return json!(v as i64);
    }
    serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number)
}

fn opt(v: Option<f64>, int: bool) -> Value {
    v.map_or(Value::Null, |x| num(x, int))
}

fn param_json(p: &Param) -> Value {
    let int = p.kind == PKind::Int;
    json!({
        "id": p.id,
        "label": p.label,
        "help": p.help,
        "kind": p.kind.name(),
        "min": opt(p.min, int),
        "max": opt(p.max, int),
        "step": opt(p.step, int),
        "unit": p.unit,
        "default": p.default,
        "options": p.options.iter().map(|(l, v)| json!({"label": l, "value": v})).collect::<Vec<_>>(),
        "advanced": p.advanced,
        "required": p.required,
        "non_empty": p.non_empty,
        "max_length": p.max_len,
    })
}

fn kind_json(k: &Kind) -> Value {
    json!({
        "id": k.id,
        "label": k.label,
        "media": k.media.name(),
        "category": k.category,
        "help": k.help,
        "implemented": k.implemented(),
        "params": k.params.iter().map(param_json).collect::<Vec<_>>(),
    })
}

/// The schema for `table`. `kinds` holds the implemented kinds only; the others are in `planned`.
pub(crate) fn schema_for(table: &Table) -> Value {
    let kinds: Vec<Value> = table
        .kinds
        .iter()
        .filter(|k| k.implemented())
        .map(kind_json)
        .collect();
    let planned: Vec<Value> = table
        .kinds
        .iter()
        .filter_map(|k| match k.status {
            Status::Planned(why) => Some(json!({
                "id": k.id,
                "media": k.media.name(),
                "label": k.label,
                "reason": why,
            })),
            Status::Implemented => None,
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "kinds": kinds,
        "planned": planned,
        "common": [param_json(&enabled_param())],
        "limits": {
            "max_filters_per_chain": MAX_FILTERS,
            "max_chain_bytes": MAX_CHAIN_BYTES,
            "background_removal_per_chain": 1,
        },
    })
}

pub(crate) fn schema_json() -> Value {
    schema_for(Table::get())
}
