//! Validation, conflict detection and matching over `settings.hotkeys` rows.

use ferrous_core::{Hotkey, HotkeyAction};
use serde_json::{json, Value};

use crate::keys::{self, Chord, Parsed};

pub(crate) const MAX_ROWS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Hotkeys,
    Pads,
}

impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Self::Hotkeys => "hotkeys",
            Self::Pads => "pads",
        }
    }
}

/// `{ "modifiers": [...], "key": "f9", "canonical": "Ctrl+Shift+F9" }`.
pub fn normalized(c: &Chord) -> Value {
    json!({
        "modifiers": keys::modifier_ids(c.mods),
        "key": keys::key_id(c.key),
        "canonical": keys::canonical(c),
    })
}

fn issue(code: &str, message: impl Into<String>) -> Value {
    json!({ "code": code, "message": message.into() })
}

/// Errors and warnings for a parsed chord (everything except parse failures).
fn chord_findings(p: &Parsed) -> (Vec<Value>, Vec<Value>) {
    let c = &p.chord;
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    if let Some(why) = keys::reserved(c) {
        errors.push(issue(
            "reserved",
            format!("{} can't be used: {why}", keys::canonical(c)),
        ));
    }
    if !keys::registrable_key(c.key) {
        errors.push(issue(
            "unsupported_key",
            format!(
                "Windows can't register {} as a global hotkey. Pick another key.",
                keys::key_name(c.key)
            ),
        ));
    }
    if p.duplicate_modifiers {
        warnings.push(issue(
            "duplicate_modifier",
            "A modifier is written more than once; it counts once.",
        ));
    }
    if c.mods == 0 && keys::is_typing_key(c.key) {
        warnings.push(issue(
            "bare_typing_key",
            format!(
                "{} with no modifier would be taken from every other app while Ferrous runs.",
                keys::key_name(c.key)
            ),
        ));
    }
    if let Some(note) = keys::system_shortcut(c) {
        warnings.push(issue("system_shortcut", note));
    }
    (errors, warnings)
}

/// The full report for one key text.
pub fn validate(text: &str) -> Value {
    match keys::parse(text) {
        Err(e) => json!({
            "valid": false,
            "normalized": Value::Null,
            "errors": [issue(e.code(), e.message())],
            "warnings": [],
        }),
        Ok(p) => {
            let (errors, warnings) = chord_findings(&p);
            json!({
                "valid": errors.is_empty(),
                "normalized": normalized(&p.chord),
                "errors": errors,
                "warnings": warnings,
            })
        }
    }
}

/// One input row after reading.
pub struct Row {
    pub source: Source,
    pub index: usize,
    pub keys: String,
    pub action: Option<HotkeyAction>,
    pub bad: Option<String>,
}

impl Row {
    fn bound(&self) -> bool {
        self.bad.is_none() && !self.keys.trim().is_empty()
    }
}

fn read_rows(json_text: &str, source: Source, what: &str) -> Result<Vec<Row>, String> {
    let v: Value =
        serde_json::from_str(json_text).map_err(|e| format!("{what} is not valid JSON: {e}"))?;
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{what} must be a JSON array"))?;
    if arr.len() > MAX_ROWS {
        return Err(format!("{what} has more than {MAX_ROWS} rows"));
    }
    Ok(arr
        .iter()
        .enumerate()
        .map(|(index, item)| read_row(item, source, index))
        .collect())
}

fn read_row(item: &Value, source: Source, index: usize) -> Row {
    let mk = |keys: String, action, bad| Row {
        source,
        index,
        keys,
        action,
        bad,
    };
    // A SoundPad-shaped object: { "id": ..., "hotkey": ... } (the other fields are ignored).
    if source == Source::Pads && item.get("action").is_none() {
        if let (Some(id), Some(hk)) = (
            item.get("id").and_then(Value::as_str),
            item.get("hotkey").and_then(Value::as_str),
        ) {
            return mk(
                hk.to_string(),
                Some(HotkeyAction::PlaySound {
                    pad: id.to_string(),
                }),
                None,
            );
        }
    }
    match serde_json::from_value::<Hotkey>(item.clone()) {
        Ok(h) => mk(h.keys, Some(h.action), None),
        Err(e) => mk(
            item.get("keys")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            None,
            Some(format!("not a hotkey row: {e}")),
        ),
    }
}

