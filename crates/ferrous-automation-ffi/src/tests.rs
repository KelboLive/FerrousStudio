//! The ABI as the shell uses it: a config document, a stream of events and a state that is carried
//! forward and persisted.
//!
//! Every test goes through the exported functions, so the JSON shapes, the codes and the state
//! plumbing are covered together with the rules.

use std::ffi::{c_char, CStr, CString};

use serde_json::{json, Value};

use crate::*;

// ---- helpers ---------------------------------------------------------------------------------

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    // SAFETY: produced by the library under test.
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_automation_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_automation_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// The default document, as the shell would have saved it.
fn default_config() -> String {
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_automation_config_json(&mut out) };
    assert_eq!(code, FERROUS_AUTOMATION_OK, "{}", last_error());
    take(out)
}

fn validate(text: &str) -> Value {
    let text = c(text);
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_automation_validate_json(text.as_ptr(), &mut out) };
    assert_eq!(code, FERROUS_AUTOMATION_OK, "{}", last_error());
    serde_json::from_str(&take(out)).unwrap()
}

fn eval_text(config: &str, event: &str, state: Option<&str>) -> String {
    let config = c(config);
    let event = c(event);
    let state = state.map(c);
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_automation_evaluate_json(
            config.as_ptr(),
            event.as_ptr(),
            state.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            &mut out,
        )
    };
    assert_eq!(code, FERROUS_AUTOMATION_OK, "{}", last_error());
    take(out)
}

fn eval_code(config: &str, event: &str, state: Option<&str>) -> (i32, Option<Value>) {
    let config = c(config);
    let event = c(event);
    let state = state.map(c);
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_automation_evaluate_json(
            config.as_ptr(),
            event.as_ptr(),
            state.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            &mut out,
        )
    };
    let value = (!out.is_null()).then(|| serde_json::from_str(&take(out)).unwrap());
    (code, value)
}

fn eval(config: &str, event: Value, state: Option<&Value>) -> Value {
    let state_text = state.map(Value::to_string);
    serde_json::from_str(&eval_text(
        config,
        &event.to_string(),
        state_text.as_deref(),
    ))
    .unwrap()
}

/// Evaluates one event, keeps the returned state and returns the result.
fn step(config: &str, event: Value, state: &mut Option<Value>) -> Value {
    let out = eval(config, event, state.as_ref());
    *state = Some(out["state"].clone());
    out
}

fn config(rules: Value) -> String {
    json!({ "schema": "ferrous.automation/1", "rules": rules }).to_string()
}

fn rule(id: &str, trigger: Value, action: Value) -> Value {
    json!({ "id": id, "trigger": trigger, "action": action })
}

fn rule_cd(id: &str, trigger: Value, action: Value, cooldown_secs: u32) -> Value {
    json!({
        "id": id, "trigger": trigger, "action": action, "cooldown_secs": cooldown_secs,
    })
}

fn ids(result: &Value) -> Vec<String> {
    result["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["rule_id"].as_str().unwrap().to_string())
        .collect()
}

fn tick(now_ms: u64) -> Value {
    json!({ "now_ms": now_ms, "kind": "tick" })
}

fn tick_at(now_ms: u64, day: u64, minutes: u32) -> Value {
    json!({
        "now_ms": now_ms, "kind": "tick", "local_day": day, "local_minutes": minutes,
    })
}

fn notify(text: &str) -> Value {
    json!({ "type": "notify", "text": text })
}

fn warnings(result: &Value) -> Vec<String> {
    result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect()
}

// ---- configuration ---------------------------------------------------------------------------

#[test]
fn the_default_document_is_empty_and_valid() {
    let text = default_config();
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["schema"], "ferrous.automation/1");
    assert_eq!(doc["rules"], json!([]));
    // A struct, not a map: the schema is written first for a human reading the file.
    assert!(text.find("\"schema\"").unwrap() < text.find("\"rules\"").unwrap());
    let report = validate(&text);
    assert_eq!(report["ok"], true);
    assert_eq!(report["errors"], json!([]));
    // An empty rule list is allowed everywhere.
    let out = eval(&text, tick(0), None);
    assert!(ids(&out).is_empty());
}

