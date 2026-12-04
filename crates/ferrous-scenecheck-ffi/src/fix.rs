//! The repairs. Only findings the caller names are touched, and only through the seven edits below.
//! No edit reads or writes an `id`, a filter, a vertical placement or any source setting.

use std::collections::{HashMap, HashSet};

use ferrous_core::scene::SourceConfig;
use serde_json::{json, Value};

use crate::check::{check, Options, Plan};

pub struct Outcome {
    pub collection: Value,
    pub applied: Vec<Value>,
    pub skipped: Vec<Value>,
}

/// What a source kind is called when a name has to be made up: the label the app shows, or, for a
/// kind this build does not know, the tag as words (`obs_plugin` becomes `Obs plugin`).
fn kind_name(source: Option<&Value>) -> String {
    let Some(source) = source else {
        return "Source".into();
    };
    if let Ok(cfg) = serde_json::from_value::<SourceConfig>(source.clone()) {
        return cfg.kind_label().to_string();
    }
    match source.get("kind").and_then(Value::as_str) {
        Some(tag) if !tag.is_empty() => {
            let words = tag.replace('_', " ");
            let mut chars = words.chars();
            chars
                .next()
                .map(|f| f.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
        _ => "Source".into(),
    }
}

fn item_mut(c: &mut Value, scene: usize, item: usize) -> Option<&mut Value> {
    c.get_mut("scenes")?
        .get_mut(scene)?
        .get_mut("items")?
        .get_mut(item)
}

/// Applies the repairs for `ids`, in the order given. Everything the caller did not name is left
/// byte for byte as it was (as JSON values: key order and spacing are not preserved).
pub fn fix(mut c: Value, ids: &[String], o: &Options) -> Outcome {
    let report = check(&c, o, usize::MAX);
    let by_id: HashMap<&str, usize> = report
        .findings
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id.as_str(), i))
        .collect();

    let mut skipped = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    // (request order, finding index)
    let mut todo: Vec<(usize, usize)> = Vec::new();
    for (order, id) in ids.iter().enumerate() {
        let skip = |reason: &str| json!({ "id": id, "reason": reason });
        if !seen.insert(id.as_str()) {
            skipped.push(skip("named more than once"));
            continue;
        }
        match by_id.get(id.as_str()) {
            None => skipped.push(skip(
                "no finding with this id in the collection (already fixed, or it was never reported)",
            )),
            Some(&fi) if report.findings[fi].plan.is_none() => {
                skipped.push(skip("this finding has no automatic repair"))
            }
            Some(&fi) => todo.push((order, fi)),
        }
    }

    let mut applied: Vec<(usize, Value)> = Vec::new();
    let mut removals: Vec<(usize, usize, usize, usize)> = Vec::new(); // order, scene, item, finding

    let mut scene_names: HashSet<String> = c
        .get("scenes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    for (order, fi) in todo {
        let f = &report.findings[fi];
        let plan = f.plan.clone().expect("checked above");
        let kind = f.fix.as_ref().map(|(k, _)| *k).unwrap_or("");
        let mut done = |detail: String| {
            applied.push((
                order,
                json!({ "id": f.id, "kind": kind, "path": f.path, "detail": detail }),
            ));
        };
        match plan {
            Plan::RenameScene { scene } => {
                let Some(node) = c.get_mut("scenes").and_then(|s| s.get_mut(scene)) else {
                    continue;
                };
                let old = node
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut n = 2;
                let new = loop {
                    let candidate = format!("{old} ({n})");
                    if !scene_names.contains(&candidate) {
                        break candidate;
                    }
                    n += 1;
                };
                node["name"] = json!(new);
                scene_names.insert(new.clone());
                done(format!("scene renamed from \"{old}\" to \"{new}\""));
            }
            Plan::FillName { scene, item } => {
                let Some(it) = item_mut(&mut c, scene, item) else {
                    continue;
                };
                let name = kind_name(it.get("source"));
                it["name"] = json!(name);
                done(format!("source named \"{name}\""));
            }
            Plan::ClampTracks { scene, item } => {
                let Some(it) = item_mut(&mut c, scene, item) else {
                    continue;
                };
                let old = it["audio_tracks"].clone();
                let new = old
                    .as_u64()
                    .map(|v| v & 63)
                    .filter(|v| *v != 0)
                    .unwrap_or(1);
                it["audio_tracks"] = json!(new);
                done(format!("audio_tracks {old} became {new}"));
            }
            Plan::ClampMonitor { scene, item } => {
                let Some(it) = item_mut(&mut c, scene, item) else {
                    continue;
                };
                let old = it["audio_monitor"].clone();
                let new = old.as_u64().map(|v| v.min(2)).unwrap_or(0);
                it["audio_monitor"] = json!(new);
                done(format!("audio_monitor {old} became {new}"));
            }
            Plan::ResetField {
                scene,
                item,
                field,
                value,
            } => {
                let Some(it) = item_mut(&mut c, scene, item) else {
                    continue;
                };
                let old = it["transform"][field].clone();
                it["transform"][field] = json!(value);
                done(format!("transform {field} {old} became {value}"));
            }
            Plan::ClampCurrent => {
                let old = c.get("current").cloned().unwrap_or(Value::Null);
                c["current"] = json!(0);
                done(format!("current scene {old} became 0"));
            }
            Plan::RemoveItem { scene, item } => removals.push((order, scene, item, fi)),
        }
    }

    // Removals last, highest index first, so an earlier removal cannot shift a later one.
    removals.sort_by_key(|r| std::cmp::Reverse((r.1, r.2)));
    for (order, scene, item, fi) in removals {
        let f = &report.findings[fi];
        let Some(list) = c
            .get_mut("scenes")
            .and_then(|s| s.get_mut(scene))
            .and_then(|s| s.get_mut("items"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        if item >= list.len() {
            continue;
        }
        let removed = list.remove(item);
        let name = removed.get("name").and_then(Value::as_str).unwrap_or("");
        let id = removed.get("id").cloned().unwrap_or(Value::Null);
        applied.push((
            order,
            json!({
                "id": f.id, "kind": "remove_item", "path": f.path,
                "detail": format!("removed source \"{name}\" (id {id})"),
            }),
        ));
    }

    applied.sort_by_key(|(order, _)| *order);
    Outcome {
        collection: c,
        applied: applied.into_iter().map(|(_, v)| v).collect(),
        skipped,
    }
}
