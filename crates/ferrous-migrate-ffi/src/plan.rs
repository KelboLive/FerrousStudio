//! Discovery and the consent plan.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use ferrous_core::settings::SCHEMA_VERSION;

use crate::error::*;
use crate::io::{self, Entry, Loaded, Locations, ReadFail};
use crate::{collection, layout, ron, settings};

/// A failure the ABI turns into a return code.
pub struct Fail(pub FerrousMigrateCode, pub String);

pub const DISCOVERY_SCHEMA: &str = "ferrous.migrate.discovery/1";
pub const PLAN_SCHEMA: &str = "ferrous.migrate.plan/1";

fn state_of(
    loaded: &Result<Loaded, ReadFail>,
    check: impl Fn(&str) -> Result<(), String>,
) -> (&'static str, Option<String>) {
    match loaded {
        Err(ReadFail::Missing) => ("missing", None),
        Err(ReadFail::Failed(_, m)) => ("invalid", Some(m.clone())),
        Ok(l) => match check(&l.text) {
            Ok(()) => ("ok", None),
            Err(m) => ("invalid", Some(m)),
        },
    }
}

fn check_settings(t: &str) -> Result<(), String> {
    match serde_json::from_str::<Value>(t) {
        Ok(v) if v.is_object() => Ok(()),
        Ok(_) => Err("not a JSON object".into()),
        Err(e) => Err(format!("not valid JSON: {e}")),
    }
}

fn check_collection(t: &str) -> Result<(), String> {
    match serde_json::from_str::<Value>(t) {
        Ok(v) if v.get("scenes").is_some_and(Value::is_array) => Ok(()),
        Ok(_) => Err("no \"scenes\" list".into()),
        Err(e) => Err(format!("not valid JSON: {e}")),
    }
}

fn entry_json(e: &Entry, check: fn(&str) -> Result<(), String>) -> (Value, Option<Loaded>) {
    let loaded = io::read_bounded(&e.path);
    let (parse, detail) = state_of(&loaded, check);
    let mut v = io::file_facts(&e.path);
    v["name"] = json!(e.name);
    v["role"] = json!(e.role);
    v["active"] = json!(e.active);
    v["parse"] = json!(parse);
    v["detail"] = json!(detail);
    v["has_backup"] = json!(e.path.with_extension("json.bak").is_file());
    v["fingerprint"] = json!(loaded.as_ref().ok().map(|l| l.fingerprint.clone()));
    (v, loaded.ok())
}

/// What exists in the standard legacy locations of `root`. Absent files are data, not errors.
pub fn discover(root: &Path) -> Value {
    let loc = Locations::new(root.to_path_buf());
    let (active, active_state) = loc.active();
    let mut profiles = Vec::new();
    let mut layouts = Vec::new();
    for e in loc.profiles() {
        let (mut v, loaded) = entry_json(&e, check_settings);
        // The dock layout lives inside the profile (`ui.layout`).
        let layout_state = match (&loaded, v["parse"].as_str()) {
            (Some(l), Some("ok")) => {
                let doc: Value = serde_json::from_str(&l.text).unwrap_or(Value::Null);
                match doc.pointer("/ui/layout").and_then(Value::as_str) {
                    Some(t) if !t.trim().is_empty() => match ron::parse(t) {
                        Ok(_) => ("ok", None),
                        Err(m) => ("invalid", Some(m)),
                    },
                    _ => ("missing", None),
                }
            }
            (_, Some("missing")) => ("missing", None),
            _ => (
                "invalid",
                Some("the profile itself could not be read".to_string()),
            ),
        };
        layouts.push(json!({
            "profile": e.name,
            "source": "ui.layout",
            "parse": layout_state.0,
            "detail": layout_state.1,
        }));
        v["layout"] = json!(layout_state.0);
        profiles.push(v);
    }
    let collections: Vec<Value> = loc
        .collections()
        .iter()
        .map(|e| entry_json(e, check_collection).0)
        .collect();

    let mut notes: Vec<String> = Vec::new();
    let exists = root.is_dir();
    if !exists && std::env::var_os("FERROUS_CONFIG_DIR").is_none() {
        if let Some(base) = dirs::config_dir() {
            for old in ["Ferrous", "EmberStudio"] {
                if base.join(old).is_dir() {
                    notes.push(format!(
                        "an older install folder exists at {}; the egui app copies it into place on its first run, so run it once, or point FERROUS_CONFIG_DIR at it",
                        base.join(old).display()
                    ));
                }
            }
        }
    }
    json!({
        "schema": DISCOVERY_SCHEMA,
        "config_dir": root.to_string_lossy(),
        "config_dir_exists": exists,
        "env_override": std::env::var_os("FERROUS_CONFIG_DIR").is_some(),
        "active": { "profile": active.profile, "collection": active.collection, "parse": active_state },
        "settings": profiles,
        "collections": collections,
        "layouts": layouts,
        "notes": notes,
    })
}

fn load_for(path: &Path, what: &str) -> Result<Loaded, Fail> {
    io::read_bounded(path).map_err(|f| Fail(f.code(), format!("{what}: {}", f.message(path))))
}