#[test]
fn validate_reports_paths_and_codes() {
    let report = validate(
        r#"{"schema":"ferrous.automation/1","rules":[
            {"id":"a","trigger":{"type":"every","minutes":0},"action":{"type":"none"}},
            {"id":"a","trigger":{"type":"daily","at":"24:00"},"action":{"type":"none"}},
            {"id":"b","trigger":{"type":"on_output","output":"tv","state":"start"},
             "action":{"type":"nope"}},
            {"id":"c","trigger":{"type":"on_startup"},"action":{"type":"notify","text":""}}
        ]}"#,
    );
    assert_eq!(report["ok"], false);
    let paths: Vec<&str> = report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"rules[0].trigger.minutes"), "{paths:?}");
    assert!(paths.contains(&"rules[1].trigger.at"), "{paths:?}");
    assert!(paths.contains(&"rules[2].trigger.output"), "{paths:?}");
    assert!(paths.contains(&"rules[2].action.type"), "{paths:?}");
    assert!(paths.contains(&"rules[3].action.text"), "{paths:?}");
    let codes: Vec<&str> = report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"range"), "{codes:?}");
    assert!(codes.contains(&"bad_time"), "{codes:?}");
    assert!(codes.contains(&"bad_output"), "{codes:?}");
    assert!(codes.contains(&"bad_action"), "{codes:?}");
}

#[test]
fn a_duplicate_id_is_an_error_and_the_first_rule_wins() {
    let cfg = config(json!([
        rule("x", json!({"type": "on_startup"}), notify("first")),
        rule("x", json!({"type": "on_startup"}), notify("second")),
    ]));
    let report = validate(&cfg);
    assert_eq!(report["ok"], false);
    assert_eq!(report["errors"][0]["path"], "rules[1].id");
    assert_eq!(report["errors"][0]["code"], "duplicate_id");
    let mut state = None;
    let out = step(&cfg, json!({"now_ms": 1, "kind": "startup"}), &mut state);
    assert_eq!(out["actions"][0]["action"]["text"], "first");
}

