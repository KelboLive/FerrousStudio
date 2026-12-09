//! Legacy `Settings` JSON → the current `Settings`, with a report of everything that changed.
//!
//! The egui shell's `Settings::load_or_default` is all-or-nothing: one bad field sends the whole
//! file to defaults. This conversion is field-by-field instead, because it runs once with the
//! user's consent and silently resetting a profile would be the worst outcome. The rules:
//!
//! * a field the current types do not have is dropped and listed in `unknown` (by path);
//! * a field the file lacks takes the current default and is listed in `defaulted`;
//! * a value of the wrong type or out of range is dropped, takes the default, and is listed in
//!   `invalid`;
//! * the profile **schema version** ([`ferrous_core::settings::SCHEMA_VERSION`]) is carried through:
//!   a document from before the marker (`schema_version` absent, i.e. `0`) is brought to this
//!   build's version by the same [`Settings::migrate`] step the egui shell runs, and what that moved
//!   is listed in `migrated` (so the consent dialog can say "GPU preview will be on: the old
//!   default was the read-back path"); a document already at this version is carried as it is; a
//!   document from a **newer** schema is refused with `FERROUS_MIGRATE_E_VERSION`, because this
//!   converter drops the fields it does not know and that is exactly the reinterpretation
//!   `Settings::load_or_default` refuses to do. The migration is run here rather than left for a
//!   later load, so the profile the Qt shell records is already current and nothing re-migrates;
//!   `Settings::migration` itself is a session note and is never part of the output;
//! * `Settings::sanitize` runs last (clamps, theme-id migration), as on every egui load; what it
//!   changed is listed in `adjusted`;
//! * a file saved by a newer Ferrous is refused.

use ferrous_core::settings::SCHEMA_VERSION;
use ferrous_core::Settings;
use serde_json::{json, Value};

use crate::error::*;
use crate::repair::{self, tidy, Invalid};

/// The newest `ui.layout_rev` this converter knows (`app/src/layout.rs::load_migrated`: 1 closes
/// Properties, 2 introduces Simple mode). It is the *dock layout's* revision counter; the profile
/// schema is tracked separately by `settings.schema_version` (see the module docs).
pub(crate) const KNOWN_LAYOUT_REV: u32 = 2;

/// Most values repaired before the file is called unusable.
const MAX_REPAIRS: usize = 400;

/// Paths whose values are secrets. Listed for the plan; values never leave this module's output
/// except inside the settings JSON the shell applies.
pub fn secret_paths(s: &Settings) -> Vec<(String, bool)> {
    let mut v = vec![
        ("stream.key".to_string(), !s.stream.key.is_empty()),
        ("remote.password".to_string(), !s.remote.password.is_empty()),
    ];
    for (i, d) in s.destinations.iter().enumerate() {
        v.push((format!("destinations[{i}].key"), !d.key.is_empty()));
    }
    for (i, l) in s.links.iter().enumerate() {
        v.push((format!("links[{i}].pin"), !l.pin.is_empty()));
    }
    v
}

pub struct Converted {
    pub settings: Settings,
    /// The schema version the file was written at (`0` = before the marker existed).
    pub schema_version: u32,
    /// Settings the version migration moved, as `(path, note)`; the plan lists them.
    pub migrated: Vec<(String, String)>,
    pub unknown: Vec<String>,
    pub defaulted: Vec<String>,
    pub invalid: Vec<String>,
    pub converted: Vec<(String, String)>,
    pub adjusted: Vec<String>,
    pub layout_rev: u32,
}

pub struct Refused {
    pub code: FerrousMigrateCode,
    pub message: String,
}

fn refuse(code: FerrousMigrateCode, message: impl Into<String>) -> Refused {
    Refused {
        code,
        message: message.into(),
    }
}