pub fn convert_settings(path: Option<PathBuf>, root: &Path) -> Result<Value, Fail> {
    let path = path.unwrap_or_else(|| Locations::new(root.to_path_buf()).active_settings_path());
    let l = load_for(&path, "settings")?;
    let c = settings::convert(&l.text).map_err(|r| Fail(r.code, r.message))?;
    Ok(json!({
        "schema": "ferrous.migrate.settings/1",
        "legacy": {
            "path": path.to_string_lossy(),
            "bytes": l.bytes,
            "fingerprint": l.fingerprint,
            "layout_rev": c.layout_rev,
            "known_layout_rev": settings::KNOWN_LAYOUT_REV,
        },
        "settings": serde_json::to_value(&c.settings).unwrap_or(Value::Null),
        "report": c.report(),
    }))
}

pub fn convert_collection(path: Option<PathBuf>, root: &Path) -> Result<Value, Fail> {
    let path = path.unwrap_or_else(|| Locations::new(root.to_path_buf()).active_collection_path());
    let l = load_for(&path, "scene collection")?;
    let c = collection::convert(&l.text).map_err(|r| Fail(r.code, r.message))?;
    Ok(json!({
        "schema": "ferrous.migrate.collection/1",
        "legacy": {
            "path": path.to_string_lossy(),
            "bytes": l.bytes,
            "fingerprint": l.fingerprint,
        },
        "collection": serde_json::to_value(&c.collection).unwrap_or(Value::Null),
        "report": c.report(),
    }))
}

/// A layout plan from a profile (JSON) or a bare RON file.
pub fn convert_layout(path: Option<PathBuf>, root: &Path) -> Result<Value, Fail> {
    let path = path.unwrap_or_else(|| Locations::new(root.to_path_buf()).active_settings_path());
    let l = load_for(&path, "layout")?;
    if l.text.trim_start().starts_with('{') {
        let c = settings::convert(&l.text).map_err(|r| Fail(r.code, r.message))?;
        Ok(layout::for_settings(&c.settings, c.layout_rev))
    } else {
        let ctx = layout::Ctx {
            simple_mode: false,
            layout_rev: settings::KNOWN_LAYOUT_REV,
            custom_docks: None,
            dock_flags: Default::default(),
        };
        Ok(layout::from_ron(&l.text, &ctx, "ron"))
    }
}

fn file_state(r: &Result<Loaded, ReadFail>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(ReadFail::Missing) => "missing",
        Err(_) => "invalid",
    }
}

