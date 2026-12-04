//! Legacy `SceneCollection` JSON → the current one, with every skipped source flagged.
//!
//! Source ids are preserved (`ferrous_engine_set_collection` keeps them, and `Clone` sources refer
//! to them). An item the current types cannot represent (a source `kind` this build does not
//! have, or a malformed item) is skipped and reported, as `import_obs` reports what it cannot
//! import: never silently.

use std::collections::{BTreeMap, BTreeSet};

use ferrous_core::{SceneCollection, SceneItem, SourceConfig};
use serde_json::{json, Value};

use crate::error::*;
use crate::repair::{self, tidy, Invalid};
use crate::settings::Refused;

const MAX_REPAIRS: usize = 400;

pub struct Skipped {
    pub scene: String,
    pub scene_index: usize,
    pub item_index: usize,
    pub id: Option<u64>,
    pub name: String,
    pub kind: String,
    pub reason: String,
}

pub struct Converted {
    pub collection: SceneCollection,
    pub skipped: Vec<Skipped>,
    pub unknown: Vec<String>,
    pub defaulted: Vec<String>,
    pub invalid: Vec<String>,
    pub warnings: Vec<String>,
    pub next_id_repaired: bool,
}

fn refuse(code: FerrousMigrateCode, message: impl Into<String>) -> Refused {
    Refused {
        code,
        message: message.into(),
    }
}