/// Rows of `settings.hotkeys`, then rows of the optional pad list.
pub fn read_all(bindings: &str, pads: Option<&str>) -> Result<Vec<Row>, String> {
    let mut rows = read_rows(bindings, Source::Hotkeys, "bindings_json")?;
    if let Some(p) = pads {
        rows.extend(read_rows(p, Source::Pads, "pads_json")?);
    }
    Ok(rows)
}

fn row_ref(r: &Row) -> Value {
    json!({ "source": r.source.id(), "index": r.index })
}

fn problem(
    kind: &str,
    severity: &str,
    message: String,
    chord: Option<String>,
    rows: &[&Row],
) -> Value {
    json!({
        "kind": kind,
        "severity": severity,
        "message": message,
        "chord": chord,
        "rows": rows.iter().map(|r| row_ref(r)).collect::<Vec<_>>(),
    })
}

/// Conflict report. `ok` is false when any problem has severity `error`.
pub fn conflicts(rows: &[Row]) -> Value {
    let mut problems: Vec<Value> = Vec::new();
    let mut status: Vec<&str> = vec!["ok"; rows.len()];
    let mut canon: Vec<Option<String>> = vec![None; rows.len()];
    let mut parsed: Vec<Option<Parsed>> = vec![None; rows.len()];

    let raise = |status: &mut Vec<&str>, i: usize, to: &'static str| {
        if to == "error" || status[i] == "ok" {
            status[i] = to;
        }
    };

    for (i, r) in rows.iter().enumerate() {
        if let Some(why) = &r.bad {
            raise(&mut status, i, "error");
            problems.push(problem("bad_row", "error", why.clone(), None, &[r]));
            continue;
        }
        if !r.bound() {
            status[i] = "unbound";
            continue;
        }
        match keys::parse(&r.keys) {
            Err(e) => {
                raise(&mut status, i, "error");
                problems.push(problem(
                    "invalid_keys",
                    "error",
                    format!("\"{}\": {}", r.keys.trim(), e.message()),
                    None,
                    &[r],
                ));
            }
            Ok(p) => {
                canon[i] = Some(keys::canonical(&p.chord));
                parsed[i] = Some(p);
                let (errs, warns) = chord_findings(&p);
                for e in errs {
                    raise(&mut status, i, "error");
                    let kind = e["code"].as_str().unwrap_or("invalid").to_string();
                    let msg = e["message"].as_str().unwrap_or("").to_string();
                    problems.push(problem(&kind, "error", msg, canon[i].clone(), &[r]));
                }
                for w in warns {
                    raise(&mut status, i, "warning");
                    let kind = w["code"].as_str().unwrap_or("warning").to_string();
                    let msg = w["message"].as_str().unwrap_or("").to_string();
                    problems.push(problem(&kind, "warning", msg, canon[i].clone(), &[r]));
                }
            }
        }
    }

    // Duplicate chords, in order of first appearance.
    let mut seen: Vec<(Chord, Vec<usize>)> = Vec::new();
    for (i, p) in parsed.iter().enumerate() {
        if let Some(p) = p {
            match seen.iter_mut().find(|(c, _)| *c == p.chord) {
                Some((_, v)) => v.push(i),
                None => seen.push((p.chord, vec![i])),
            }
        }
    }
    for (chord, idx) in seen.iter().filter(|(_, v)| v.len() > 1) {
        let members: Vec<&Row> = idx.iter().map(|i| &rows[*i]).collect();
        let pad = members.iter().any(|r| r.source == Source::Pads);
        let name = keys::canonical(chord);
        let (kind, msg) = if pad {
            (
                "pad_collision",
                format!("{name} is used by a Soundboard pad and by another binding. Only one of them will work."),
            )
        } else {
            (
                "duplicate_chord",
                format!("{name} is bound more than once. Only the first binding will work."),
            )
        };
        for i in idx {
            raise(&mut status, *i, "error");
        }
        problems.push(problem(kind, "error", msg, Some(name), &members));
    }

    // The same action on two different chords.
    let mut by_action: Vec<(&HotkeyAction, Vec<usize>)> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if parsed[i].is_none() {
            continue;
        }
        if let Some(a) = &r.action {
            match by_action.iter_mut().find(|(x, _)| *x == a) {
                Some((_, v)) => v.push(i),
                None => by_action.push((a, vec![i])),
            }
        }
    }
    for (action, idx) in by_action.iter().filter(|(_, v)| v.len() > 1) {
        let mut chords: Vec<Chord> = idx
            .iter()
            .filter_map(|i| parsed[*i].map(|p| p.chord))
            .collect();
        chords.sort_by_key(|c| (c.mods, c.key));
        chords.dedup();
        if chords.len() < 2 {
            continue; // identical chords are already a duplicate_chord problem
        }
        let members: Vec<&Row> = idx.iter().map(|i| &rows[*i]).collect();
        for i in idx {
            raise(&mut status, *i, "warning");
        }
        problems.push(problem(
            "same_action",
            "warning",
            format!(
                "\"{}\" is bound to {} different key combinations. Each one works.",
                action.label(),
                chords.len()
            ),
            None,
            &members,
        ));
    }

    let ok = !problems.iter().any(|p| p["severity"] == "error");
    json!({
        "schema": "ferrous.hotkeys.conflicts/1",
        "ok": ok,
        "problems": problems,
        "rows": rows.iter().enumerate().map(|(i, r)| json!({
            "source": r.source.id(),
            "index": r.index,
            "canonical": canon[i],
            "status": status[i],
        })).collect::<Vec<_>>(),
    })
}