#[test]
fn malformed_documents_are_results_for_validate_and_errors_for_evaluate() {
    let report = validate("{");
    assert_eq!(report["ok"], false);
    assert_eq!(report["errors"][0]["code"], "malformed_json");
    let report = validate(r#"{"schema":"ferrous.automation/2"}"#);
    assert_eq!(report["errors"][0]["code"], "schema");

    for (cfg, code) in [
        ("{", FERROUS_AUTOMATION_E_MALFORMED),
        ("[]", FERROUS_AUTOMATION_E_MALFORMED),
        (
            r#"{"schema":"ferrous.automation/2"}"#,
            FERROUS_AUTOMATION_E_SCHEMA,
        ),
        (r#"{"rules":{}}"#, FERROUS_AUTOMATION_E_MALFORMED),
    ] {
        let (got, _) = eval_code(cfg, "{\"now_ms\":1,\"kind\":\"tick\"}", None);
        assert_eq!(got, code, "{cfg}");
    }
}

#[test]
fn a_bad_rule_is_skipped_with_a_warning_not_an_error() {
    let cfg = config(json!([
        rule("bad", json!({"type": "every", "minutes": 0}), notify("x")),
        rule("good", json!({"type": "on_startup"}), notify("ok")),
    ]));
    let mut state = None;
    let out = step(&cfg, json!({"now_ms": 1, "kind": "startup"}), &mut state);
    assert_eq!(ids(&out), ["good"]);
    let notes = warnings(&out);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("rules[0].trigger.minutes"), "{notes:?}");
}

// ---- triggers --------------------------------------------------------------------------------

#[test]
fn every_fires_one_interval_after_the_first_tick() {
    let cfg = config(json!([rule(
        "e",
        json!({"type": "every", "minutes": 30}),
        notify("hi")
    )]));
    let mut state = None;

    // The first tick only starts the timer.
    let out = step(&cfg, tick(0), &mut state);
    assert!(ids(&out).is_empty());
    // Other events do not evaluate time triggers at all.
    let out = step(
        &cfg,
        json!({"now_ms": 59_000, "kind": "output", "output": "recording", "active": true}),
        &mut state,
    );
    assert!(ids(&out).is_empty());
    let out = step(&cfg, tick(29 * 60_000), &mut state);
    assert!(ids(&out).is_empty());
    // At exactly the interval it fires, and not again on the same tick.
    let out = step(&cfg, tick(30 * 60_000), &mut state);
    assert_eq!(ids(&out), ["e"]);
    let out = step(&cfg, tick(30 * 60_000), &mut state);
    assert!(ids(&out).is_empty());
    let out = step(&cfg, tick(59 * 60_000), &mut state);
    assert!(ids(&out).is_empty());
    let out = step(&cfg, tick(60 * 60_000), &mut state);
    assert_eq!(ids(&out), ["e"]);
}

#[test]
fn daily_fires_at_the_boundary_once_per_local_day() {
    let cfg = config(json!([rule(
        "morning",
        json!({"type": "daily", "at": "09:30"}),
        notify("good morning")
    )]));
    let mut state = None;
    let out = step(&cfg, tick_at(0, 100, 569), &mut state);
    assert!(ids(&out).is_empty(), "09:29 is before 09:30");
    let out = step(&cfg, tick_at(60_000, 100, 570), &mut state);
    assert_eq!(ids(&out), ["morning"], "09:30 fires");
    let out = step(&cfg, tick_at(120_000, 100, 600), &mut state);
    assert!(ids(&out).is_empty(), "same local day, already fired");
    let out = step(&cfg, tick_at(180_000, 100, 1), &mut state);
    assert!(ids(&out).is_empty(), "still the same day");
    let out = step(&cfg, tick_at(240_000, 101, 569), &mut state);
    assert!(ids(&out).is_empty(), "the next day, before 09:30");
    let out = step(&cfg, tick_at(300_000, 101, 570), &mut state);
    assert_eq!(ids(&out), ["morning"], "the next day, 09:30");
}

#[test]
fn daily_needs_the_local_wall_clock() {
    let cfg = config(json!([rule(
        "d",
        json!({"type": "daily", "at": "00:00"}),
        notify("x")
    )]));
    let out = eval(&cfg, tick(1000), None);
    assert!(ids(&out).is_empty());
    assert!(
        warnings(&out)
            .iter()
            .any(|w| w.contains("local_day") && w.contains("local_minutes")),
        "{:?}",
        warnings(&out)
    );
}

#[test]
fn on_output_is_edge_triggered_not_level_triggered() {
    let cfg = config(json!([
        rule(
            "start",
            json!({"type": "on_output", "output": "recording", "state": "start"}),
            notify("recording started")
        ),
        rule(
            "stop",
            json!({"type": "on_output", "output": "recording", "state": "stop"}),
            notify("recording stopped")
        ),
    ]));
    let mut state = None;
    let output = |now, active| json!({"now_ms": now, "kind": "output", "output": "recording", "active": active});

    // The first event is the baseline, never an action.
    let out = step(&cfg, output(1_000, true), &mut state);
    assert!(
        ids(&out).is_empty(),
        "first run only establishes the baseline"
    );
    let out = step(&cfg, output(2_000, true), &mut state);
    assert!(ids(&out).is_empty(), "the level is unchanged");
    let out = step(&cfg, output(3_000, false), &mut state);
    assert_eq!(ids(&out), ["stop"]);
    let out = step(&cfg, output(4_000, false), &mut state);
    assert!(ids(&out).is_empty());
    let out = step(&cfg, output(5_000, true), &mut state);
    assert_eq!(ids(&out), ["start"]);
    // Another output's change does not fire a recording rule.
    let out = step(
        &cfg,
        json!({"now_ms": 6_000, "kind": "output", "output": "streaming", "active": true}),
        &mut state,
    );
    assert!(ids(&out).is_empty());
}

#[test]
fn on_scene_fires_only_when_the_scene_changes() {
    let cfg = config(json!([rule(
        "brb",
        json!({"type": "on_scene", "scene": "BRB"}),
        notify("back in a minute")
    )]));
    let mut state = None;
    let scene = |now, name| json!({"now_ms": now, "kind": "scene", "scene": name});
    let out = step(&cfg, scene(1_000, "Game"), &mut state);
    assert!(
        ids(&out).is_empty(),
        "first run only establishes the baseline"
    );
    let out = step(&cfg, scene(2_000, "Game"), &mut state);
    assert!(ids(&out).is_empty(), "the level is unchanged");
    let out = step(&cfg, scene(3_000, "BRB"), &mut state);
    assert_eq!(ids(&out), ["brb"]);
    let out = step(&cfg, scene(4_000, "BRB"), &mut state);
    assert!(
        ids(&out).is_empty(),
        "repeating the same scene is not an edge"
    );
    let out = step(&cfg, scene(5_000, "Game"), &mut state);
    assert!(ids(&out).is_empty());
    let out = step(&cfg, scene(6_000, "BRB"), &mut state);
    assert_eq!(
        ids(&out),
        ["brb"],
        "a later return to the scene is a new edge"
    );
}

#[test]
fn on_startup_fires_on_the_startup_event() {
    let cfg = config(json!([rule(
        "hello",
        json!({"type": "on_startup"}),
        notify("welcome back")
    )]));
    let mut state = None;
    // A tick or a scene change is not a startup.
    let out = step(&cfg, tick(1_000), &mut state);
    assert!(ids(&out).is_empty());
    let out = step(
        &cfg,
        json!({"now_ms": 2_000, "kind": "scene", "scene": "Game"}),
        &mut state,
    );
    assert!(ids(&out).is_empty());
    let out = step(
        &cfg,
        json!({"now_ms": 3_000, "kind": "startup"}),
        &mut state,
    );
    assert_eq!(ids(&out), ["hello"]);
}

#[test]
fn startup_clears_the_observed_levels_so_the_next_one_is_a_baseline() {
    let cfg = config(json!([
        rule(
            "start",
            json!({"type": "on_output", "output": "streaming", "state": "start"}),
            notify("live")
        ),
        rule("hello", json!({"type": "on_startup"}), notify("hi")),
    ]));
    let mut state = None;
    let out = step(
        &cfg,
        json!({"now_ms": 1_000, "kind": "output", "output": "streaming", "active": false}),
        &mut state,
    );
    assert!(ids(&out).is_empty());
    // A launch: streaming is still off, but that must be a baseline, not a stop/start edge.
    let out = step(
        &cfg,
        json!({"now_ms": 2_000, "kind": "startup"}),
        &mut state,
    );
    assert_eq!(ids(&out), ["hello"]);
    let out = step(
        &cfg,
        json!({"now_ms": 3_000, "kind": "output", "output": "streaming", "active": false}),
        &mut state,
    );
    assert!(
        ids(&out).is_empty(),
        "the first observation after startup is a baseline"
    );
    let out = step(
        &cfg,
        json!({"now_ms": 4_000, "kind": "output", "output": "streaming", "active": true}),
        &mut state,
    );
    assert_eq!(ids(&out), ["start"]);
}

#[test]
fn on_watchdog_fires_when_the_incident_kind_changes() {
    let cfg = config(json!([
        rule(
            "fps",
            json!({"type": "on_watchdog", "kind": "low_fps"}),
            notify("fps is low")
        ),
        rule(
            "render",
            json!({"type": "on_watchdog", "kind": "render_overrun"}),
            notify("render is late")
        ),
    ]));
    let mut state = None;
    let watchdog = |now, kind| json!({"now_ms": now, "kind": "watchdog", "watchdog_kind": kind});
    let out = step(&cfg, watchdog(1_000, "low_fps"), &mut state);
    assert!(
        ids(&out).is_empty(),
        "first run only establishes the baseline"
    );
    let out = step(&cfg, watchdog(2_000, "low_fps"), &mut state);
    assert!(
        ids(&out).is_empty(),
        "the same incident is a level, not a new edge"
    );
    let out = step(&cfg, watchdog(3_000, "render_overrun"), &mut state);
    assert_eq!(ids(&out), ["render"]);
    let out = step(&cfg, watchdog(4_000, "low_fps"), &mut state);
    assert_eq!(ids(&out), ["fps"]);
}

#[test]
fn multiple_rules_fire_in_config_order() {
    let cfg = config(json!([
        rule("b", json!({"type": "on_startup"}), notify("b")),
        rule("a", json!({"type": "on_startup"}), notify("a")),
        rule("c", json!({"type": "on_startup"}), notify("c")),
    ]));
    let mut state = None;
    let out = step(
        &cfg,
        json!({"now_ms": 1_000, "kind": "startup"}),
        &mut state,
    );
    assert_eq!(ids(&out), ["b", "a", "c"]);
    for (i, entry) in out["actions"].as_array().unwrap().iter().enumerate() {
        assert_eq!(entry["rule_name"], ["b", "a", "c"][i]);
        assert_eq!(entry["action"]["type"], "notify");
    }
}

// ---- cooldowns and disabled rules ------------------------------------------------------------

#[test]
fn cooldown_suppresses_repeats_but_not_forever() {
    let cfg = config(json!([rule_cd(
        "b",
        json!({"type": "on_scene", "scene": "B"}),
        notify("b"),
        60
    )]));
    let mut state = None;
    let scene = |now, name| json!({"now_ms": now, "kind": "scene", "scene": name});
    let _ = step(&cfg, scene(0, "A"), &mut state);
    let out = step(&cfg, scene(1_000, "B"), &mut state);
    assert_eq!(ids(&out), ["b"]);
    let _ = step(&cfg, scene(2_000, "A"), &mut state);
    let out = step(&cfg, scene(3_000, "B"), &mut state);
    assert!(ids(&out).is_empty(), "inside the cooldown");
    let _ = step(&cfg, scene(4_000, "A"), &mut state);
    let out = step(&cfg, scene(61_000, "B"), &mut state);
    assert_eq!(ids(&out), ["b"], "the cooldown has elapsed");
}

#[test]
fn a_cooldown_survives_a_restart() {
    let cfg = config(json!([rule_cd(
        "b",
        json!({"type": "on_startup"}),
        notify("b"),
        3600
    )]));
    let mut state = None;
    let out = step(
        &cfg,
        json!({"now_ms": 1_000, "kind": "startup"}),
        &mut state,
    );
    assert_eq!(ids(&out), ["b"]);
    // The shell persists the state, restarts, and evaluates again with it.
    let saved = state.clone().unwrap();
    let out = eval(
        &cfg,
        json!({"now_ms": 2_000, "kind": "startup"}),
        Some(&saved),
    );
    assert!(
        ids(&out).is_empty(),
        "the cooldown is in the persisted state"
    );
}

#[test]
fn disabled_rules_never_fire() {
    let cfg = config(json!([
        json!({
            "id": "off", "enabled": false,
            "trigger": {"type": "on_startup"}, "action": {"type": "none"},
        }),
        rule("on", json!({"type": "on_startup"}), notify("on")),
    ]));
    let mut state = None;
    let out = step(
        &cfg,
        json!({"now_ms": 1_000, "kind": "startup"}),
        &mut state,
    );
    assert_eq!(ids(&out), ["on"]);
}

// ---- state and determinism -------------------------------------------------------------------

#[test]
fn state_is_the_tag_the_shell_persists() {
    let cfg = config(json!([
        rule(
            "start",
            json!({"type": "on_output", "output": "recording", "state": "start"}),
            notify("x")
        ),
        rule("e", json!({"type": "every", "minutes": 1}), notify("y")),
        rule("d", json!({"type": "daily", "at": "00:00"}), notify("z")),
    ]));
    let mut state = None;
    let out = step(
        &cfg,
        json!({"now_ms": 10_000, "kind": "output", "output": "recording", "active": true}),
        &mut state,
    );
    let saved = &out["state"];
    assert_eq!(saved["schema"], "ferrous.automation-state/1");
    assert_eq!(saved["now_ms"], 10_000);
    assert_eq!(saved["outputs"]["recording"], true);
    assert_eq!(
        saved["rules"]["e"]["last_every_ms"],
        serde_json::Value::Null
    );

    let out = step(&cfg, tick_at(70_000, 10, 0), &mut state);
    assert_eq!(ids(&out).len(), 1);
    assert_eq!(out["state"]["rules"]["e"]["last_every_ms"], 70_000);
    assert_eq!(out["state"]["rules"]["d"]["last_daily_day"], 10);
}

#[test]
fn state_for_a_removed_rule_is_pruned() {
    let cfg = config(json!([rule(
        "e",
        json!({"type": "every", "minutes": 1}),
        notify("x")
    )]));
    let mut state = None;
    let _ = step(&cfg, tick(0), &mut state);
    let out = step(&cfg, tick(60_000), &mut state);
    assert!(out["state"]["rules"]["e"].is_object());

    let without = config(json!([]));
    let out = eval(&without, tick(120_000), state.as_ref());
    assert_eq!(out["state"]["rules"], json!({}));
}

#[test]
fn time_going_backwards_changes_nothing() {
    let cfg = config(json!([rule(
        "e",
        json!({"type": "every", "minutes": 1}),
        notify("x")
    )]));
    let mut state = None;
    let _ = step(&cfg, tick(100_000), &mut state);
    let before = state.clone().unwrap();
    let out = eval(&cfg, tick(50_000), Some(&before));
    assert!(ids(&out).is_empty());
    assert_eq!(out["state"], before);
    assert!(warnings(&out)[0].contains("before"), "{:?}", warnings(&out));
}

#[test]
fn the_same_inputs_replay_byte_for_byte() {
    let cfg = config(json!([
        rule(
            "s",
            json!({"type": "on_scene", "scene": "Game"}),
            notify("go")
        ),
        rule_cd(
            "b",
            json!({"type": "on_scene", "scene": "BRB"}),
            notify("brb"),
            5
        ),
        rule("e", json!({"type": "every", "minutes": 2}), notify("tick")),
        rule("d", json!({"type": "daily", "at": "12:00"}), notify("noon")),
    ]));
    let run = || {
        let mut state = None;
        let mut out = Vec::new();
        for event in [
            tick_at(0, 5, 0),
            json!({"now_ms": 1_000, "kind": "scene", "scene": "Game"}),
            tick_at(120_000, 5, 2),
            json!({"now_ms": 121_000, "kind": "scene", "scene": "BRB"}),
            json!({"now_ms": 122_000, "kind": "scene", "scene": "Game"}),
            json!({"now_ms": 123_000, "kind": "scene", "scene": "BRB"}),
            tick_at(720_000, 5, 12),
        ] {
            let text = eval_text(
                &cfg,
                &event.to_string(),
                state.as_ref().map(Value::to_string).as_deref(),
            );
            state = Some(serde_json::from_str::<Value>(&text).unwrap()["state"].clone());
            out.push(text);
        }
        out
    };
    assert_eq!(run(), run());
}

#[test]
fn the_action_document_is_the_config_shape() {
    let cfg = config(json!([rule(
        "set",
        json!({"type": "on_startup"}),
        json!({"type": "set_output", "output": "replay", "active": true})
    )]));
    let mut state = None;
    let out = step(&cfg, json!({"now_ms": 1, "kind": "startup"}), &mut state);
    assert_eq!(
        out["actions"][0],
        json!({
            "rule_id": "set",
            "rule_name": "set",
            "action": { "type": "set_output", "output": "replay", "active": true },
        })
    );
}

#[test]
fn a_named_rule_reports_its_name() {
    let cfg = config(json!([{
        "id": "id-1", "name": "Start the show", "enabled": true,
        "trigger": {"type": "on_startup"}, "action": {"type": "none"},
    }]));
    let mut state = None;
    let out = step(&cfg, json!({"now_ms": 1, "kind": "startup"}), &mut state);
    assert_eq!(out["actions"][0]["rule_name"], "Start the show");
}

// ---- arguments and limits --------------------------------------------------------------------

#[test]
fn null_and_oversized_arguments() {
    // Null config or event, and a null output pointer, are invalid; nothing was evaluated.
    let mut out = std::ptr::null_mut();
    let event = c("{\"now_ms\":1,\"kind\":\"tick\"}");
    assert_eq!(
        unsafe {
            ferrous_automation_evaluate_json(
                std::ptr::null(),
                event.as_ptr(),
                std::ptr::null(),
                &mut out,
            )
        },
        FERROUS_AUTOMATION_E_INVALID
    );
    assert!(out.is_null());
    assert_eq!(
        unsafe {
            ferrous_automation_evaluate_json(
                event.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                &mut out,
            )
        },
        FERROUS_AUTOMATION_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_automation_validate_json(std::ptr::null(), &mut out) },
        FERROUS_AUTOMATION_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_automation_config_json(std::ptr::null_mut()) },
        FERROUS_AUTOMATION_E_INVALID
    );

    // A null state is a first run, and a null state pointer is allowed.
    let cfg = c(&config(json!([rule(
        "x",
        json!({"type": "on_startup"}),
        notify("x")
    )])));
    let code = unsafe {
        ferrous_automation_evaluate_json(cfg.as_ptr(), event.as_ptr(), std::ptr::null(), &mut out)
    };
    assert_eq!(code, FERROUS_AUTOMATION_OK, "{}", last_error());
    assert!(!out.is_null());
    unsafe { ferrous_automation_string_free(out) };

    // Oversized inputs are refused before parsing.
    let big_config = "x".repeat(crate::config::MAX_CONFIG_BYTES + 1);
    assert_eq!(
        eval_code(&big_config, "{}", None).0,
        FERROUS_AUTOMATION_E_TOO_LARGE
    );
    let big_event = "x".repeat(crate::config::MAX_EVENT_BYTES + 1);
    assert_eq!(
        eval_code("{}", &big_event, None).0,
        FERROUS_AUTOMATION_E_TOO_LARGE
    );
    let big_state = "x".repeat(crate::config::MAX_STATE_BYTES + 1);
    assert_eq!(
        eval_code("{}", "{\"now_ms\":1,\"kind\":\"tick\"}", Some(&big_state)).0,
        FERROUS_AUTOMATION_E_TOO_LARGE
    );

    // An empty config string is invalid, not an empty rule list.
    assert_eq!(eval_code("", "{}", None).0, FERROUS_AUTOMATION_E_INVALID);
}

