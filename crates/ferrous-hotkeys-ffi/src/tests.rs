#![allow(deprecated)] // Hyper, Super and Turbo are legacy codes that global-hotkey still parses.

use std::ffi::{c_char, CStr, CString};
use std::str::FromStr;

use ferrous_core::{Hotkey, HotkeyAction};
use global_hotkey::hotkey::{Code as GCode, HotKey, Modifiers};
use serde_json::{json, Value};

use crate::keys::{self, Chord, ParseError, ALT, CTRL, META, SHIFT};
use crate::*;

// ---- helpers -------------------------------------------------------------------------------

fn call(f: unsafe extern "C" fn(*mut *mut c_char) -> i32) -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { f(&mut out) }, 0);
    take(out)
}

fn take(out: *mut c_char) -> Value {
    assert!(!out.is_null());
    let v = serde_json::from_str(unsafe { CStr::from_ptr(out) }.to_str().unwrap()).unwrap();
    unsafe { ferrous_hotkeys_string_free(out) };
    v
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn validate(s: &str) -> Value {
    let s = c(s);
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_hotkeys_validate(s.as_ptr(), &mut out) }, 0);
    take(out)
}

fn format(s: &str) -> Result<Value, String> {
    let s = c(s);
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_hotkeys_format(s.as_ptr(), &mut out) };
    if code == 0 {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        assert_eq!(code, FERROUS_HOTKEYS_E_INVALID);
        Err(last_error())
    }
}

fn last_error() -> String {
    let p = ferrous_hotkeys_last_error();
    assert!(!p.is_null());
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

fn conflicts(bindings: Value, pads: Option<Value>) -> Value {
    let b = c(&bindings.to_string());
    let p = pads.map(|p| c(&p.to_string()));
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_hotkeys_conflicts_json(
            b.as_ptr(),
            p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            &mut out,
        )
    };
    assert_eq!(code, 0, "{}", last_error());
    take(out)
}

fn matched(event: Value, bindings: Value, pads: Option<Value>) -> Value {
    let e = c(&event.to_string());
    let b = c(&bindings.to_string());
    let p = pads.map(|p| c(&p.to_string()));
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_hotkeys_match(
            e.as_ptr(),
            b.as_ptr(),
            p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            &mut out,
        )
    };
    assert_eq!(code, 0, "{}", last_error());
    take(out)
}