/// The legacy `ui.layout_rev` of a parsed document, or 0.
pub fn layout_rev_of(doc: &Value) -> u64 {
    doc.pointer("/ui/layout_rev")
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

pub fn convert(text: &str) -> Result<Converted, Refused> {
    let mut doc: Value = serde_json::from_str(text)
        .map_err(|e| refuse(FERROUS_MIGRATE_E_CORRUPT, format!("not valid JSON: {e}")))?;
    if !doc.is_object() {
        return Err(refuse(
            FERROUS_MIGRATE_E_CORRUPT,
            "the settings file is not a JSON object",
        ));
    }
    let rev = layout_rev_of(&doc);
    if rev > u64::from(KNOWN_LAYOUT_REV) {
        return Err(refuse(
            FERROUS_MIGRATE_E_VERSION,
            format!(
                "this profile was saved by a newer Ferrous (layout revision {rev}; this converter knows up to {KNOWN_LAYOUT_REV}). Update Ferrous, or start the Qt shell with a fresh profile."
            ),
        ));
    }
    let original = doc.clone();

    let mut invalid_list: Vec<Invalid> = Vec::new();
    let mut settings: Settings = repair::repair(&mut doc, &mut invalid_list, MAX_REPAIRS)
        .map_err(|e| refuse(FERROUS_MIGRATE_E_CORRUPT, format!("settings: {e}")))?;

    // The profile's schema version, as the file states it (0 = written before the marker existed).
    let schema_version = settings.schema_version;
    if schema_version > SCHEMA_VERSION {
        return Err(refuse(
            FERROUS_MIGRATE_E_VERSION,
            format!(
                "this profile was saved by a newer Ferrous (settings schema {schema_version}; this build writes {SCHEMA_VERSION}). Update Ferrous, or start the Qt shell with a fresh profile."
            ),
        ));
    }
    // The same one-time step the egui shell's `Settings::load_or_default` runs, on the document and
    // the parsed settings together: the data the shell applies is what the egui shell would run
    // with, the profile it records carries the current marker, and nothing migrates a second time.
    // `Settings::migration` (the egui shell's session note) is `#[serde(skip)]`, so it never reaches
    // the output.
    let migrated: Vec<(String, String)> = match settings.migrate(&mut doc) {
        Some(change) => change
            .changed
            .iter()
            .map(|(key, value)| migration_entry(key, value))
            .collect(),
        None => Vec::new(),
    };

    let after_parse = serde_json::to_value(&settings).unwrap_or(Value::Null);
    // What the file said versus what the types kept. Compare against the repaired document so a
    // dropped invalid value is listed once (as invalid), not also as unknown.
    let mut unknown = Vec::new();
    let mut defaulted = Vec::new();
    repair::diff(&[], &doc, &after_parse, &mut unknown, &mut defaulted);

    let mut converted = Vec::new();
    unknown.retain(|p| {
        if let Some((_, note)) = repair::CONSUMED.iter().find(|(c, _)| c == p) {
            converted.push((p.clone(), (*note).to_string()));
            false
        } else {
            true
        }
    });

    // The same normalisation the egui shell applies on every load.
    let before = serde_json::to_value(&settings).unwrap_or(Value::Null);
    settings.sanitize();
    let after = serde_json::to_value(&settings).unwrap_or(Value::Null);
    let mut adjusted = Vec::new();
    repair::changed(&[], &before, &after, &mut adjusted);

    let mut invalid: Vec<String> = invalid_list.into_iter().map(|i| i.path).collect();
    // A value the file had but the types rejected must not also read as "defaulted from nothing".
    defaulted.retain(|p| !invalid.contains(p));
    let _ = original;
    tidy(&mut unknown);
    tidy(&mut defaulted);
    tidy(&mut invalid);
    tidy(&mut adjusted);
    converted.sort();

    Ok(Converted {
        settings,
        schema_version,
        migrated,
        unknown,
        defaulted,
        invalid,
        converted,
        adjusted,
        layout_rev: rev as u32,
    })
}

/// The path a migrated setting lives at, and the sentence the plan shows for it. The key names are
/// `SettingsMigration::changed`'s (`ferrous-core`'s log-line spelling).
fn migration_entry(key: &str, value: &str) -> (String, String) {
    let (path, note) = match key {
        "gpu_preview" => (
            "video.gpu_preview",
            "the version-1 default: GPU preview is on (the old build wrote the read-back default \
             off; turn it off in Settings if that was a choice)",
        ),
        "preview_max_fps" => (
            "ui.preview_max_fps",
            "the version-1 default: the preview is capped at 30 fps (the old build wrote 0, \
             uncapped)",
        ),
        "gpu_priority" => (
            "video.gpu_priority",
            "the version-3 default: GPU scheduling priority is off (the old build wrote it on; \
             turn it back on in Settings if you want Ferrous to take the GPU first)",
        ),
        "output" => (
            "output",
            match value {
                "both" => {
                    "the version-2 output mode derived from this profile: one landscape primary \
                     and its vertical companion"
                }
                "vertical" => {
                    "the version-2 output mode derived from this profile: a vertical primary"
                }
                _ => "the version-2 output mode derived from this profile: a landscape primary",
            },
        ),
        other => (other, "this version's default"),
    };
    (path.to_string(), format!("{note}; now {value}"))
}

impl Converted {
    pub fn report(&self) -> Value {
        json!({
            "unknown": self.unknown,
            "defaulted": self.defaulted,
            "invalid": self.invalid,
            "converted": self.converted.iter().map(|(p, n)| json!({ "path": p, "note": n })).collect::<Vec<_>>(),
            "migrated": self.migrated.iter().map(|(p, n)| json!({ "path": p, "note": n })).collect::<Vec<_>>(),
            "adjusted": self.adjusted,
            "schema_version": self.schema_version,
            "current_schema_version": SCHEMA_VERSION,
        })
    }
}
