//! Flattens an import into what the wizard shows.
//!
//! `ferrous_core::import_obs::ImportReport` has counts and a list of free-text notes. The wizard
//! needs more: one row per OBS scene item saying what it became, and every note with a reason. The
//! rows are derived here from the OBS file and the imported collection, without changing the
//! importer.
//!
//! Row status:
//! - `mapped`: a native Ferrous source (display capture, image, text, browser, nested scene, ...).
//! - `unsupported`: Ferrous has no native source for it. Every such row carries a `reason`.
//!   `bridged: true` means the item is still in the collection as an OBS plugin source (it keeps its
//!   OBS source id and settings and runs on OBS Studio's libobs, so OBS Studio, and the plugin when
//!   it is not an OBS built-in, must stay installed). `bridged: false` means the item is not in the
//!   collection at all (its source is missing from the OBS file).
//!
//! Filters, transitions and global audio devices the importer left out are listed under `skipped`
//! with the reason, so nothing is dropped silently.

use std::collections::{HashMap, HashSet};

use ferrous_core::import_obs::{ImportReport, SourceNames};
use ferrous_core::{SceneCollection, SourceConfig};
use serde_json::{json, Map, Value};

pub(crate) const SCHEMA: &str = "ferrous.obsimport/1";

/// OBS built-in sources that have no native Ferrous source; they run through the bridge.
const OBS_BUILTINS: &[&str] = &[
    "wasapi_input_capture",
    "wasapi_output_capture",
    "slideshow",
    "slideshow_v2",
    "vlc_source",
    "xshm_input",
    "xcomposite_input",
    "v4l2_input",
    "pulse_input_capture",
    "pulse_output_capture",
    "alsa_input_capture",
    "coreaudio_input_capture",
    "coreaudio_output_capture",
    "display_capture",
    "av_capture_input",
    "openvr_capture",
    "scene_switcher",
];

struct Row {
    scene: String,
    item: String,
    obs_kind: String,
    status: &'static str,
    bridged: bool,
    ferrous_kind: Option<String>,
    label: Option<&'static str>,
    item_id: Option<u64>,
    reason: Option<String>,
    notes: Vec<String>,
}

fn ferrous_tag(src: &SourceConfig) -> String {
    serde_json::to_value(src)
        .ok()
        .and_then(|v| v["kind"].as_str().map(String::from))
        .unwrap_or_else(|| "unknown".into())
}

fn bridge_reason(obs_kind: &str) -> String {
    if OBS_BUILTINS.contains(&obs_kind) {
        format!(
            "`{obs_kind}` is an OBS built-in source with no native Ferrous source. It is kept with its settings and runs on OBS Studio's libobs through the OBS plugin bridge, so OBS Studio must stay installed."
        )
    } else {
        format!(
            "`{obs_kind}` is not a source Ferrous has natively (probably an OBS plugin). It is kept with its settings and runs on OBS Studio's libobs through the OBS plugin bridge, so OBS Studio and that plugin must stay installed."
        )
    }
}

fn game_capture_note(settings: &Value) -> Option<String> {
    match settings["capture_mode"].as_str() {
        Some("window") => None,
        Some("hotkey") => Some(
            "Hotkey game capture is not supported; Ferrous follows whichever full-screen game is in front.".into(),
        ),
        _ => Some("Captures whichever full-screen game is in front (OBS \"any fullscreen\").".into()),
    }
}

/// The alignment of OBS items with the imported collection failed: the importer changed.
struct Misaligned;

