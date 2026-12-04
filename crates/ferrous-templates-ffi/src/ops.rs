//! Applying a template to a collection, and merging two collections.
//!
//! Both are pure functions of their JSON inputs. Ids are local to a collection and names are shared:
//! every source gets a fresh id above anything the target uses, and every nested `Scene { name }`
//! is rewritten by name to the name the scene ends up with.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::error::*;
use crate::model::*;
use crate::template::{collection_scenes, item_external, validate};

type Fail = (FerrousTemplatesCode, String);

fn bad(msg: impl Into<String>) -> Fail {
    (FERROUS_TEMPLATES_E_INVALID, msg.into())
}

/// Options shared by apply and merge.
pub(crate) struct Options {
    pub scene_name: Option<String>,
    pub derive_name: bool,
    pub make_current: bool,
    pub supported: Option<Vec<String>>,
    pub skip_conflicts: bool,
}

pub(crate) fn parse_options(text: &str, merge: bool) -> Result<Options, Fail> {
    let value: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).map_err(|e| bad(format!("options are not valid JSON: {e}")))?
    };
    let Some(o) = value.as_object() else {
        return Err(bad("options must be a JSON object"));
    };
    let flag = |key: &str, default: bool| -> Result<bool, Fail> {
        match o.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(bad(format!("option `{key}` must be true or false"))),
        }
    };
    let scene_name = match o.get("scene_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() || s.chars().count() > SCENE_NAME_MAX || has_control(s) {
                return Err(bad(
                    "option `scene_name` must be 1 to 256 characters without control characters",
                ));
            }
            Some(s.to_string())
        }
        Some(_) => return Err(bad("option `scene_name` must be text")),
    };
    let supported = match o.get("supported_kinds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(list)) => {
            let mut v = Vec::new();
            for k in list {
                v.push(
                    k.as_str()
                        .ok_or_else(|| bad("`supported_kinds` holds source kind names"))?
                        .to_string(),
                );
            }
            Some(v)
        }
        Some(_) => return Err(bad("option `supported_kinds` must be a list of text")),
    };
    let skip_conflicts = if merge {
        match o.get("conflict").and_then(Value::as_str) {
            None | Some("rename") => false,
            Some("skip") => true,
            Some(other) => {
                return Err(bad(format!(
                    "option `conflict` is \"rename\" or \"skip\", not \"{other}\""
                )))
            }
        }
    } else {
        false
    };
    Ok(Options {
        scene_name,
        derive_name: flag("derive_name", true)?,
        make_current: flag("make_current", false)?,
        supported,
        skip_conflicts,
    })
}

/// The first id a new source may take: above every id in the collection and its own counter.
fn first_free_id(collection: &Value) -> Result<u64, Fail> {
    let mut max = collection
        .get("next_id")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    for s in collection_scenes(collection)? {
        for item in items_of(s) {
            if let Some(id) = id_of(item) {
                max = max.max(id.checked_add(1).ok_or_else(|| {
                    (
                        FERROUS_TEMPLATES_E_MALFORMED,
                        "an id is u64::MAX".to_string(),
                    )
                })?);
            }
        }
    }
    Ok(max.max(1))
}

fn taken_names(collection: &Value) -> Result<BTreeSet<String>, Fail> {
    Ok(collection_scenes(collection)?
        .iter()
        .filter_map(|s| scene_name(s).map(str::to_lowercase))
        .collect())
}

/// One scene on its way into the target: `(scene, source name)`.
struct Incoming<'a> {
    scene: &'a Value,
    /// Name in the document it came from (the key of nested references).
    from: String,
    /// Name it will have.
    to: String,
}

struct Built {
    scenes: Vec<Value>,
    remapped: Vec<Value>,
    missing: BTreeSet<String>,
    skipped: Vec<Value>,
    warnings: Vec<Value>,
    next: u64,
}

