//! A read-only audit of Ferrous profiles, for `tools/settings-migrate.ps1`.
//!
//! One JSON object per file on stdout, one file per argument:
//!
//! ```json
//! {"file":"…\\Default.json","name":"Default","kind":"profile","version":0,"action":"migrate",
//!  "changes":[{"key":"video.gpu_preview","from":"false","to":"true"}]}
//! ```
//!
//! `action` is `current` (already this build's version), `migrate` (a v0 profile the app would
//! migrate on its next load), `newer` (a profile from a newer build, never touched) or `damaged`
//! (not JSON, or not a settings document).
//!
//! **Nothing is written unless `--apply`**, and then only for a file whose name ends exactly with
//! `.json` (a `.bak`/`.bad` copy is never rewritten), through the same
//! `ferrous_core::paths::write_atomic` and `Settings::migrate` the app itself uses — the migration
//! is not re-implemented here or in PowerShell.
//!
//! ```
//! cargo run -q -p ferrous-core --example settings_migrate -- [--apply] <files…>
//! ```

use std::path::Path;

use ferrous_core::settings::SCHEMA_VERSION;
use ferrous_core::Settings;
use serde_json::Value;

fn key_path(key: &str) -> String {
    match key {
        "gpu_preview" => "video.gpu_preview".to_string(),
        "preview_max_fps" => "ui.preview_max_fps".to_string(),
        other => other.to_string(),
    }
}

fn show(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => "(absent)".to_string(),
    }
}

fn audit(path: &Path, apply: bool) -> Value {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let stem = name.split(".json").next().unwrap_or(&name).to_string();
    let kind = if name.ends_with(".json") {
        "profile"
    } else {
        "backup"
    };
    // A profile is named by its stem; a backup by its whole file name (several sit beside one
    // profile and must be distinguishable).
    let label = if kind == "profile" {
        stem
    } else {
        name.clone()
    };
    let mut row = serde_json::json!({
        "file": path.to_string_lossy(),
        "name": label,
        "kind": kind,
        "version": Value::Null,
        "action": "damaged",
        "changes": [],
    });
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            row["detail"] = serde_json::json!(format!("unreadable: {e}"));
            return row;
        }
    };
    let mut doc: Value = match serde_json::from_str(&text) {
        Ok(doc) => doc,
        Err(e) => {
            row["detail"] = serde_json::json!(format!("not valid JSON: {e}"));
            return row;
        }
    };
    let mut settings: Settings = match serde_json::from_value(doc.clone()) {
        Ok(settings) => settings,
        Err(e) => {
            row["detail"] = serde_json::json!(format!("not a settings document: {e}"));
            return row;
        }
    };
    row["version"] = serde_json::json!(settings.schema_version);
    if settings.schema_version > SCHEMA_VERSION {
        row["action"] = serde_json::json!("newer");
        return row;
    }
    let before = doc.clone();
    let Some(change) = settings.migrate(&mut doc) else {
        row["action"] = serde_json::json!("current");
        return row;
    };
    let changes: Vec<Value> = change
        .changed
        .iter()
        .map(|(key, _)| {
            let path = key_path(key);
            let to = format!("/{}", path.replace('.', "/"));
            serde_json::json!({
                "key": path,
                "from": show(before.pointer(&to)),
                "to": show(doc.pointer(&to)),
            })
        })
        .collect();
    row["changes"] = serde_json::json!(changes);
    // Why the profile is rewritten even when no value moved: the version marker itself.
    row["why"] = serde_json::json!(format!("schema v{} -> v{}", change.from, change.to));
    row["from_version"] = serde_json::json!(change.from);
    row["to_version"] = serde_json::json!(change.to);
    row["action"] = serde_json::json!("migrate");
    if apply && kind == "profile" {
        let text = match serde_json::to_string_pretty(&doc) {
            Ok(text) => text + "\n",
            Err(e) => {
                row["write"] = serde_json::json!(format!("failed: {e}"));
                return row;
            }
        };
        match ferrous_core::paths::write_atomic(path, text, Some("json.bak")) {
            Ok(()) => row["write"] = serde_json::json!("written"),
            Err(e) => row["write"] = serde_json::json!(format!("failed: {e}")),
        }
    }
    row
}

fn main() -> anyhow::Result<()> {
    let mut apply = false;
    let mut files = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--apply" => apply = true,
            "--dry-run" => apply = false,
            other if other.starts_with("--") => {
                anyhow::bail!("unknown option {other} (use --apply or --dry-run)")
            }
            other => files.push(other.to_string()),
        }
    }
    if files.is_empty() {
        anyhow::bail!("no profile files given");
    }
    for file in &files {
        let row = audit(Path::new(file), apply);
        println!("{row}");
    }
    Ok(())
}