/// Whether `imported` is `obs` or the importer's disambiguated variant of it ("Name (2)"): a
/// repeated OBS name is imported under a unique display name, and its row must still find it, or
/// every such import would fall back to the `rows_incomplete` warning.
fn same_name(imported: &str, obs: &str) -> bool {
    imported == obs
        || imported
            .strip_prefix(obs)
            .and_then(|rest| rest.strip_prefix(" ("))
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn collect_rows(root: &Value, coll: &SceneCollection) -> Result<Vec<Row>, Misaligned> {
    let empty = Vec::new();
    let sources = root["sources"].as_array().unwrap_or(&empty);
    let groups = root["groups"].as_array().unwrap_or(&empty);
    // The same pairing the importer uses, so every row names the source that item became.
    let mut scene_defs = SourceNames::new(sources.iter().chain(groups.iter()));
    let mut item_defs = SourceNames::new(sources.iter().chain(groups.iter()));

    let mut scene_names: Vec<&str> = root["scene_order"]
        .as_array()
        .map(|a| a.iter().filter_map(|o| o["name"].as_str()).collect())
        .unwrap_or_default();
    if scene_names.is_empty() {
        scene_names = sources
            .iter()
            .filter(|s| s["id"] == "scene")
            .filter_map(|s| s["name"].as_str())
            .collect();
    }
    let group_names: Vec<&str> = groups.iter().filter_map(|g| g["name"].as_str()).collect();

    let mut rows = Vec::new();
    let mut scene_idx = 0usize;
    for (name, want) in scene_names
        .iter()
        .map(|name| (*name, Some("scene")))
        .chain(group_names.iter().map(|name| (*name, Some("group"))))
    {
        let Some(src) = scene_defs.take(name, want) else {
            continue;
        };
        let scene = coll.scenes.get(scene_idx).ok_or(Misaligned)?;
        if !same_name(&scene.name, name) {
            return Err(Misaligned);
        }
        scene_idx += 1;
        let mut kept = 0usize;
        for it in src["settings"]["items"].as_array().unwrap_or(&empty) {
            let item = it["name"].as_str().unwrap_or_default().to_string();
            let Some(s) = item_defs.take(&item, None) else {
                rows.push(Row {
                    scene: name.to_string(),
                    item,
                    obs_kind: String::new(),
                    status: "unsupported",
                    bridged: false,
                    ferrous_kind: None,
                    label: None,
                    item_id: None,
                    reason: Some("The source this item uses is not in the OBS file, so the item was left out.".into()),
                    notes: Vec::new(),
                });
                continue;
            };
            let ci = match scene.items.get(kept) {
                Some(ci) if same_name(&ci.name, &item) => ci,
                // The importer dropped it (its reason is under `skipped`): still list it.
                _ => {
                    rows.push(Row {
                        scene: name.to_string(),
                        item,
                        obs_kind: s["id"].as_str().unwrap_or_default().to_string(),
                        status: "unsupported",
                        bridged: false,
                        ferrous_kind: None,
                        label: None,
                        item_id: None,
                        reason: Some("The importer could not map this source and left it out; see skipped for the reason.".into()),
                        notes: Vec::new(),
                    });
                    continue;
                }
            };
            kept += 1;
            let obs_kind = s["id"].as_str().unwrap_or_default().to_string();
            let mut notes = Vec::new();
            let (status, bridged, reason) = match &ci.source {
                SourceConfig::ObsPlugin { type_id, .. } => {
                    ("unsupported", true, Some(bridge_reason(type_id)))
                }
                _ => ("mapped", false, None),
            };
            match &ci.source {
                SourceConfig::GameCapture { .. } => notes.extend(game_capture_note(&s["settings"])),
                SourceConfig::Text { font, .. } => {
                    let face = s["settings"]["font"]["face"].as_str().unwrap_or_default();
                    if font.is_empty() && !face.is_empty() {
                        notes.push(format!(
                            "The font \"{face}\" is not mapped to a font file; the default font is used."
                        ));
                    }
                }
                SourceConfig::VideoDevice { .. } => notes.push(
                    "The camera is matched by name; its audio device is not carried over.".into(),
                ),
                SourceConfig::Scene { .. } if s["id"] == "group" => {
                    notes.push("An OBS group becomes a nested scene.".into())
                }
                _ => {}
            }
            rows.push(Row {
                scene: name.to_string(),
                item,
                obs_kind,
                status,
                bridged,
                ferrous_kind: Some(ferrous_tag(&ci.source)),
                label: Some(ci.source.kind_label()),
                item_id: Some(ci.id),
                reason,
                notes,
            });
        }
        if kept != scene.items.len() {
            return Err(Misaligned);
        }
    }
    if scene_idx != coll.scenes.len() {
        return Err(Misaligned);
    }
    Ok(rows)
}

/// Rows from the collection alone, when the OBS file could not be aligned with it.
fn rows_from_collection(coll: &SceneCollection) -> Vec<Row> {
    let mut rows = Vec::new();
    for scene in &coll.scenes {
        for ci in &scene.items {
            let (status, bridged, obs_kind, reason) = match &ci.source {
                SourceConfig::ObsPlugin { type_id, .. } => (
                    "unsupported",
                    true,
                    type_id.clone(),
                    Some(bridge_reason(type_id)),
                ),
                _ => ("mapped", false, String::new(), None),
            };
            rows.push(Row {
                scene: scene.name.clone(),
                item: ci.name.clone(),
                obs_kind,
                status,
                bridged,
                ferrous_kind: Some(ferrous_tag(&ci.source)),
                label: Some(ci.source.kind_label()),
                item_id: Some(ci.id),
                reason,
                notes: Vec::new(),
            });
        }
    }
    rows
}

/// Splits an importer note into a structured entry. The raw text is always kept as `message`.
fn classify(msg: &str, scenes_of: &dyn Fn(&str) -> Vec<String>) -> Value {
    let mut o = Map::new();
    o.insert("message".into(), json!(msg));
    // "\"Item\": source missing from the file"
    let quoted = msg
        .strip_prefix('"')
        .and_then(|r| r.split_once("\": "))
        .map(|(item, rest)| (item.to_string(), rest.to_string()));
    let (kind, item, what, reason): (&str, Option<String>, Option<String>, String) = if let Some(
        (item, rest),
    ) = quoted
    {
        if rest.starts_with("source missing") {
            (
                "source",
                Some(item),
                None,
                "The source is not in the OBS file, so the item was left out.".into(),
            )
        } else if rest.starts_with("another source in this scene has this name")
            || rest.starts_with("more than one OBS scene has this name")
        {
            ("rename", Some(item), None, rest)
        } else if let Some(f) = rest
            .strip_prefix("filter `")
            .and_then(|r| r.split_once('`'))
            .map(|(f, _)| f.to_string())
        {
            (
                    "filter",
                    Some(item),
                    Some(f),
                    "Ferrous has no equivalent of this OBS filter; the filter was left out and the source kept.".into(),
                )
        } else {
            ("other", Some(item), None, rest)
        }
    } else if msg.starts_with("luma wipe \"") {
        (
            "transition",
            None,
            msg.split('"').nth(1).map(String::from),
            "The wipe image is not one of the built-in wipes; linear-h is used instead.".into(),
        )
    } else if msg.starts_with("transition \"") {
        (
            "transition",
            None,
            msg.split('"').nth(1).map(String::from),
            "Ferrous has no equivalent of this transition; Fade is used instead.".into(),
        )
    } else if let Some((name, _)) = msg.split_once(": global audio device settings") {
        (
                "audio_device",
                Some(name.to_string()),
                None,
                "OBS's global audio devices are not part of a scene collection; set yours in Ferrous Studio.".into(),
            )
    } else {
        ("other", None, None, msg.to_string())
    };
    o.insert("kind".into(), json!(kind));
    if let Some(i) = &item {
        o.insert("item".into(), json!(i));
        o.insert("scenes".into(), json!(scenes_of(i)));
    }
    if let Some(w) = what {
        o.insert("what".into(), json!(w));
    }
    o.insert("reason".into(), json!(reason));
    Value::Object(o)
}

fn find_cycle(coll: &SceneCollection) -> Option<String> {
    let idx: HashMap<&str, usize> = coll
        .scenes
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.as_str(), i))
        .collect();
    fn visit(
        i: usize,
        coll: &SceneCollection,
        idx: &HashMap<&str, usize>,
        stack: &mut Vec<usize>,
        done: &mut HashSet<usize>,
    ) -> Option<String> {
        if stack.contains(&i) {
            return Some(coll.scenes[i].name.clone());
        }
        if !done.insert(i) {
            return None;
        }
        stack.push(i);
        for it in &coll.scenes[i].items {
            if let SourceConfig::Scene { name } = &it.source {
                if let Some(&j) = idx.get(name.as_str()) {
                    if let Some(c) = visit(j, coll, idx, stack, done) {
                        return Some(c);
                    }
                }
            }
        }
        stack.pop();
        None
    }
    let mut done = HashSet::new();
    (0..coll.scenes.len()).find_map(|i| visit(i, coll, &idx, &mut Vec::new(), &mut done))
}