/// Builds the new scenes: decides what is skipped, allocates ids from `next` in file order and
/// rewrites ids and nested scene names. Everything else in an item is copied as it is.
fn build_scenes(
    incoming: &[Incoming<'_>],
    name_map: &BTreeMap<String, String>,
    supported: &BTreeSet<String>,
    mut next: u64,
    scene_names_in_source: &BTreeSet<String>,
) -> Result<Built, Fail> {
    // 1. What is skipped: unsupported kinds, then clones whose original went.
    let mut skip_reason: BTreeMap<u64, &'static str> = BTreeMap::new();
    let mut missing = BTreeSet::new();
    let mut all_ids: BTreeSet<u64> = BTreeSet::new();
    let mut warnings = Vec::new();
    for inc in incoming {
        for item in items_of(inc.scene) {
            let id = id_of(item).unwrap_or(0);
            if !all_ids.insert(id) {
                warnings.push(note(
                    "duplicate_id",
                    format!("id {id} is used twice in the source; clones follow the first"),
                ));
            }
            let kind = kind_of(item).unwrap_or("");
            if !supported.contains(kind) {
                skip_reason.entry(id).or_insert("unsupported_kind");
                missing.insert(kind.to_string());
            }
        }
    }
    loop {
        let mut changed = false;
        for inc in incoming {
            for item in items_of(inc.scene) {
                let id = id_of(item).unwrap_or(0);
                if skip_reason.contains_key(&id) || kind_of(item) != Some("clone") {
                    continue;
                }
                let target = item["source"].get("source").and_then(Value::as_u64);
                let ok =
                    target.is_some_and(|t| all_ids.contains(&t) && !skip_reason.contains_key(&t));
                if !ok {
                    skip_reason.insert(id, "clone_original_unavailable");
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 2. New ids.
    let mut id_map: BTreeMap<u64, u64> = BTreeMap::new();
    for inc in incoming {
        for item in items_of(inc.scene) {
            let id = id_of(item).unwrap_or(0);
            if skip_reason.contains_key(&id) || id_map.contains_key(&id) {
                continue;
            }
            id_map.insert(id, next);
            next = next.checked_add(1).ok_or_else(|| {
                (
                    FERROUS_TEMPLATES_E_TOO_LARGE,
                    "the id counter overflowed".to_string(),
                )
            })?;
        }
    }

    // 3. Rewrite.
    let mut scenes = Vec::new();
    let mut remapped = Vec::new();
    let mut skipped = Vec::new();
    for inc in incoming {
        let mut kept_old: BTreeSet<u64> = BTreeSet::new();
        let mut items = Vec::new();
        for item in items_of(inc.scene) {
            let id = id_of(item).unwrap_or(0);
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let kind = kind_of(item).unwrap_or("").to_string();
            if let Some(reason) = skip_reason.get(&id) {
                skipped
                    .push(json!({ "scene": inc.to, "item": name, "kind": kind, "reason": reason }));
                warnings.push(note(
                    reason,
                    match *reason {
                        "unsupported_kind" => format!(
                            "\"{name}\" ({kind}) was skipped: this build has no \"{kind}\" source."
                        ),
                        _ => format!(
                            "\"{name}\" was skipped: the source it clones is not available."
                        ),
                    },
                ));
                continue;
            }
            let new_id = id_map[&id];
            let mut it = item.clone();
            it["id"] = json!(new_id);
            match kind.as_str() {
                "scene" => {
                    let old = item["source"]
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match name_map.get(old) {
                        Some(new) => it["source"]["name"] = Value::String(new.clone()),
                        None if !scene_names_in_source.contains(old) => warnings.push(note(
                            "dangling_scene_ref",
                            format!("\"{name}\" nests \"{old}\", which is not in the source; the name was kept."),
                        )),
                        None => {}
                    }
                }
                "clone" => {
                    let target = item["source"]["source"].as_u64().unwrap_or(0);
                    it["source"]["source"] = json!(id_map[&target]);
                }
                _ => {}
            }
            for (field, value, ekind) in item_external(&it) {
                let (code, what) = match ekind {
                    "file" => ("external_file", "a file path"),
                    "device" => (
                        "external_device",
                        "a device or monitor of the original machine",
                    ),
                    _ => ("external_address", "a network address"),
                };
                warnings.push(note(
                    code,
                    format!(
                        "\"{name}\" ({field}) holds {what}: {value}. Check it on this machine."
                    ),
                ));
            }
            remapped.push(json!({ "scene": inc.to, "name": name, "from": id, "to": new_id }));
            kept_old.insert(id);
            items.push(it);
        }
        let mut scene = inc.scene.clone();
        scene["name"] = Value::String(inc.to.clone());
        scene["items"] = Value::Array(items);
        if let Some(list) = inc.scene.get("vertical").and_then(Value::as_array) {
            let mapped: Vec<Value> = list
                .iter()
                .filter_map(|p| {
                    let id = p.get("item_id")?.as_u64()?;
                    if !kept_old.contains(&id) {
                        return None;
                    }
                    let mut p = p.clone();
                    p["item_id"] = json!(id_map[&id]);
                    Some(p)
                })
                .collect();
            if mapped.is_empty() {
                scene.as_object_mut().map(|o| o.remove("vertical"));
            } else {
                scene["vertical"] = Value::Array(mapped);
            }
        }
        scenes.push(scene);
    }
    Ok(Built {
        scenes,
        remapped,
        missing,
        skipped,
        warnings,
        next,
    })
}

fn finish(mut collection: Value, built: &Built) -> Value {
    if let Some(arr) = collection.get_mut("scenes").and_then(Value::as_array_mut) {
        arr.extend(built.scenes.iter().cloned());
    }
    collection["next_id"] = json!(built.next);
    // Keep `current` in range, as the core loader does.
    let len = collection["scenes"].as_array().map_or(0, Vec::len);
    if let Some(cur) = collection.get("current").and_then(Value::as_u64) {
        if len > 0 && cur as usize >= len {
            collection["current"] = json!(len - 1);
        }
    }
    collection
}

// ---- apply --------------------------------------------------------------------------------------

pub(crate) fn apply(collection: &Value, template: &Value, opts: &Options) -> Result<Value, Fail> {
    let report = validate(template);
    if let Some(first) = report.errors.first() {
        return Err((
            FERROUS_TEMPLATES_E_VALIDATION,
            format!("{}: {} ({})", first.path, first.message, first.code),
        ));
    }
    let existing = collection_scenes(collection)?.len();
    let mut taken = taken_names(collection)?;
    let mut t_scenes: Vec<&Value> = vec![&template["scene"]];
    if let Some(list) = template.get("nested_scenes").and_then(Value::as_array) {
        t_scenes.extend(list.iter());
    }

    let mut name_map: BTreeMap<String, String> = BTreeMap::new();
    let mut incoming = Vec::new();
    let mut renamed = Vec::new();
    for (i, s) in t_scenes.iter().enumerate() {
        let original = scene_name(s).unwrap_or("").to_string();
        let requested = if i == 0 {
            opts.scene_name.clone().unwrap_or_else(|| original.clone())
        } else {
            original.clone()
        };
        let final_name = if taken.contains(&requested.to_lowercase()) {
            if !opts.derive_name {
                return Err((
                    FERROUS_TEMPLATES_E_CONFLICT,
                    format!("a scene named \"{requested}\" already exists and derive_name is off"),
                ));
            }
            unique_name(&requested, &taken)
        } else {
            requested.clone()
        };
        taken.insert(final_name.to_lowercase());
        if final_name != original {
            renamed.push(json!({
                "from": original,
                "to": final_name,
                "reason": if requested != original && final_name == requested { "requested" } else { "collision" },
            }));
        }
        name_map.insert(original.clone(), final_name.clone());
        incoming.push(Incoming {
            scene: s,
            from: original,
            to: final_name,
        });
    }
    let source_names: BTreeSet<String> = incoming.iter().map(|i| i.from.clone()).collect();
    let supported = supported_set(opts.supported.as_ref());
    let next = first_free_id(collection)?;
    let built = build_scenes(&incoming, &name_map, &supported, next, &source_names)?;

    let mut out = finish(collection.clone(), &built);
    if opts.make_current {
        out["current"] = json!(existing);
    }
    Ok(json!({
        "collection": out,
        "report": {
            "scene_index": existing,
            "scene_name": incoming[0].to,
            "scenes_added": built.scenes.len(),
            "remapped_sources": built.remapped,
            "renamed": renamed,
            "missing_kinds": built.missing.iter().cloned().collect::<Vec<_>>(),
            "skipped": built.skipped,
            "warnings": built.warnings,
        },
    }))
}

// ---- merge --------------------------------------------------------------------------------------

pub(crate) fn merge(target: &Value, source: &Value, opts: &Options) -> Result<Value, Fail> {
    let src_scenes = collection_scenes(source)?;
    let existing = collection_scenes(target)?.len();
    let mut taken = taken_names(target)?;
    let source_names: BTreeSet<String> = src_scenes
        .iter()
        .filter_map(|s| scene_name(s).map(str::to_string))
        .collect();

    let mut name_map: BTreeMap<String, String> = BTreeMap::new();
    let mut incoming = Vec::new();
    let mut merged = Vec::new();
    let mut renamed = Vec::new();
    let mut skipped_scenes = Vec::new();
    for s in src_scenes {
        let original = scene_name(s).unwrap_or("").to_string();
        let clash = taken.contains(&original.to_lowercase());
        if clash && opts.skip_conflicts {
            skipped_scenes.push(json!({ "scene": original, "reason": "name_exists" }));
            continue;
        }
        let final_name = if clash {
            unique_name(&original, &taken)
        } else {
            original.clone()
        };
        taken.insert(final_name.to_lowercase());
        if final_name != original {
            renamed.push(json!({ "from": original, "to": final_name, "reason": "collision" }));
        }
        merged.push(
            json!({ "from": original, "to": final_name, "index": existing + incoming.len() }),
        );
        name_map
            .entry(original.clone())
            .or_insert_with(|| final_name.clone());
        incoming.push(Incoming {
            scene: s,
            from: original,
            to: final_name,
        });
    }
    let supported = supported_set(opts.supported.as_ref());
    let next = first_free_id(target)?;
    // Items of skipped scenes are not in `incoming`, so clones of them are reported and dropped.
    let built = build_scenes(&incoming, &name_map, &supported, next, &source_names)?;
    let out = finish(target.clone(), &built);
    let current = out.get("current").and_then(Value::as_u64).unwrap_or(0);
    let current_scene = out["scenes"]
        .get(current as usize)
        .and_then(scene_name)
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "collection": out,
        "report": {
            "policy": if opts.skip_conflicts { "skip" } else { "rename" },
            "scenes_added": built.scenes.len(),
            "merged": merged,
            "skipped_scenes": skipped_scenes,
            "renamed": renamed,
            "remapped_sources": built.remapped,
            "missing_kinds": built.missing.iter().cloned().collect::<Vec<_>>(),
            "skipped": built.skipped,
            "current": current,
            "current_scene": current_scene,
            "warnings": built.warnings,
        },
    }))
}