/// A key event for matching.
pub struct Event {
    pub mods: u8,
    pub key: keyboard_types::Code,
    pub pressed: bool,
}

pub fn read_event(text: &str) -> Result<Event, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("event_json is not valid JSON: {e}"))?;
    let obj = v.as_object().ok_or("event_json must be a JSON object")?;
    let key_text = obj
        .get("key")
        .and_then(Value::as_str)
        .ok_or("event_json needs a \"key\" string")?;
    let key = keys::parse_key_name(key_text)
        .ok_or_else(|| format!("event key \"{key_text}\" isn't a key name Ferrous knows"))?;
    let pressed = obj
        .get("pressed")
        .and_then(Value::as_bool)
        .ok_or("event_json needs a \"pressed\" boolean")?;
    let mut mods = 0u8;
    match obj.get("modifiers") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => {
            for m in a {
                let name = m.as_str().ok_or("event modifiers must be strings")?;
                mods |= keys::parse_modifier_name(name).ok_or_else(|| {
                    format!("event modifier \"{name}\" isn't Ctrl, Shift, Alt or Meta")
                })?;
            }
        }
        Some(_) => return Err("event modifiers must be an array of strings".into()),
    }
    Ok(Event { mods, key, pressed })
}

/// Actions whose chord equals the event's. A press fills `pressed`, a release `released`; the other
/// list is empty. A chord bound twice matches twice; every match after the first for a chord has
/// `"shadowed": true` (the OS only registered the first).
pub fn matches(ev: &Event, rows: &[Row]) -> Value {
    let chord = Chord {
        mods: ev.mods,
        key: ev.key,
    };
    let mut hits = Vec::new();
    for r in rows.iter().filter(|r| r.bound()) {
        let Ok(p) = keys::parse(&r.keys) else {
            continue;
        };
        if p.chord != chord {
            continue;
        }
        let Some(action) = &r.action else { continue };
        hits.push(json!({
            "source": r.source.id(),
            "index": r.index,
            "keys": keys::canonical(&p.chord),
            "action": serde_json::to_value(action).unwrap_or(Value::Null),
            "shadowed": !hits.is_empty(),
        }));
    }
    let (pressed, released) = if ev.pressed {
        (hits, Vec::new())
    } else {
        (Vec::new(), hits)
    };
    json!({
        "schema": "ferrous.hotkeys.match/1",
        "chord": normalized(&chord),
        "pressed": pressed,
        "released": released,
    })
}

/// The shipping defaults. There are none: `Settings::default().hotkeys` is empty and the egui shell
/// binds nothing until the user does.
pub fn defaults() -> Vec<Hotkey> {
    ferrous_core::Settings::default().hotkeys
}

/// `{ "modifiers": [...], "key": "..." }` (the shape of `normalized`, extra fields ignored).
pub fn chord_from_parts(text: &str) -> Result<Chord, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("chord JSON is invalid: {e}"))?;
    let key_text = v
        .get("key")
        .and_then(Value::as_str)
        .ok_or("chord JSON needs a \"key\" string")?;
    let key = keys::parse_key_name(key_text)
        .ok_or_else(|| format!("\"{key_text}\" isn't a key name Ferrous knows"))?;
    let mut mods = 0u8;
    if let Some(a) = v.get("modifiers") {
        for m in a.as_array().ok_or("chord modifiers must be an array")? {
            let name = m.as_str().ok_or("chord modifiers must be strings")?;
            mods |= keys::parse_modifier_name(name)
                .ok_or_else(|| format!("\"{name}\" isn't Ctrl, Shift, Alt or Meta"))?;
        }
    }
    Ok(Chord { mods, key })
}