/// The summary the first-run dialog shows. Values of secrets never appear: only whether one is set.
pub fn plan(
    settings_path: Option<PathBuf>,
    collection_path: Option<PathBuf>,
    root: &Path,
) -> Value {
    let loc = Locations::new(root.to_path_buf());
    let sp = settings_path.unwrap_or_else(|| loc.active_settings_path());
    let cp = collection_path.unwrap_or_else(|| loc.active_collection_path());
    let sl = io::read_bounded(&sp);
    let cl = io::read_bounded(&cp);

    let mut blocking: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut secrets: Vec<Value> = Vec::new();
    let mut counts = serde_json::Map::new();

    let block = |blocking: &mut Vec<Value>, what: &str, code: &str, msg: String| {
        blocking.push(json!({ "file": what, "code": code, "message": msg }));
    };

    // Settings.
    let mut settings_sec = json!({
        "path": sp.to_string_lossy(),
        "state": file_state(&sl),
    });
    let mut layout_sec = Value::Null;
    let mut converted_settings = None;
    match &sl {
        Ok(l) => {
            settings_sec["bytes"] = json!(l.bytes);
            settings_sec["fingerprint"] = json!(l.fingerprint);
            match settings::convert(&l.text) {
                Ok(c) => {
                    settings_sec["legacy_version"] = json!({
                        "schema_version": c.schema_version,
                        "current_schema_version": SCHEMA_VERSION,
                        "layout_rev": c.layout_rev,
                        "current_layout_rev": settings::KNOWN_LAYOUT_REV,
                    });
                    settings_sec["migrated"] = json!(c
                        .migrated
                        .iter()
                        .map(|(p, n)| json!({"path": p, "note": n}))
                        .collect::<Vec<_>>());
                    settings_sec["will_default"] = json!(c.defaulted);
                    settings_sec["will_drop"] = json!(c.unknown);
                    settings_sec["invalid"] = json!(c.invalid);
                    settings_sec["adjusted"] = json!(c.adjusted);
                    settings_sec["converted"] = json!(c
                        .converted
                        .iter()
                        .map(|(p, n)| json!({"path": p, "note": n}))
                        .collect::<Vec<_>>());
                    let s = &c.settings;
                    counts.insert("destinations".into(), json!(s.destinations.len()));
                    counts.insert("hotkeys".into(), json!(s.hotkeys.len()));
                    counts.insert("links".into(), json!(s.links.len()));
                    counts.insert("soundboard_pads".into(), json!(s.soundboard.pads.len()));
                    counts.insert("recording_presets".into(), json!(s.recording_presets.len()));
                    counts.insert("custom_docks".into(), json!(s.ui.custom_docks.len()));
                    counts.insert("saved_layouts".into(), json!(s.ui.saved_layouts.len()));
                    for (p, set) in settings::secret_paths(s) {
                        secrets.push(json!({
                            "file": "settings",
                            "path": p,
                            "value": if set { "redacted" } else { "empty" },
                        }));
                    }
                    let lp = layout::for_settings(s, c.layout_rev);
                    layout_sec = layout_summary(&lp);
                    converted_settings = Some(c);
                }
                Err(r) => {
                    let code = if r.code == FERROUS_MIGRATE_E_VERSION {
                        "newer_version"
                    } else {
                        "invalid"
                    };
                    settings_sec["state"] = json!("invalid");
                    settings_sec["detail"] = json!(r.message);
                    block(&mut blocking, "settings", code, r.message);
                }
            }
        }
        Err(ReadFail::Missing) => {}
        Err(f) => block(&mut blocking, "settings", "unreadable", f.message(&sp)),
    }

    // Collection.
    let mut coll_sec = json!({
        "path": cp.to_string_lossy(),
        "state": file_state(&cl),
    });
    match &cl {
        Ok(l) => {
            coll_sec["bytes"] = json!(l.bytes);
            coll_sec["fingerprint"] = json!(l.fingerprint);
            match collection::convert(&l.text) {
                Ok(c) => {
                    let (scenes, sources, vf, af) = c.counts();
                    counts.insert("scenes".into(), json!(scenes));
                    counts.insert("sources".into(), json!(sources));
                    counts.insert("video_filters".into(), json!(vf));
                    counts.insert("audio_filters".into(), json!(af));
                    coll_sec["will_default"] = json!(c.defaulted);
                    coll_sec["will_drop"] = json!(c.unknown);
                    coll_sec["invalid"] = json!(c.invalid);
                    coll_sec["skipped_sources"] =
                        json!(c.skipped.iter().map(|s| json!({
                        "scene": s.scene, "name": s.name, "kind": s.kind, "reason": s.reason,
                    })).collect::<Vec<_>>());
                    warnings.extend(c.warnings.iter().cloned());
                    for (p, set) in c.secrets() {
                        secrets.push(json!({
                            "file": "collection",
                            "path": p,
                            "value": if set { "redacted" } else { "empty" },
                        }));
                    }
                }
                Err(r) => {
                    coll_sec["state"] = json!("invalid");
                    coll_sec["detail"] = json!(r.message);
                    block(&mut blocking, "collection", "invalid", r.message);
                }
            }
        }
        Err(ReadFail::Missing) => {}
        Err(f) => block(&mut blocking, "collection", "unreadable", f.message(&cp)),
    }

    if let Some(c) = &converted_settings {
        if !c.invalid.is_empty() {
            warnings.push(format!(
                "{} value(s) in the settings had the wrong type or were out of range and will use their defaults",
                c.invalid.len()
            ));
        }
    }
    let nothing = matches!(sl, Err(ReadFail::Missing)) && matches!(cl, Err(ReadFail::Missing));
    let plan_id = {
        let mut s = String::new();
        for l in [&sl, &cl] {
            s.push_str(l.as_ref().map(|l| l.fingerprint.as_str()).unwrap_or("-"));
            s.push('|');
        }
        io::fingerprint(s.as_bytes())
    };
    json!({
        "schema": PLAN_SCHEMA,
        "writes_anything": false,
        "requires_consent": true,
        "nothing_to_migrate": nothing,
        "can_apply": !nothing && blocking.is_empty(),
        "blocking": blocking,
        "plan_id": plan_id,
        "config_dir": root.to_string_lossy(),
        "settings": settings_sec,
        "collection": coll_sec,
        "counts": Value::Object(counts),
        "secrets": secrets,
        "layout": layout_sec,
        "warnings": warnings,
    })
}

/// The dialog's view of a layout plan.
fn layout_summary(plan: &Value) -> Value {
    let docks = plan["docks"].as_array().cloned().unwrap_or_default();
    let mapped: Vec<Value> = docks
        .iter()
        .filter(|d| d["state"] != "closed")
        .map(|d| json!({ "id": d["id"], "title": d["title"], "state": d["state"], "group": d["group"] }))
        .collect();
    let closed: Vec<Value> = docks
        .iter()
        .filter(|d| d["state"] == "closed")
        .map(|d| d["id"].clone())
        .collect();
    let defaults = plan["defaults_used"] == true;
    json!({
        "state": plan["state"],
        "simple_mode": plan["simple_mode"],
        "docks_mapped": if defaults { json!([]) } else { json!(mapped) },
        "docks_default_place": if defaults { json!(mapped) } else { json!([]) },
        "docks_closed": closed,
        "floating_windows": plan["floating"].as_array().map_or(0, Vec::len),
        "saved_layouts": plan["saved"].as_array().map_or(0, Vec::len),
        "has_advanced_layout": plan.get("advanced").is_some(),
        "applied_migrations": plan["applied_migrations"],
        "warnings": plan["warnings"],
        "cannot_carry_over": plan["limits"],
    })
}