fn kind_of(source: &Value) -> String {
    source
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn convert(text: &str) -> Result<Converted, Refused> {
    let mut doc: Value = serde_json::from_str(text)
        .map_err(|e| refuse(FERROUS_MIGRATE_E_CORRUPT, format!("not valid JSON: {e}")))?;
    let Some(root) = doc.as_object_mut() else {
        return Err(refuse(
            FERROUS_MIGRATE_E_CORRUPT,
            "the scene collection is not a JSON object",
        ));
    };
    if !root.get("scenes").is_some_and(Value::is_array) {
        return Err(refuse(
            FERROUS_MIGRATE_E_CORRUPT,
            "the scene collection has no \"scenes\" list",
        ));
    }
    let mut skipped: Vec<Skipped> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // Pass 1: items. Each is tried on its own against the current `SceneItem`.
    let scenes = root
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .unwrap();
    let mut keep_scene: Vec<bool> = Vec::new();
    let mut original_items: Vec<Vec<Value>> = Vec::new();
    for (si, scene) in scenes.iter_mut().enumerate() {
        let name = scene.get("name").and_then(Value::as_str).map(String::from);
        let items = scene.get("items").and_then(Value::as_array).cloned();
        match (name, items) {
            (Some(_), Some(items)) => {
                keep_scene.push(true);
                original_items.push(items);
            }
            _ => {
                keep_scene.push(false);
                original_items.push(Vec::new());
                warnings.push(format!(
                    "scenes[{si}] has no name or no items list and was skipped"
                ));
            }
        }
    }
    let mut kept: Vec<Vec<(usize, Value)>> = Vec::new();
    for (si, items) in original_items.iter().enumerate() {
        let scene_name = scenes[si]
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut row = Vec::new();
        for (ii, item) in items.iter().enumerate() {
            match serde_json::from_value::<SceneItem>(item.clone()) {
                Ok(_) => row.push((ii, item.clone())),
                Err(e) => {
                    let source = item.get("source").cloned().unwrap_or(Value::Null);
                    let kind = kind_of(&source);
                    let unsupported = serde_json::from_value::<SourceConfig>(source.clone())
                        .err()
                        .is_some_and(|e| e.to_string().contains("unknown variant"));
                    let reason = if unsupported {
                        format!("source kind \"{kind}\" is not supported by this Ferrous version")
                    } else {
                        // `serde` messages can quote values; keep only which part failed.
                        let msg = e.to_string();
                        let field = msg
                            .split('`')
                            .nth(1)
                            .map(|f| format!(" (field `{f}`)"))
                            .unwrap_or_default();
                        format!("the item is malformed{field}")
                    };
                    skipped.push(Skipped {
                        scene: scene_name.clone(),
                        scene_index: si,
                        item_index: ii,
                        id: item.get("id").and_then(Value::as_u64),
                        name: item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        kind,
                        reason,
                    });
                }
            }
        }
        kept.push(row);
    }

    // Pass 2: Clone sources whose original is gone (skipped, or never existed). Repeats until
    // stable because a clone of a skipped clone is skipped too.
    loop {
        let ids: BTreeSet<u64> = kept
            .iter()
            .flatten()
            .filter_map(|(_, v)| v.get("id").and_then(Value::as_u64))
            .collect();
        let mut changed = false;
        for (si, row) in kept.iter_mut().enumerate() {
            let scene_name = scenes[si]
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let before = row.len();
            row.retain(|(ii, v)| {
                let target = v
                    .pointer("/source/source")
                    .and_then(Value::as_u64)
                    .filter(|_| kind_of(&v["source"]) == "clone");
                match target {
                    Some(t) if !ids.contains(&t) => {
                        skipped.push(Skipped {
                            scene: scene_name.clone(),
                            scene_index: si,
                            item_index: *ii,
                            id: v.get("id").and_then(Value::as_u64),
                            name: v
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            kind: "clone".into(),
                            reason: format!(
                                "it clones source {t}, which is not in the converted collection"
                            ),
                        });
                        false
                    }
                    _ => true,
                }
            });
            changed |= row.len() != before;
        }
        if !changed {
            break;
        }
    }

    // Rebuild the document from the kept items (scene order and every other field untouched).
    let mut item_origin: Vec<(usize, Vec<usize>)> = Vec::new(); // (original scene index, original item indices)
    let mut new_scenes: Vec<Value> = Vec::new();
    for (si, scene) in scenes.iter().enumerate() {
        if !keep_scene[si] {
            continue;
        }
        let mut s = scene.clone();
        s["items"] = Value::Array(kept[si].iter().map(|(_, v)| v.clone()).collect());
        new_scenes.push(s);
        item_origin.push((si, kept[si].iter().map(|(i, _)| *i).collect()));
    }
    if new_scenes.is_empty() {
        warnings.push("the collection had no usable scene; one empty scene was added".into());
        new_scenes.push(json!({ "name": "Scene", "items": [] }));
        item_origin.push((usize::MAX, Vec::new()));
    }
    let mut cleaned = doc.clone();
    cleaned["scenes"] = Value::Array(new_scenes);

    // What `SceneCollection::load` repairs: `current` in range, the id counter past every id.
    let n = cleaned["scenes"].as_array().map_or(1, Vec::len);
    let cur = cleaned.get("current").and_then(Value::as_u64).unwrap_or(0) as usize;
    if cur >= n {
        cleaned["current"] = json!(n - 1);
        warnings.push("the live scene was out of range and was set to the last scene".into());
    }
    let max_id = cleaned["scenes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["items"].as_array().cloned().unwrap_or_default())
        .filter_map(|i| i.get("id").and_then(Value::as_u64))
        .max()
        .unwrap_or(0);
    let next = cleaned.get("next_id").and_then(Value::as_u64).unwrap_or(0);
    let repaired = next < max_id + 1;
    if repaired {
        cleaned["next_id"] = json!(max_id + 1);
    }

    let reference = cleaned.clone();
    let mut invalid_list: Vec<Invalid> = Vec::new();
    let collection: SceneCollection = repair::repair(&mut cleaned, &mut invalid_list, MAX_REPAIRS)
        .map_err(|e| refuse(FERROUS_MIGRATE_E_CORRUPT, format!("scene collection: {e}")))?;
    let _ = reference;

    // Unknown / defaulted fields, per scene and per item, reported with the file's own indices.
    let out = serde_json::to_value(&collection).unwrap_or(Value::Null);
    let mut unknown = Vec::new();
    let mut defaulted = Vec::new();
    let (mut top_unknown, mut top_default) = (Vec::new(), Vec::new());
    {
        let (mut a, mut b) = (cleaned.clone(), out.clone());
        a.as_object_mut().map(|o| o.remove("scenes"));
        b.as_object_mut().map(|o| o.remove("scenes"));
        repair::diff(&[], &a, &b, &mut top_unknown, &mut top_default);
    }
    unknown.extend(top_unknown);
    defaulted.extend(top_default);
    let out_scenes = out["scenes"].as_array().cloned().unwrap_or_default();
    let in_scenes = cleaned["scenes"].as_array().cloned().unwrap_or_default();
    for (k, (ins, outs)) in in_scenes.iter().zip(&out_scenes).enumerate() {
        let (orig_scene, orig_items) = &item_origin[k.min(item_origin.len() - 1)];
        let prefix = if *orig_scene == usize::MAX {
            format!("scenes[{k}]")
        } else {
            format!("scenes[{orig_scene}]")
        };
        let (mut a, mut b) = (ins.clone(), outs.clone());
        a.as_object_mut().map(|o| o.remove("items"));
        b.as_object_mut().map(|o| o.remove("items"));
        let (mut u, mut d) = (Vec::new(), Vec::new());
        repair::diff(&[], &a, &b, &mut u, &mut d);
        unknown.extend(u.into_iter().map(|p| format!("{prefix}.{p}")));
        defaulted.extend(d.into_iter().map(|p| format!("{prefix}.{p}")));
        let (ii, oi) = (
            ins["items"].as_array().cloned().unwrap_or_default(),
            outs["items"].as_array().cloned().unwrap_or_default(),
        );
        for (j, (iv, ov)) in ii.iter().zip(&oi).enumerate() {
            let orig = orig_items.get(j).copied().unwrap_or(j);
            let (mut u, mut d) = (Vec::new(), Vec::new());
            repair::diff(&[], iv, ov, &mut u, &mut d);
            unknown.extend(u.into_iter().map(|p| format!("{prefix}.items[{orig}].{p}")));
            defaulted.extend(d.into_iter().map(|p| format!("{prefix}.items[{orig}].{p}")));
        }
    }
    // Invalid paths from repair refer to the rebuilt document; they are reported as they are.
    let mut invalid: Vec<String> = invalid_list.into_iter().map(|i| i.path).collect();

    // Warnings about the result.
    let mut seen: BTreeMap<u64, usize> = BTreeMap::new();
    let names: BTreeSet<&str> = collection.scenes.iter().map(|s| s.name.as_str()).collect();
    for s in &collection.scenes {
        for it in &s.items {
            *seen.entry(it.id).or_default() += 1;
            if let SourceConfig::Scene { name } = &it.source {
                if !names.contains(name.as_str()) {
                    warnings.push(format!(
                        "scene \"{}\": item \"{}\" shows scene \"{name}\", which is not in this collection",
                        s.name, it.name
                    ));
                }
            }
        }
    }
    for (id, n) in &seen {
        if *n > 1 {
            warnings.push(format!(
                "source id {id} is used by {n} items; ids are kept as they are, but the engine expects them to be unique"
            ));
        }
    }
    warnings.extend(nested_cycles(&collection));

    tidy(&mut unknown);
    tidy(&mut defaulted);
    tidy(&mut invalid);
    skipped.sort_by_key(|s| (s.scene_index, s.item_index));
    Ok(Converted {
        collection,
        skipped,
        unknown,
        defaulted,
        invalid,
        warnings,
        next_id_repaired: repaired,
    })
}

/// Scenes that show themselves, directly or through other scenes (the engine tolerates them, the
/// user probably did not mean it).
fn nested_cycles(c: &SceneCollection) -> Vec<String> {
    let idx: BTreeMap<&str, usize> = c
        .scenes
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.as_str(), i))
        .collect();
    let edges: Vec<Vec<usize>> = c
        .scenes
        .iter()
        .map(|s| {
            s.items
                .iter()
                .filter_map(|i| match &i.source {
                    SourceConfig::Scene { name } => idx.get(name.as_str()).copied(),
                    _ => None,
                })
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    for (start, _first) in edges.iter().enumerate() {
        let mut stack = vec![start];
        let mut seen = BTreeSet::new();
        let mut cyc = false;
        while let Some(n) = stack.pop() {
            for &m in &edges[n] {
                if m == start {
                    cyc = true;
                }
                if seen.insert(m) {
                    stack.push(m);
                }
            }
        }
        if cyc {
            out.push(format!(
                "scene \"{}\" shows itself through nested scenes",
                c.scenes[start].name
            ));
        }
    }
    out
}

impl Converted {
    pub fn report(&self) -> Value {
        json!({
            "skipped_sources": self.skipped.iter().map(|s| json!({
                "scene": s.scene,
                "scene_index": s.scene_index,
                "item_index": s.item_index,
                "id": s.id,
                "name": s.name,
                "kind": s.kind,
                "reason": s.reason,
            })).collect::<Vec<_>>(),
            "unknown": self.unknown,
            "defaulted": self.defaulted,
            "invalid": self.invalid,
            "warnings": self.warnings,
            "next_id_repaired": self.next_id_repaired,
        })
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let scenes = self.collection.scenes.len();
        let sources: usize = self.collection.scenes.iter().map(|s| s.items.len()).sum();
        let vf: usize = self
            .collection
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .map(|i| i.video_filters.len())
            .sum();
        let af: usize = self
            .collection
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .map(|i| i.audio_filters.len())
            .sum();
        (scenes, sources, vf, af)
    }

    /// `(path, present)` of the secrets a collection holds: Ferrous Link receiver PINs.
    pub fn secrets(&self) -> Vec<(String, bool)> {
        let mut v = Vec::new();
        for (si, s) in self.collection.scenes.iter().enumerate() {
            for (ii, it) in s.items.iter().enumerate() {
                if let SourceConfig::LinkReceiver { pin, .. } = &it.source {
                    v.push((
                        format!("scenes[{si}].items[{ii}].source.pin"),
                        !pin.is_empty(),
                    ));
                }
            }
        }
        v
    }
}