#[test]
fn a_damaged_state_is_refused_and_a_wrong_schema_is_a_schema_error() {
    let event = "{\"now_ms\":1,\"kind\":\"tick\"}";
    assert_eq!(
        eval_code("{}", event, Some("[1]")).0,
        FERROUS_AUTOMATION_E_MALFORMED
    );
    assert_eq!(
        eval_code("{}", event, Some("{\"schema\":\"other\"}")).0,
        FERROUS_AUTOMATION_E_SCHEMA
    );
    assert_eq!(
        eval_code("{}", event, Some("{\"outputs\":{\"recording\":\"yes\"}}")).0,
        FERROUS_AUTOMATION_E_MALFORMED
    );
    // "{}" and "null" are first runs, not damage.
    assert_eq!(eval_code("{}", event, Some("{}")).0, FERROUS_AUTOMATION_OK);
    assert_eq!(
        eval_code("{}", event, Some("null")).0,
        FERROUS_AUTOMATION_OK
    );
}

#[test]
fn the_abi_and_version_are_stable() {
    assert_eq!(
        ferrous_automation_abi_version(),
        FERROUS_AUTOMATION_ABI_VERSION
    );
    assert_eq!(FERROUS_AUTOMATION_ABI_VERSION, 0x0001_0000);
    assert!(!ferrous_automation_version_string().is_null());
    unsafe { ferrous_automation_string_free(std::ptr::null_mut()) };
}