pub(crate) fn build(root: &Value, coll: &SceneCollection, rep: &ImportReport) -> Value {
    let mut warnings: Vec<Value> = Vec::new();
    let rows = match collect_rows(root, coll) {
        Ok(r) => r,
        Err(Misaligned) => {
            warnings.push(json!({
                "code": "rows_incomplete",
                "message": "The OBS file could not be matched item by item; the source rows list only the imported items, and left-out items appear under skipped."
            }));
            rows_from_collection(coll)
        }
    };

    let scenes_of = |item: &str| -> Vec<String> {
        let mut v: Vec<String> = rows
            .iter()
            .filter(|r| r.item == item)
            .map(|r| r.scene.clone())
            .collect();
        v.dedup();
        v
    };
    let skipped: Vec<Value> = rep
        .skipped
        .iter()
        .map(|m| classify(m, &scenes_of))
        .collect();

    // Per-row JSON, and the per-kind summary.
    let mut kinds: Vec<(String, Value)> = Vec::new();
    let mut counts = HashMap::<&str, usize>::new();
    let mut row_json = Vec::new();
    for r in &rows {
        *counts.entry(r.status).or_default() += 1;
        if r.bridged {
            *counts.entry("bridged").or_default() += 1;
        }
        let mut o = Map::new();
        o.insert("scene".into(), json!(r.scene));
        o.insert("item".into(), json!(r.item));
        o.insert("obs_kind".into(), json!(r.obs_kind));
        o.insert("status".into(), json!(r.status));
        o.insert("bridged".into(), json!(r.bridged));
        o.insert("ferrous_kind".into(), json!(r.ferrous_kind));
        o.insert("label".into(), json!(r.label));
        o.insert("item_id".into(), json!(r.item_id));
        if let Some(reason) = &r.reason {
            o.insert("reason".into(), json!(reason));
        }
        if !r.notes.is_empty() {
            o.insert("notes".into(), json!(r.notes));
        }
        row_json.push(Value::Object(o));

        let key = format!("{}|{}|{}", r.obs_kind, r.status, r.bridged);
        if let Some((_, k)) = kinds.iter_mut().find(|(kk, _)| *kk == key) {
            let n = k["count"].as_u64().unwrap_or(0) + 1;
            k["count"] = json!(n);
        } else {
            kinds.push((
                key,
                json!({
                    "obs_kind": r.obs_kind, "count": 1, "status": r.status, "bridged": r.bridged,
                    "ferrous_kind": r.ferrous_kind, "reason": r.reason,
                }),
            ));
        }

        for n in &r.notes {
            warnings.push(
                json!({"code": "source_note", "scene": r.scene, "item": r.item, "message": n}),
            );
        }
    }
    let bridged = counts.get("bridged").copied().unwrap_or(0);
    if bridged > 0 {
        warnings.push(json!({
            "code": "needs_obs",
            "message": format!("{bridged} item(s) run through OBS Studio's libobs (the OBS plugin bridge); OBS Studio must stay installed for them to show.")
        }));
    }

    // Nested scenes that point nowhere, and loops.
    let known: HashSet<&str> = coll.scenes.iter().map(|s| s.name.as_str()).collect();
    for s in &coll.scenes {
        for it in &s.items {
            if let SourceConfig::Scene { name } = &it.source {
                if !known.contains(name.as_str()) {
                    warnings.push(json!({
                        "code": "nested_scene_missing", "scene": s.name, "item": it.name,
                        "message": format!("\"{}\" shows the scene \"{name}\", which is not in this collection.", it.name)
                    }));
                }
            }
        }
    }
    if let Some(name) = find_cycle(coll) {
        warnings.push(json!({
            "code": "scene_cycle",
            "message": format!("The scene \"{name}\" contains itself through nested scenes.")
        }));
    }

    json!({
        "collection_name": root["name"].as_str(),
        "counts": {
            "scenes": rep.scenes,
            "items": rep.items,
            "filters": rep.filters,
            "sources": rows.len(),
            "mapped": counts.get("mapped").copied().unwrap_or(0),
            "unsupported": counts.get("unsupported").copied().unwrap_or(0),
            "bridged": bridged,
            "skipped": skipped.len(),
        },
        "sources": row_json,
        "kinds": kinds.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "skipped": skipped,
        "warnings": warnings,
        "transition": serde_json::to_value(&coll.transition).unwrap_or(Value::Null),
    })
}