fn kinds(report: &Value) -> Vec<String> {
    report["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap().to_string())
        .collect()
}

fn mods_of(m: Modifiers) -> u8 {
    let mut b = 0;
    if m.contains(Modifiers::SHIFT) {
        b |= SHIFT;
    }
    if m.contains(Modifiers::CONTROL) {
        b |= CTRL;
    }
    if m.contains(Modifiers::ALT) {
        b |= ALT;
    }
    if m.contains(Modifiers::META) {
        b |= META;
    }
    b
}

/// The egui shell's parse, applied to the real crate.
fn egui(keys: &str) -> Result<(u8, GCode), String> {
    HotKey::from_str(&keys.replace(' ', ""))
        .map(|h| (mods_of(h.mods), h.key))
        .map_err(|e| e.to_string())
}

// ---- preamble ------------------------------------------------------------------------------

#[test]
fn preamble() {
    assert_eq!(ferrous_hotkeys_abi_version(), 0x10000);
    let v = unsafe { CStr::from_ptr(ferrous_hotkeys_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-hotkeys-ffi "));
    unsafe { ferrous_hotkeys_string_free(std::ptr::null_mut()) };
}

#[test]
fn last_error_survives_success() {
    assert!(format("Ctrl+Banana").is_err());
    let before = last_error();
    assert!(format("Ctrl+R").is_ok());
    assert_eq!(last_error(), before);
}

#[test]
fn null_and_empty_arguments() {
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(ferrous_hotkeys_format(std::ptr::null(), &mut out), -1);
        assert!(out.is_null());
        assert_eq!(ferrous_hotkeys_validate(std::ptr::null(), &mut out), -1);
        assert_eq!(
            ferrous_hotkeys_format(c("F9").as_ptr(), std::ptr::null_mut()),
            -1
        );
        assert_eq!(ferrous_hotkeys_actions_json(std::ptr::null_mut()), -1);
        assert_eq!(ferrous_hotkeys_defaults_json(std::ptr::null_mut()), -1);
        assert_eq!(
            ferrous_hotkeys_conflicts_json(std::ptr::null(), std::ptr::null(), &mut out),
            -1
        );
        assert_eq!(
            ferrous_hotkeys_conflicts_json(c("").as_ptr(), std::ptr::null(), &mut out),
            -1
        );
        assert_eq!(
            ferrous_hotkeys_match(
                std::ptr::null(),
                c("[]").as_ptr(),
                std::ptr::null(),
                &mut out
            ),
            -1
        );
        assert_eq!(
            ferrous_hotkeys_match(
                c("{}").as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                &mut out
            ),
            -1
        );
        // Non-UTF-8.
        let bad = [0xffu8, 0xfe, 0];
        assert_eq!(ferrous_hotkeys_validate(bad.as_ptr().cast(), &mut out), -1);
        assert!(out.is_null());
        // pads_json empty string is "none".
        assert_eq!(
            ferrous_hotkeys_conflicts_json(c("[]").as_ptr(), c("").as_ptr(), &mut out),
            0
        );
        ferrous_hotkeys_string_free(out);
    }
}

#[test]
fn malformed_json_is_invalid_not_a_panic() {
    let mut out = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_hotkeys_conflicts_json(c("{").as_ptr(), std::ptr::null(), &mut out),
            -1
        );
        assert!(last_error().contains("bindings_json is not valid JSON"));
        assert_eq!(
            ferrous_hotkeys_conflicts_json(c("{}").as_ptr(), std::ptr::null(), &mut out),
            -1
        );
        assert!(last_error().contains("must be a JSON array"));
        assert_eq!(
            ferrous_hotkeys_match(
                c("[]").as_ptr(),
                c("[]").as_ptr(),
                std::ptr::null(),
                &mut out
            ),
            -1
        );
        assert_eq!(
            ferrous_hotkeys_match(
                c(r#"{"key":"nope","pressed":true}"#).as_ptr(),
                c("[]").as_ptr(),
                std::ptr::null(),
                &mut out
            ),
            -1
        );
        assert_eq!(
            ferrous_hotkeys_match(
                c(r#"{"key":"f9"}"#).as_ptr(),
                c("[]").as_ptr(),
                std::ptr::null(),
                &mut out
            ),
            -1
        );
    }
    let huge = format!("[{}]", vec!["{}"; model::MAX_ROWS + 1].join(","));
    let h = c(&huge);
    unsafe {
        assert_eq!(
            ferrous_hotkeys_conflicts_json(h.as_ptr(), std::ptr::null(), &mut out),
            -1
        );
    }
}

// ---- catalog -------------------------------------------------------------------------------

#[test]
fn catalog_covers_every_variant_exactly_once() {
    let samples = catalog::samples();
    let mut seen = vec![0; samples.len()];
    for s in &samples {
        seen[catalog::variant_index(s)] += 1;
    }
    assert!(seen.iter().all(|n| *n == 1), "{seen:?}");
    // The sample list is as long as the enum: variant_index is exhaustive, so a new variant would
    // not compile; this checks the highest index is the last sample.
    assert_eq!(
        samples.iter().map(catalog::variant_index).max(),
        Some(samples.len() - 1)
    );

    let cat = call(ferrous_hotkeys_actions_json);
    let entries = cat["actions"].as_array().unwrap();
    assert_eq!(entries.len(), samples.len());
    let mut ids: Vec<&str> = entries.iter().map(|e| e["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), samples.len(), "ids must be unique");
}

#[test]
fn every_catalog_entry_deserialises_into_the_enum() {
    let cat = call(ferrous_hotkeys_actions_json);
    let mut variants = Vec::new();
    for e in cat["actions"].as_array().unwrap() {
        let template = e["template"].clone();
        assert_eq!(template["action"], e["id"]);
        let action: HotkeyAction = serde_json::from_value(template.clone())
            .unwrap_or_else(|err| panic!("{} does not deserialise: {err}", e["id"]));
        // Round trip is verbatim.
        assert_eq!(serde_json::to_value(&action).unwrap(), template);
        // Params in the catalog are exactly the variant's fields.
        let fields: Vec<&str> = template
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|k| *k != "action")
            .collect();
        let params: Vec<&str> = e["params"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        let mut a = fields.clone();
        let mut b = params.clone();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b);
        assert_eq!(e["has_params"], !params.is_empty());
        assert_eq!(e["scope"], "global");
        variants.push(catalog::variant_index(&action));
    }
    variants.sort_unstable();
    assert_eq!(variants, (0..variants.len()).collect::<Vec<_>>());
}

#[test]
fn every_action_has_a_label_and_the_known_parameters() {
    let cat = call(ferrous_hotkeys_actions_json);
    for e in cat["actions"].as_array().unwrap() {
        let label = e["label"].as_str().unwrap();
        assert!(!label.trim().is_empty(), "{e}");
    }
    let by = |id: &str| {
        cat["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        by("switch_scene")["params"],
        json!([{ "name": "scene", "kind": "scene" }])
    );
    assert_eq!(
        by("play_sound")["params"],
        json!([{ "name": "pad", "kind": "soundboard_pad" }])
    );
    assert_eq!(by("play_sound")["listed_in_settings"], false);
    assert_eq!(by("play_sound")["bound_from"], "soundboard_pad");
    assert_eq!(by("toggle_mute")["template"]["channel"], "Mic/Aux");
    assert_eq!(by("toggle_recording")["has_params"], false);
    assert_eq!(by("toggle_recording")["label"], "Start/Stop Recording");
    // `listed_in_settings` follows HotkeyAction::all().
    let listed = HotkeyAction::all().len();
    let flagged = cat["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["listed_in_settings"] == true)
        .count();
    assert_eq!(listed, flagged);
}

// ---- parse / format ------------------------------------------------------------------------

fn canon(s: &str) -> String {
    format(s).unwrap()["canonical"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn format_normalises_case_order_and_spacing() {
    let v = format("ctrl + shift + f9").unwrap();
    assert_eq!(
        v,
        json!({ "modifiers": ["ctrl", "shift"], "key": "f9", "canonical": "Ctrl+Shift+F9" })
    );
    for s in [
        "Ctrl+Shift+F9",
        "shift+ctrl+f9",
        "CONTROL+SHIFT+F9",
        "SHIFT + CTRL + F9",
        "ctrl+SHIFT+f9",
        "Control + Shift + F9",
    ] {
        assert_eq!(canon(s), "Ctrl+Shift+F9", "{s}");
    }
    assert_eq!(canon("Alt+F4"), "Alt+F4");
    assert_eq!(canon("F13"), "F13");
    assert_eq!(canon("f24"), "F24");
    assert_eq!(canon("Ctrl+Alt+Delete"), "Ctrl+Alt+Delete");
    assert_eq!(canon("meta+alt+shift+ctrl+a"), "Ctrl+Shift+Alt+Meta+A");
    assert_eq!(canon("Alt + 1"), "Alt+1");
    assert_eq!(canon("ctrl+shift+KeyR"), "Ctrl+Shift+R");
    assert_eq!(canon("Ctrl+Digit5"), "Ctrl+5");
    assert_eq!(canon("ctrl+numpad1"), "Ctrl+Numpad1");
    assert_eq!(canon("ctrl+arrowup"), "Ctrl+ArrowUp");
    assert_eq!(canon("space"), "Space");
}

#[test]
fn canonical_strings_round_trip() {
    for e in [
        "R",
        "5",
        "F1",
        "F24",
        "Ctrl+R",
        "Ctrl+Shift+Alt+Meta+Z",
        "Alt+Numpad0",
        "Ctrl+ArrowLeft",
        "Shift+Backquote",
        "Ctrl+Equal",
        "Meta+Space",
        "Ctrl+MediaPlayPause",
        "Ctrl+Alt+Delete",
        "Ctrl+PrintScreen",
        "Ctrl+NumpadAdd",
        "F13",
        "Ctrl+PageDown",
    ] {
        let first = canon(e);
        assert_eq!(canon(&first), first, "{e}");
        let v = format(&first).unwrap();
        // The normalized parts reconstruct the same chord.
        let parts = c(&v.to_string());
        let mut out = std::ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_hotkeys_format(parts.as_ptr(), &mut out) },
            0
        );
        assert_eq!(take(out), v, "{e}");
    }
}

#[test]
fn format_accepts_normalized_parts_from_a_qt_key_event() {
    let v = format(r#"{"modifiers":["Control","Shift"],"key":"F9"}"#).unwrap();
    assert_eq!(v["canonical"], "Ctrl+Shift+F9");
    let v = format(r#"{"key":"Return"}"#).unwrap();
    assert_eq!(v["canonical"], "Enter");
    assert!(format(r#"{"modifiers":["ctrl"],"key":"banana"}"#).is_err());
    assert!(format(r#"{"modifiers":["hyperdrive"],"key":"f9"}"#).is_err());
    assert!(format(r#"{"modifiers":["ctrl"]}"#).is_err());
}

#[test]
fn qt_spellings_are_accepted() {
    for (qt, want) in [
        ("Ctrl+Return", "Ctrl+Enter"),
        ("Ctrl+Esc", "Ctrl+Escape"),
        ("Ctrl+Del", "Ctrl+Delete"),
        ("Ctrl+Ins", "Ctrl+Insert"),
        ("Ctrl+PgUp", "Ctrl+PageUp"),
        ("Ctrl+PgDown", "Ctrl+PageDown"),
        ("Ctrl+Up", "Ctrl+ArrowUp"),
        ("Ctrl+Down", "Ctrl+ArrowDown"),
        ("Ctrl+Left", "Ctrl+ArrowLeft"),
        ("Ctrl+Right", "Ctrl+ArrowRight"),
        ("Ctrl+Print", "Ctrl+PrintScreen"),
        ("Ctrl+Backspace", "Ctrl+Backspace"),
        ("Ctrl+MediaNext", "Ctrl+MediaTrackNext"),
        ("Ctrl+MediaPrevious", "Ctrl+MediaTrackPrevious"),
        ("Ctrl+MediaTogglePlayPause", "Ctrl+MediaPlayPause"),
        ("Win+E", "Meta+E"),
        ("Windows+E", "Meta+E"),
        ("Ctrl+Meta+Q", "Ctrl+Meta+Q"),
    ] {
        assert_eq!(canon(qt), want, "{qt}");
    }
}

#[test]
fn every_canonical_name_reparses_under_the_egui_table() {
    // Every key the shell can write is a key the egui shell reads back to the same code.
    for (names, code) in crate::table::KEYS {
        if matches!(
            code,
            keyboard_types::Code::Super | keyboard_types::Code::Hyper | keyboard_types::Code::Turbo
        ) {
            continue;
        }
        let text = keys::canonical(&Chord {
            mods: CTRL,
            key: *code,
        });
        let (m, k) = egui(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!((m, k), (CTRL, *code), "{names:?}");
        let ours = keys::parse(&text).unwrap();
        assert_eq!(
            ours.chord,
            Chord {
                mods: CTRL,
                key: *code
            }
        );
    }
}

/// Spellings the egui shell has accepted (and so may have persisted) must parse here to the same
/// chord. Anything else is a migration bug.
#[test]
fn tolerance_corpus_matches_the_egui_parser() {
    let corpus = [
        // everyday
        "F9",
        "Ctrl+Shift+R",
        "ctrl+shift+r",
        "CTRL+SHIFT+R",
        "Alt + 1",
        "Ctrl + Alt + Delete",
        "F13",
        "f24",
        "Ctrl+F9",
        "Shift+F1",
        "Alt+F4",
        " Ctrl+R",
        "Ctrl+R ",
        "  F9  ",
        // aliases
        "Control+R",
        "Option+R",
        "Command+R",
        "Cmd+R",
        "Super+R",
        "Meta+R",
        "CmdOrCtrl+R",
        "CommandOrControl+R",
        "CommandOrCtrl+R",
        "CmdOrControl+R",
        "Option+Cmd+R",
        // key spellings
        "Ctrl+KeyR",
        "Ctrl+Digit1",
        "Ctrl+1",
        "Ctrl+Numpad1",
        "Ctrl+NumpadAdd",
        "Ctrl+Space",
        "Ctrl+Enter",
        "Ctrl+Escape",
        "Ctrl+Esc",
        "Ctrl+Tab",
        "Ctrl+Backspace",
        "Ctrl+Delete",
        "Ctrl+Del",
        "Ctrl+Insert",
        "Ctrl+Home",
        "Ctrl+End",
        "Ctrl+PageUp",
        "Ctrl+PageDown",
        "Ctrl+ArrowUp",
        "Ctrl+Up",
        "Ctrl+Down",
        "Ctrl+Left",
        "Ctrl+Right",
        "Ctrl+`",
        "Ctrl+-",
        "Ctrl+=",
        "Ctrl+[",
        "Ctrl+]",
        "Ctrl+;",
        "Ctrl+'",
        "Ctrl+,",
        "Ctrl+.",
        "Ctrl+/",
        "Ctrl+\\",
        "Ctrl+Backquote",
        "Ctrl+Minus",
        "Ctrl+Equal",
        "Ctrl+Comma",
        "Ctrl+Period",
        "Ctrl+Slash",
        "Ctrl+Backslash",
        "Ctrl+Semicolon",
        "Ctrl+Quote",
        "Ctrl+BracketLeft",
        "Ctrl+BracketRight",
        "Ctrl+PrintScreen",
        "Ctrl+ScrollLock",
        "Ctrl+Pause",
        "Ctrl+CapsLock",
        "Ctrl+NumLock",
        "Ctrl+ContextMenu",
        "Ctrl+MediaPlayPause",
        "Ctrl+MediaStop",
        "Ctrl+AudioVolumeUp",
        "Ctrl+VolumeUp",
        "Ctrl+VolumeMute",
        // odd but accepted by egui
        "Ctrl+Ctrl+R",
        "Ctrl+Shift+Ctrl+R",
        "Ctrl+Shift+Alt+Super+Meta+R",
        "Super",
        "Hyper",
        "Turbo",
        "F9+",
        "Shift+Shift+F1",
        // rejected by egui as well
        "",
        " ",
        "+",
        "Ctrl+",
        "+R",
        "Ctrl++R",
        "Ctrl+Banana",
        "Banana",
        "Ctrl",
        "Ctrl+Shift",
        "Ctrl+R+S",
        "R+Ctrl",
        "R+S",
        "Ctrl+Alt",
        "Ctrl+Shift+Alt+Meta",
    ];
    for s in corpus {
        match (egui(s), keys::parse_egui(s)) {
            (Ok(want), Ok(got)) => {
                assert_eq!((got.chord.mods, got.chord.key), want, "{s:?}");
                // The tolerant parser agrees on everything egui accepts.
                let ours = keys::parse(s).unwrap_or_else(|e| panic!("{s:?} rejected: {e:?}"));
                assert_eq!((ours.chord.mods, ours.chord.key), want, "{s:?}");
            }
            (Err(_), Err(_)) => {}
            (a, b) => panic!("{s:?}: egui {a:?} vs port {b:?}"),
        }
    }
}

/// Every single token and every modifier+token pair, against the real crate.
#[test]
fn differential_against_global_hotkey() {
    let mut names: Vec<String> = Vec::new();
    for (list, _) in crate::table::KEYS {
        for n in *list {
            names.push((*n).to_string());
            names.push(n.to_lowercase());
        }
    }
    names.extend(
        [
            "Super", "Win", "Ctrl", "Shift", "", " ", "x y", "Ctrl+", "q",
        ]
        .map(String::from),
    );
    for n in &names {
        for prefix in [
            "",
            "Ctrl+",
            "ctrl + shift + ",
            "Alt+Alt+",
            "Cmd+Option+",
            "CmdOrCtrl+",
            "Ctrl+Ctrl+",
        ] {
            let s = format!("{prefix}{n}");
            match (egui(&s), keys::parse_egui(&s)) {
                (Ok(want), Ok(got)) => assert_eq!((got.chord.mods, got.chord.key), want, "{s:?}"),
                (Err(_), Err(_)) => {}
                (a, b) => panic!("{s:?}: egui {a:?} vs port {b:?}"),
            }
        }
    }
}

#[test]
fn key_table_has_not_drifted_from_the_real_crate() {
    // Every upper-case name in the port parses in the real crate to the same code.
    for (list, code) in crate::table::KEYS {
        for n in *list {
            let real = HotKey::from_str(n).unwrap_or_else(|e| panic!("{n}: {e}"));
            assert_eq!(real.key, *code, "{n}");
        }
    }
    // The Windows set: every egui-parsable key's registrability matches the real crate's table.
    // (Registration itself needs Windows; `key_to_vk` is private, so this checks the port's list
    // against the generated copy by count and by spot checks.)
    for ok in [
        GCode::KeyA,
        GCode::F24,
        GCode::Numpad0,
        GCode::Delete,
        GCode::MediaPlayPause,
    ] {
        assert!(keys::registrable_key(ok), "{ok:?}");
    }
    for no in [GCode::Hyper, GCode::Turbo, GCode::Super] {
        assert!(!keys::registrable_key(no), "{no:?}");
    }
}

#[test]
fn invalid_inputs_have_stable_codes_and_messages() {
    let cases = [
        ("", "empty", "Enter a key combination, for example Ctrl+Shift+R."),
        ("   ", "empty", "Enter a key combination, for example Ctrl+Shift+R."),
        (
            "Ctrl+Banana",
            "unknown_key",
            "\"Banana\" isn't a key name Ferrous knows. Use a letter, a digit, F1 to F24, or a key name such as Space or ArrowUp.",
        ),
        (
            "Banana",
            "unknown_key",
            "\"Banana\" isn't a key name Ferrous knows. Use a letter, a digit, F1 to F24, or a key name such as Space or ArrowUp.",
        ),
        ("Ctrl", "modifier_only", "Add a key after the modifiers; modifiers alone aren't a hotkey."),
        ("Ctrl+Shift", "modifier_only", "Add a key after the modifiers; modifiers alone aren't a hotkey."),
        (
            "Ctrl+",
            "empty_token",
            "A key name is missing between two plus signs. Write Equal or NumpadAdd for the plus key itself.",
        ),
        (
            "Ctrl++R",
            "empty_token",
            "A key name is missing between two plus signs. Write Equal or NumpadAdd for the plus key itself.",
        ),
        (
            "R+Ctrl",
            "modifier_after_key",
            "Put the modifiers (Ctrl, Shift, Alt, Meta) before the key, for example Ctrl+Shift+R.",
        ),
        ("Ctrl+R+S", "multiple_keys", "Use only one key besides the modifiers."),
    ];
    for (text, code, msg) in cases {
        let v = validate(text);
        assert_eq!(v["valid"], false, "{text:?}");
        assert_eq!(v["normalized"], Value::Null);
        assert_eq!(v["errors"][0]["code"], code, "{text:?}");
        assert_eq!(v["errors"][0]["message"], msg, "{text:?}");
        let err = format(text).unwrap_err();
        assert_eq!(err, msg, "{text:?}");
    }
    let long = "a".repeat(5000);
    assert_eq!(validate(&long)["errors"][0]["code"], "too_long");
    assert_eq!(keys::parse("").unwrap_err(), ParseError::Empty);
}

#[test]
fn validate_reports_reserved_warnings_and_unsupported_keys() {
    let v = validate("Ctrl+Alt+Delete");
    assert_eq!(v["valid"], false);
    assert_eq!(v["errors"][0]["code"], "reserved");
    assert_eq!(v["normalized"]["canonical"], "Ctrl+Alt+Delete");
    assert_eq!(
        v["errors"][0]["message"],
        "Ctrl+Alt+Delete can't be used: Ctrl+Alt+Delete is the Windows secure attention sequence."
    );
    assert_eq!(validate("win+l")["errors"][0]["code"], "reserved");
    assert_eq!(validate("Meta+L")["valid"], false);
    assert_eq!(validate("Meta+Shift+L")["valid"], true);

    let v = validate("Alt+F4");
    assert_eq!(v["valid"], true);
    assert_eq!(v["warnings"][0]["code"], "system_shortcut");
    assert_eq!(
        validate("Ctrl+Shift+Esc")["warnings"][0]["code"],
        "system_shortcut"
    );

    let v = validate("Ctrl+Ctrl+R");
    assert_eq!(v["valid"], true);
    assert_eq!(v["warnings"][0]["code"], "duplicate_modifier");
    assert_eq!(v["normalized"]["canonical"], "Ctrl+R");

    let v = validate("R");
    assert_eq!(v["valid"], true);
    assert_eq!(v["warnings"][0]["code"], "bare_typing_key");
    assert_eq!(validate("F9")["warnings"], json!([]));
    assert_eq!(validate("F13")["valid"], true);

    // Hyper parses (egui accepts it) but Windows cannot register it.
    let v = validate("Ctrl+Hyper");
    assert_eq!(v["valid"], false);
    assert_eq!(v["errors"][0]["code"], "unsupported_key");

    // Four modifiers are fine; there is no way to have "too many" distinct ones.
    assert_eq!(validate("Ctrl+Shift+Alt+Meta+F9")["valid"], true);
}

// ---- conflicts -----------------------------------------------------------------------------

fn row(keys: &str, action: Value) -> Value {
    let mut v = action;
    v["keys"] = json!(keys);
    v
}

#[test]
fn conflicts_duplicate_chords() {
    let r = conflicts(
        json!([
            row("Ctrl+F9", json!({"action":"toggle_recording"})),
            row("ctrl + f9", json!({"action":"toggle_streaming"})),
            row("F10", json!({"action":"save_replay"})),
        ]),
        None,
    );
    assert_eq!(r["ok"], false);
    assert_eq!(kinds(&r), ["duplicate_chord"]);
    assert_eq!(r["problems"][0]["chord"], "Ctrl+F9");
    assert_eq!(
        r["problems"][0]["rows"],
        json!([{"source":"hotkeys","index":0},{"source":"hotkeys","index":1}])
    );
    assert_eq!(r["rows"][0]["status"], "error");
    assert_eq!(r["rows"][2]["status"], "ok");
    assert_eq!(r["rows"][2]["canonical"], "F10");
}

#[test]
fn conflicts_same_action_twice_is_a_warning() {
    let r = conflicts(
        json!([
            row("F9", json!({"action":"switch_scene","scene":"Game"})),
            row("F10", json!({"action":"switch_scene","scene":"Game"})),
            row("F11", json!({"action":"switch_scene","scene":"Chat"})),
        ]),
        None,
    );
    assert_eq!(r["ok"], true);
    assert_eq!(kinds(&r), ["same_action"]);
    assert_eq!(r["problems"][0]["severity"], "warning");
    assert_eq!(r["problems"][0]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(r["rows"][0]["status"], "warning");
    assert_eq!(r["rows"][2]["status"], "ok");
}

#[test]
fn conflicts_reserved_invalid_and_unbound() {
    let r = conflicts(
        json!([
            row("Ctrl+Alt+Delete", json!({"action":"transition"})),
            row("Ctrl+Banana", json!({"action":"save_replay"})),
            row("", json!({"action":"stop_all_sounds"})),
            row("  ", json!({"action":"toggle_recording"})),
            {"action": "no_such_action", "keys": "F5"},
            "not an object",
        ]),
        None,
    );
    assert_eq!(r["ok"], false);
    assert_eq!(
        kinds(&r),
        ["reserved", "invalid_keys", "bad_row", "bad_row"]
    );
    let status: Vec<&str> = r["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        status,
        ["error", "error", "unbound", "unbound", "error", "error"]
    );
}

#[test]
fn conflicts_pad_collisions_and_pad_shapes() {
    let bindings = json!([row("Ctrl+1", json!({"action":"toggle_recording"}))]);
    // SoundPad-shaped rows (extra fields ignored) and Hotkey-shaped rows both work.
    let pads = json!([
        {"id":"pad-a","name":"Airhorn","hotkey":"ctrl+1","volume":1.0},
        {"id":"pad-b","hotkey":""},
        {"id":"pad-c","hotkey":"Ctrl+2"},
        {"keys":"Ctrl+2","action":"play_sound","pad":"pad-d"},
    ]);
    let r = conflicts(bindings.clone(), Some(pads));
    assert_eq!(r["ok"], false);
    assert_eq!(kinds(&r), ["pad_collision", "pad_collision"]);
    assert_eq!(
        r["problems"][0]["rows"],
        json!([{"source":"hotkeys","index":0},{"source":"pads","index":0}])
    );
    assert_eq!(
        r["problems"][1]["rows"],
        json!([{"source":"pads","index":2},{"source":"pads","index":3}])
    );
    let unbound = r["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["source"] == "pads" && x["index"] == 1)
        .unwrap()
        .clone();
    assert_eq!(unbound["status"], "unbound");

    // No collision when the pad is elsewhere.
    let r = conflicts(bindings, Some(json!([{"id":"p","hotkey":"Ctrl+3"}])));
    assert_eq!(r["ok"], true);
    assert_eq!(kinds(&r), Vec::<String>::new());
    // A pad bound both in the list and on the pad.
    let r = conflicts(
        json!([row("Ctrl+4", json!({"action":"play_sound","pad":"p"}))]),
        Some(json!([{"id":"p","hotkey":"Ctrl+4"}])),
    );
    assert_eq!(kinds(&r), ["pad_collision"]);
}

#[test]
fn conflicts_clean_list_and_empty_list() {
    assert_eq!(conflicts(json!([]), None)["ok"], true);
    let r = conflicts(
        json!([
            row("Ctrl+Shift+R", json!({"action":"toggle_recording"})),
            row("Ctrl+Shift+S", json!({"action":"toggle_streaming"})),
            row("F9", json!({"action":"toggle_mute","channel":"Mic/Aux"})),
        ]),
        None,
    );
    assert_eq!(r["ok"], true);
    assert!(r["problems"].as_array().unwrap().is_empty());
}

#[test]
fn conflicts_accepts_what_the_core_serialises() {
    let list = vec![
        Hotkey {
            keys: "F9".into(),
            action: HotkeyAction::SaveReplay,
        },
        Hotkey {
            keys: "F10".into(),
            action: HotkeyAction::ToggleSourceVisibility {
                scene: "S".into(),
                source: "Cam".into(),
            },
        },
    ];
    let r = conflicts(serde_json::to_value(&list).unwrap(), None);
    assert_eq!(r["ok"], true);
    assert_eq!(r["rows"][1]["canonical"], "F10");
}

// ---- matching ------------------------------------------------------------------------------

fn bindings() -> Value {
    json!([
        row("Ctrl+Shift+R", json!({"action":"toggle_recording"})),
        row("F9", json!({"action":"switch_scene","scene":"Game"})),
        row("Ctrl+1", json!({"action":"play_sound","pad":"p1"})),
        row("Ctrl+Banana", json!({"action":"save_replay"})),
        row("", json!({"action":"stop_all_sounds"})),
    ])
}

#[test]
fn match_press_and_release() {
    let down = matched(
        json!({"modifiers":["ctrl","shift"],"key":"r","pressed":true}),
        bindings(),
        None,
    );
    assert_eq!(down["chord"]["canonical"], "Ctrl+Shift+R");
    assert_eq!(down["released"], json!([]));
    let hit = &down["pressed"][0];
    assert_eq!(hit["action"], json!({"action":"toggle_recording"}));
    assert_eq!(hit["index"], 0);
    assert_eq!(hit["source"], "hotkeys");
    assert_eq!(hit["keys"], "Ctrl+Shift+R");
    assert_eq!(hit["shadowed"], false);

    let up = matched(
        json!({"modifiers":["Shift","Control"],"key":"R","pressed":false}),
        bindings(),
        None,
    );
    assert_eq!(up["pressed"], json!([]));
    assert_eq!(
        up["released"][0]["action"],
        json!({"action":"toggle_recording"})
    );

    let scene = matched(json!({"key":"f9","pressed":true}), bindings(), None);
    assert_eq!(
        scene["pressed"][0]["action"],
        json!({"action":"switch_scene","scene":"Game"})
    );
}

#[test]
fn match_is_exact_on_modifiers_and_skips_bad_rows() {
    for ev in [
        json!({"modifiers":["ctrl"],"key":"r","pressed":true}),
        json!({"modifiers":["ctrl","shift","alt"],"key":"r","pressed":true}),
        json!({"modifiers":[],"key":"r","pressed":true}),
        json!({"modifiers":["ctrl"],"key":"banana_unused","pressed":true}),
    ] {
        if ev["key"] == "banana_unused" {
            continue;
        }
        let m = matched(ev, bindings(), None);
        assert_eq!(m["pressed"], json!([]));
        assert_eq!(m["released"], json!([]));
    }
    // F5 has no binding; the unparseable and empty rows never match anything.
    let m = matched(json!({"key":"f5","pressed":true}), bindings(), None);
    assert_eq!(m["pressed"], json!([]));
}

#[test]
fn match_includes_pad_rows_and_flags_shadowed_duplicates() {
    let pads = json!([{"id":"p9","hotkey":"Ctrl+9"}, {"id":"p1b","hotkey":"ctrl+1"}]);
    let m = matched(
        json!({"modifiers":["ctrl"],"key":"1","pressed":true}),
        bindings(),
        Some(pads.clone()),
    );
    let hits = m["pressed"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["action"], json!({"action":"play_sound","pad":"p1"}));
    assert_eq!(hits[0]["shadowed"], false);
    assert_eq!(hits[1]["source"], "pads");
    assert_eq!(hits[1]["index"], 1);
    assert_eq!(hits[1]["shadowed"], true);
    let m = matched(
        json!({"modifiers":["ctrl"],"key":"Digit9","pressed":false}),
        json!([]),
        Some(pads),
    );
    assert_eq!(
        m["released"][0]["action"],
        json!({"action":"play_sound","pad":"p9"})
    );
}

#[test]
fn match_accepts_qt_and_code_spellings_in_events() {
    let b = json!([row("Ctrl+Enter", json!({"action":"transition"}))]);
    for key in ["enter", "Return", "Enter"] {
        let m = matched(
            json!({"modifiers":["control"],"key":key,"pressed":true}),
            b.clone(),
            None,
        );
        assert_eq!(m["pressed"].as_array().unwrap().len(), 1, "{key}");
    }
}

// ---- defaults ------------------------------------------------------------------------------

#[test]
fn defaults_are_valid_and_conflict_free() {
    let v = call(ferrous_hotkeys_defaults_json);
    let list: Vec<Hotkey> = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(list, ferrous_core::Settings::default().hotkeys);
    assert!(list.is_empty(), "the egui shell ships no default hotkeys");
    let r = conflicts(v, None);
    assert_eq!(r["ok"], true);
    assert!(r["problems"].as_array().unwrap().is_empty());
}

#[test]
fn defaults_validation_would_catch_a_bad_default() {
    // The same check `defaults_json` runs, on a deliberately bad list.
    let rows = model::read_all(
        &json!([row("Ctrl+Alt+Delete", json!({"action":"transition"}))]).to_string(),
        None,
    )
    .unwrap();
    assert!(!model::conflicts(&rows)["problems"]
        .as_array()
        .unwrap()
        .is_empty());
}

// ---- misc ----------------------------------------------------------------------------------

#[test]
fn ids_are_stable_lowercase_names() {
    assert_eq!(keys::key_id(keyboard_types::Code::F9), "f9");
    assert_eq!(keys::key_id(keyboard_types::Code::KeyR), "r");
    assert_eq!(keys::key_id(keyboard_types::Code::Digit1), "1");
    assert_eq!(keys::key_id(keyboard_types::Code::ArrowUp), "arrowup");
    assert_eq!(
        keys::key_id(keyboard_types::Code::MediaPlayPause),
        "mediaplaypause"
    );
    assert_eq!(
        keys::modifier_ids(META | ALT | SHIFT | CTRL),
        ["ctrl", "shift", "alt", "meta"]
    );
}

#[test]
fn stray_nul_in_strings_does_not_panic() {
    // Interior NULs cannot cross a C string; the output path drops them rather than fail.
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { strings::write_string(&mut out, "a\0b") }, 0);
    assert_eq!(unsafe { CStr::from_ptr(out) }.to_str().unwrap(), "ab");
    unsafe { ferrous_hotkeys_string_free(out) };
}

#[test]
fn table_sizes_match_the_readme() {
    assert_eq!(crate::table::KEYS.len(), 216);
    assert_eq!(crate::table::WINDOWS_KEYS.len(), 139);
    for (_, code) in crate::table::KEYS {
        let _ = keys::registrable_key(*code);
    }
}
