//! The uninstaller's manifest: what Ferrous Studio keeps on disk, grouped, with what is safe to
//! remove. This module only *describes*; it never deletes anything.
//!
//! Recordings and every other place the user's own output goes are `protected` and never
//! `deletable`. Any category whose path is, contains, or sits inside a protected path is demoted
//! to non-deletable with a reason (a recording folder set to the config folder must not make the
//! whole config folder "deletable").

#![allow(clippy::vec_init_then_push)]

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

pub(crate) const MAX_SETTINGS_READ: u64 = 4 * 1024 * 1024;
const WALK_BUDGET: usize = 50_000;

pub struct Category {
    id: &'static str,
    label: &'static str,
    paths: Vec<PathBuf>,
    deletable: bool,
    protected: bool,
    reason: String,
}

fn cat(id: &'static str, label: &'static str, paths: Vec<PathBuf>, reason: &str) -> Category {
    Category {
        id,
        label,
        paths,
        deletable: true,
        protected: false,
        reason: reason.into(),
    }
}

fn protect(id: &'static str, label: &'static str, paths: Vec<PathBuf>, reason: &str) -> Category {
    Category {
        id,
        label,
        paths,
        deletable: false,
        protected: true,
        reason: reason.into(),
    }
}

fn same(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

fn inside(child: &Path, parent: &Path) -> bool {
    let (c, p) = (norm(child), norm(parent));
    !p.is_empty() && (c == p || c.starts_with(&format!("{p}/")))
}

fn read_json(path: &Path) -> Option<Value> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > MAX_SETTINGS_READ {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn record_folder(settings: &Value) -> Option<PathBuf> {
    let f = settings.pointer("/record/folder")?.as_str()?.trim();
    (!f.is_empty()).then(|| PathBuf::from(f))
}

/// Every recording folder the config mentions: the live settings and each profile.
pub fn recording_folders(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if !out.iter().any(|q| same(q, &p)) {
            out.push(p);
        }
    };
    if let Some(p) = read_json(&dir.join("settings.json"))
        .as_ref()
        .and_then(record_folder)
    {
        add(p);
    }
    if let Ok(rd) = std::fs::read_dir(dir.join("profiles")) {
        for e in rd.flatten().take(500) {
            if e.path().extension().is_some_and(|x| x == "json") {
                if let Some(p) = read_json(&e.path()).as_ref().and_then(record_folder) {
                    add(p);
                }
            }
        }
    }
    add(ferrous_core::paths::default_recording_dir());
    out
}

fn glob_dir(dir: &Path, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Builds the category list. `app_base` is the folder that holds the app folder and its legacy
/// siblings; `temp` the system temp folder.
pub fn manifest(dir: &Path, app_base: Option<&Path>, temp: &Path, include_temp: bool) -> Value {
    let j = |n: &str| dir.join(n);
    let mut cats: Vec<Category> = Vec::new();

    cats.push(cat(
        "profiles",
        "Profiles",
        vec![j("profiles"), j("active.json")],
        "Saved settings profiles and which one is active.",
    ));
    cats.push(cat(
        "settings",
        "Settings",
        vec![
            j("settings.json"),
            j("settings.bak"),
            j("settings.json.bak"),
            j("settings.json.bad"),
            j("scenes.json"),
            j("scenes.json.bak"),
        ],
        "The live settings and scene file, and their backups.",
    ));
    cats.push(cat(
        "collections",
        "Scene collections",
        vec![j("collections")],
        "Saved scene collections.",
    ));
    cats.push(cat(
        "presets",
        "Settings presets",
        vec![j(crate::presets::STORE_FILE)],
        "Presets saved from the Settings window.",
    ));
    let mut logs = vec![
        j("ferrous-studio.log"),
        j("ferrous-studio.previous.log"),
        j("native-crash.txt"),
    ];
    logs.extend(glob_dir(dir, "crash-", ".txt"));
    cats.push(cat(
        "logs",
        "Logs and crash reports",
        logs,
        "Diagnostic logs; safe to remove.",
    ));
    cats.push(cat(
        "caches",
        "Caches",
        vec![j("webview"), j("vst3-cache.json")],
        "Rebuilt on demand (browser sources, plug-in scan).",
    ));
    cats.push(cat(
        "accounts",
        "Signed-in accounts",
        vec![j("tiktok.json"), j("tiktok-chat.json"), j("tiktok.session")],
        "Sign-in state for connected services; removing it signs you out.",
    ));
    if let Some(base) = app_base {
        let legacy: Vec<PathBuf> = ["Ferrous", "EmberStudio"]
            .iter()
            .map(|n| base.join(n))
            .collect();
        cats.push(cat(
            "legacy",
            "Settings from older versions",
            legacy,
            "Folders left by earlier app names.",
        ));
    }
    if include_temp {
        let mut t = glob_dir(dir, "replay-", "");
        t.extend(glob_dir(dir, "", ".tmp"));
        t.extend(glob_dir(temp, "ferrous-autotune-", ""));
        if let Some(base) = app_base {
            t.push(base.join(format!("{}.migrating", ferrous_core::paths::APP_DIR)));
        }
        cats.push(cat(
            "temp",
            "Temporary scratch",
            t,
            "Replay buffers and half-finished writes.",
        ));
    }

    // Protected: the user's own output.
    let mut rec = recording_folders(dir);
    rec.sort();
    cats.push(protect(
        "recordings",
        "Recordings",
        rec,
        "Your recordings. Ferrous Studio never removes them.",
    ));
    cats.push(protect(
        "screenshots",
        "Screenshots",
        vec![j("screenshots")],
        "Your screenshots.",
    ));
    cats.push(protect(
        "sounds",
        "Soundboard sounds",
        vec![j("sounds")],
        "Audio files you added.",
    ));
    cats.push(protect(
        "plugins",
        "Plug-ins",
        vec![j("plugins")],
        "Plug-ins you installed.",
    ));

    // Overlap rule.
    let protected_paths: Vec<PathBuf> = cats
        .iter()
        .filter(|c| c.protected)
        .flat_map(|c| c.paths.clone())
        .collect();
    for c in cats.iter_mut().filter(|c| !c.protected) {
        let clash = c
            .paths
            .iter()
            .find(|p| protected_paths.iter().any(|q| inside(p, q) || inside(q, p)));
        if let Some(p) = clash {
            c.deletable = false;
            c.reason = format!(
                "{} is, contains or is inside a protected path, so it is kept.",
                p.display()
            );
        }
    }

    Value::Object(
        [(
            "categories".to_string(),
            Value::Array(cats.iter().map(describe).collect()),
        )]
        .into_iter()
        .collect(),
    )
}

fn describe(c: &Category) -> Value {
    let exists = c.paths.iter().any(|p| p.exists());
    // Sizes are measured only for categories that could be offered for deletion.
    let bytes = if c.deletable {
        Some(c.paths.iter().map(|p| size_of(p)).sum::<u64>())
    } else {
        None
    };
    json!({
        "id": c.id,
        "label": c.label,
        "paths": c.paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "exists": exists,
        "bytes": bytes,
        "deletable": c.deletable,
        "protected": c.protected,
        "reason": c.reason,
    })
}

fn size_of(p: &Path) -> u64 {
    let mut budget = WALK_BUDGET;
    walk(p, &mut budget, 0)
}

fn walk(p: &Path, budget: &mut usize, depth: u32) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return 0;
    };
    if m.file_type().is_symlink() {
        return 0;
    }
    if m.is_file() {
        return m.len();
    }
    if !m.is_dir() || depth > 8 {
        return 0;
    }
    let mut total = 0;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            total += walk(&e.path(), budget, depth + 1);
        }
    }
    total
}
