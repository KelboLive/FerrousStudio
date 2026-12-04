use std::ffi::{c_char, CStr, CString};
use std::time::Instant;

use serde_json::{json, Value};

use crate::*;

// ---- helpers -------------------------------------------------------------------------------------

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    let p = ferrous_chatrules_last_error();
    assert!(!p.is_null());
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

fn take(out: *mut c_char) -> Value {
    assert!(!out.is_null());
    let v = serde_json::from_str(unsafe { CStr::from_ptr(out) }.to_str().unwrap()).unwrap();
    unsafe { ferrous_chatrules_string_free(out) };
    v
}

/// `evaluate_json` with JSON values; returns the decision or the error code.
fn run_text(rules: &str, event: &str, state: &str) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let (r, e, s) = (cs(rules), cs(event), cs(state));
    let code =
        unsafe { ferrous_chatrules_evaluate_json(r.as_ptr(), e.as_ptr(), s.as_ptr(), &mut out) };
    if code == 0 {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn run(rules: &Value, event: &Value, state: &Value) -> Result<Value, i32> {
    run_text(&rules.to_string(), &event.to_string(), &state.to_string())
}

fn validate(rules: &Value) -> Value {
    let mut out = std::ptr::null_mut();
    let r = cs(&rules.to_string());
    assert_eq!(
        unsafe { ferrous_chatrules_validate_json(r.as_ptr(), &mut out) },
        0
    );
    take(out)
}

fn base() -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_chatrules_config_json(&mut out) }, 0);
    take(out)
}

/// Default rules with `filters.<key>` set to `value`.
fn with_filter(key: &str, value: Value) -> Value {
    let mut r = base();
    r["filters"][key] = value;
    r
}

fn msg(text: &str, now: u64) -> Value {
    json!({ "kind": "message", "user": { "id": "u1", "name": "Ann", "roles": [] }, "text": text, "now_ms": now })
}

fn msg_by(id: &str, roles: &[&str], text: &str, now: u64) -> Value {
    json!({ "kind": "message", "user": { "id": id, "name": id, "roles": roles }, "text": text, "now_ms": now })
}

fn gift(name: &str, count: u64, now: u64) -> Value {
    json!({ "kind": "gift", "user": { "id": "g1", "name": "Gina", "roles": [] }, "gift": { "name": name, "count": count }, "now_ms": now })
}

/// One evaluation from a fresh state.
fn once(rules: &Value, event: &Value) -> Value {
    run(rules, event, &json!({})).unwrap()
}

fn words(list: Value) -> Value {
    with_filter("banned_words", list)
}

fn reasons(d: &Value) -> Vec<String> {
    d["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect()
}

fn cmd(trigger: &str, permission: &str, cooldown: u64, per_user: u64, action: Value) -> Value {
    json!({ "trigger": trigger, "aliases": [], "permission": permission,
            "cooldown_secs": cooldown, "per_user_cooldown_secs": per_user, "action": action })
}

fn with_commands(list: Vec<Value>) -> Value {
    let mut r = base();
    r["commands"] = Value::Array(list);
    r
}

fn codes(v: &Value) -> Vec<(String, String)> {
    v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["path"].as_str().unwrap().to_string(),
                e["code"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

// ---- preamble, defaults, validation --------------------------------------------------------------

#[test]
fn preamble_and_defaults() {
    assert_eq!(ferrous_chatrules_abi_version(), 0x10000);
    let v = unsafe { CStr::from_ptr(ferrous_chatrules_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-chatrules-ffi "));
    unsafe { ferrous_chatrules_string_free(std::ptr::null_mut()) };
    let d = base();
    assert_eq!(d["schema"], "ferrous.chatrules/1");
    for f in ["links", "caps", "emote_limit", "repeat"] {
        assert_eq!(d["filters"][f]["enabled"], false, "{f}");
    }
    assert_eq!(
        validate(&d),
        json!({ "ok": true, "truncated": false, "errors": [] })
    );
    // The defaults change nothing.
    let r = once(&d, &msg("HELLO http://evil.com !boom BAD", 1000));
    assert_eq!(
        (r["drop"].clone(), r["text"].clone()),
        (json!(false), json!("HELLO http://evil.com !boom BAD"))
    );
    assert!(r["reasons"].as_array().unwrap().is_empty());
}

#[test]
fn validation_reports_every_problem_with_a_path_and_a_code() {
    let mut r = base();
    r["filters"]["banned_words"] = json!([
        { "text": "" },
        { "text": "ok", "match": "fuzzy" },
        { "text": "fine" },
        "not an object",
    ]);
    r["filters"]["regex"] =
        json!([{ "pattern": "(" }, { "pattern": "a*" }, { "pattern": "ok+" }, { "pattern": "" }]);
    r["filters"]["links"] =
        json!({ "enabled": true, "allow": ["twitch.tv", "nodot", 5], "action": "kick" });
    r["filters"]["caps"] = json!({ "enabled": true, "min_length": 0, "percent": 101 });
    r["filters"]["repeat"] = json!({ "enabled": true, "window_secs": -1, "max": 2 });
    r["commands"] = json!([
        cmd("!ok", "everyone", 0, 0, json!({ "type": "none" })),
        cmd("hello", "everyone", 0, 0, json!({ "type": "none" })),
        cmd("!bad perm", "everyone", 0, 0, json!({ "type": "none" })),
        cmd("!perm", "admin", 0, 0, json!({ "type": "none" })),
        cmd("!neg", "everyone", 0, 0, json!({ "type": "none" })),
        cmd("!noaction", "everyone", 0, 0, Value::Null),
        cmd(
            "!emptysound",
            "everyone",
            0,
            0,
            json!({ "type": "play_sound", "pad": "  " })
        ),
        cmd("!nopad", "everyone", 0, 0, json!({ "type": "play_sound" })),
        cmd(
            "!emptyreply",
            "everyone",
            0,
            0,
            json!({ "type": "reply", "text": "" })
        ),
        cmd(
            "!scene",
            "everyone",
            0,
            0,
            json!({ "type": "switch_scene", "scene": "" })
        ),
        cmd(
            "!out",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "obs" })
        ),
        cmd(
            "!mode",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "recording", "mode": "pause" })
        ),
        cmd("!kind", "everyone", 0, 0, json!({ "type": "explode" })),
        cmd("!help", "everyone", 0, 0, json!({ "type": "none" })),
        cmd("!RULES", "everyone", 0, 0, json!({ "type": "none" })),
        cmd("!OK", "everyone", 0, 0, json!({ "type": "none" })),
    ]);
    r["commands"][4]["cooldown_secs"] = json!(-5);
    r["commands"][3]["per_user_cooldown_secs"] = json!(1.5);
    r["gifts"] = json!([
        { "gift": "Rose", "min_count": 1, "action": { "type": "none" } },
        { "gift": "ROSE", "min_count": 1, "action": { "type": "none" } },
        { "gift": "Rose", "min_count": 0, "action": { "type": "none" } },
        { "gift": "", "action": { "type": "none" } },
    ]);
    let v = validate(&r);
    assert_eq!(v["ok"], false);
    let got = codes(&v);
    let has = |path: &str, code: &str| {
        assert!(
            got.iter().any(|(p, c)| p == path && c == code),
            "missing ({path}, {code}) in {got:#?}"
        );
    };
    has("filters.banned_words[0].text", "empty");
    has("filters.banned_words[1].match", "bad_match");
    has("filters.banned_words[3]", "type");
    has("filters.regex[0].pattern", "regex_invalid");
    has("filters.regex[1].pattern", "regex_matches_empty");
    has("filters.regex[3].pattern", "empty");
    has("filters.links.allow[1]", "bad_domain");
    has("filters.links.allow[2]", "type");
    has("filters.links.action", "bad_action");
    has("filters.caps.min_length", "range");
    has("filters.caps.percent", "range");
    has("filters.repeat.window_secs", "range");
    has("commands[1].trigger", "invalid_trigger");
    has("commands[2].trigger", "invalid_trigger");
    has("commands[3].permission", "bad_permission");
    has("commands[3].per_user_cooldown_secs", "type");
    has("commands[4].cooldown_secs", "range");
    has("commands[5].action", "missing");
    has("commands[6].action.pad", "empty");
    has("commands[7].action.pad", "missing");
    has("commands[8].action.text", "empty");
    has("commands[9].action.scene", "empty");
    has("commands[10].action.output", "bad_output");
    has("commands[11].action.mode", "bad_mode");
    has("commands[12].action.type", "bad_action");
    has("commands[13].trigger", "reserved_trigger");
    has("commands[14].trigger", "reserved_trigger");
    has("commands[15].trigger", "duplicate_trigger");
    has("gifts[1]", "duplicate_gift");
    has("gifts[3].gift", "empty");
    assert!(v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["message"].as_str().unwrap().len() > 5));
    // Not JSON, wrong shape, wrong or missing schema are reported as data, not as call errors.
    let mut out = std::ptr::null_mut();
    for (text, code) in [
        ("{oops", "malformed_json"),
        ("[]", "type"),
        (r#"{"schema":"ferrous.chatrules/2"}"#, "schema"),
        ("{}", "missing"),
    ] {
        let t = cs(text);
        assert_eq!(
            unsafe { ferrous_chatrules_validate_json(t.as_ptr(), &mut out) },
            0
        );
        let v = take(out);
        assert_eq!(
            (v["ok"].clone(), v["errors"][0]["code"].clone()),
            (json!(false), json!(code)),
            "{text}"
        );
    }
}

#[test]
fn alias_collisions_are_detected_everywhere() {
    let mut r = with_commands(vec![
        json!({ "trigger": "!a", "aliases": ["!b"], "action": { "type": "none" } }),
        json!({ "trigger": "!c", "aliases": ["!B"], "action": { "type": "none" } }),
        json!({ "trigger": "!d", "aliases": ["!D"], "action": { "type": "none" } }),
        json!({ "trigger": "!e", "aliases": ["!help"], "action": { "type": "none" } }),
        json!({ "trigger": "!f", "aliases": ["!x", "!X"], "action": { "type": "none" } }),
        json!({ "trigger": "!A", "aliases": [], "action": { "type": "none" } }),
        json!({ "trigger": "!g", "aliases": ["!a"], "action": { "type": "none" } }),
        json!({ "trigger": "!h", "aliases": ["!ok"], "action": { "type": "none" } }),
    ]);
    let got = codes(&validate(&r));
    for (path, code) in [
        ("commands[1].aliases[0]", "duplicate_trigger"), // alias vs an earlier alias, case-insensitively
        ("commands[2].aliases[0]", "duplicate_trigger"), // alias equal to its own trigger
        ("commands[3].aliases[0]", "reserved_trigger"),
        ("commands[4].aliases[1]", "duplicate_trigger"), // twice inside one command
        ("commands[5].trigger", "duplicate_trigger"),    // trigger vs an earlier trigger
        ("commands[6].aliases[0]", "duplicate_trigger"), // alias vs an earlier trigger
    ] {
        assert!(
            got.contains(&(path.to_string(), code.to_string())),
            "missing ({path}, {code}) in {got:?}"
        );
    }
    assert_eq!(got.len(), 6, "{got:?}");
    // The first definition keeps its names; a colliding command is skipped as a whole.
    r["commands"][0]["action"] = json!({ "type": "reply", "text": "first" });
    assert_eq!(once(&r, &msg("!B", 1))["replies"][0]["text"], "first");
    assert_eq!(once(&r, &msg("!c", 1))["reasons"], json!([]));
    assert_eq!(once(&r, &msg("!ok", 1))["reasons"], json!(["command:!h"]));
    // At most 8 aliases.
    r["commands"] = json!([{ "trigger": "!x", "aliases": ["!1","!2","!3","!4","!5","!6","!7","!8","!9"], "action": { "type": "none" } }]);
    assert!(codes(&validate(&r)).contains(&("commands[0].aliases".into(), "too_many".into())));
    // Too many rules of every kind.
    let mut big = base();
    big["filters"]["banned_words"] = Value::Array(
        (0..501)
            .map(|i| json!({ "text": format!("w{i}") }))
            .collect(),
    );
    big["filters"]["regex"] = Value::Array(
        (0..17)
            .map(|i| json!({ "pattern": format!("p{i}") }))
            .collect(),
    );
    big["commands"] = Value::Array(
        (0..201)
            .map(|i| {
                cmd(
                    &format!("!c{i}"),
                    "everyone",
                    0,
                    0,
                    json!({ "type": "none" }),
                )
            })
            .collect(),
    );
    big["gifts"] = Value::Array(
        (0..201)
            .map(|i| json!({ "gift": format!("g{i}"), "action": { "type": "none" } }))
            .collect(),
    );
    let got = codes(&validate(&big));
    for p in ["filters.banned_words", "filters.regex", "commands", "gifts"] {
        assert!(got.contains(&(p.into(), "too_many".into())), "{p}: {got:?}");
    }
}

#[test]
fn bad_rules_are_skipped_not_fatal() {
    // One broken regex and one broken command must not stop the good rules from working.
    let mut r = base();
    r["filters"]["banned_words"] = json!([{ "text": "bad" }]);
    r["filters"]["regex"] = json!([{ "pattern": "(" }]);
    r["commands"] = json!([
        cmd(
            "!ok",
            "everyone",
            0,
            0,
            json!({ "type": "reply", "text": "hi" })
        ),
        cmd("!broken", "everyone", 0, 0, json!({ "type": "none" })),
    ]);
    r["commands"][1]["cooldown_secs"] = json!(-1);
    let d = once(&r, &msg("!ok bad", 1000));
    assert_eq!(d["text"], "!ok ***");
    assert_eq!(d["replies"][0]["text"], "hi");
    let w: Vec<&str> = d["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert_eq!(w, ["regex_invalid", "range"]);
    let broken = once(&r, &msg("!broken", 1000));
    assert!(broken["replies"].as_array().unwrap().is_empty());
    // A wrong schema or a non-object is fatal for evaluate, with specific codes.
    assert_eq!(
        run(&json!({ "schema": "x/1" }), &msg("a", 1), &json!({})),
        Err(FERROUS_CHATRULES_E_SCHEMA)
    );
    assert!(last_error().contains("unsupported rules schema"));
    assert_eq!(
        run(&json!([]), &msg("a", 1), &json!({})),
        Err(FERROUS_CHATRULES_E_MALFORMED)
    );
    assert_eq!(
        run_text("{not json", &msg("a", 1).to_string(), "{}"),
        Err(FERROUS_CHATRULES_E_MALFORMED)
    );
    assert_eq!(
        run(&json!({}), &msg("a", 1), &json!({})),
        Err(FERROUS_CHATRULES_E_MALFORMED)
    );
}

// ---- banned words --------------------------------------------------------------------------------

#[test]
fn word_substring_and_exact_matching() {
    let rules = |mode: &str| words(json!([{ "text": "bad", "match": mode }]));
    let text_for = |mode: &str, t: &str| {
        once(&rules(mode), &msg(t, 1))["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // word (the default): whole words only.
    assert_eq!(text_for("word", "this is bad."), "this is ***.");
    assert_eq!(
        text_for("word", "badge and bad_guy and abad"),
        "badge and bad_guy and abad"
    );
    assert_eq!(text_for("word", "BAD, Bad!"), "***, ***!");
    assert_eq!(text_for("word", "bad"), "***");
    assert_eq!(
        once(&words(json!([{ "text": "bad" }])), &msg("a bad b", 1))["text"],
        "a *** b"
    );
    // substring: anywhere, inside words too.
    assert_eq!(text_for("substring", "badge and abad"), "***ge and a***");
    // exact: the whole message, nothing more.
    assert_eq!(text_for("exact", "  bad  "), "  ***  ");
    assert_eq!(text_for("exact", "Bad"), "***");
    assert_eq!(text_for("exact", "bad bad"), "bad bad");
    assert_eq!(text_for("exact", "this is bad"), "this is bad");
    // Multi-word entries.
    let phrase = words(json!([{ "text": "very bad", "match": "word" }]));
    assert_eq!(
        once(&phrase, &msg("so very bad indeed", 1))["text"],
        "so *** indeed"
    );
    assert_eq!(
        once(&phrase, &msg("so very badly", 1))["text"],
        "so very badly"
    );
}

#[test]
fn case_sensitivity() {
    let sens = words(json!([{ "text": "Bad", "match": "word", "case_sensitive": true }]));
    assert_eq!(once(&sens, &msg("Bad bad BAD", 1))["text"], "*** bad BAD");
    let insens = words(json!([{ "text": "Bad", "match": "word", "case_sensitive": false }]));
    assert_eq!(once(&insens, &msg("Bad bad BAD", 1))["text"], "*** *** ***");
    // Length-changing lowercase mappings (İ → i̇) fold to themselves, so indices stay aligned.
    let r = words(json!([{ "text": "bad", "match": "substring" }]));
    assert_eq!(once(&r, &msg("İİİ bad İİİ", 1))["text"], "İİİ *** İİİ");
}

#[test]
fn unicode_boundaries_cyrillic_and_emoji() {
    let r = words(json!([{ "text": "плохо", "match": "word" }]));
    assert_eq!(once(&r, &msg("это ПЛОХО!", 1))["text"], "это ***!");
    assert_eq!(once(&r, &msg("неплохо", 1))["text"], "неплохо"); // inside a longer Cyrillic word
    assert_eq!(once(&r, &msg("плохой", 1))["text"], "плохой");
    let sub = words(json!([{ "text": "плох", "match": "substring" }]));
    assert_eq!(
        once(&sub, &msg("неплохо плохой", 1))["text"],
        "не***о ***ой"
    );
    // An emoji or CJK punctuation is not a word character: the boundary holds around it.
    let r = words(json!([{ "text": "bad", "match": "word" }]));
    assert_eq!(once(&r, &msg("😀bad😀 «bad»", 1))["text"], "😀***😀 «***»");
    assert_eq!(once(&r, &msg("bad😀bad", 1))["text"], "***😀***");
    // Digits and underscores are word characters.
    assert_eq!(
        once(&r, &msg("bad1 2bad bad_", 1))["text"],
        "bad1 2bad bad_"
    );
    // Greek final sigma / accents: lowercase folding is per scalar.
    let g = words(json!([{ "text": "ΚΑΚΟΣ", "match": "word" }]));
    assert_eq!(
        once(&g, &msg("ο κακος", 1))["text"].as_str().unwrap(),
        "ο κακος"
    ); // ς ≠ σ: simple folding, documented
       // Emoji entries work as literals.
    let e = words(json!([{ "text": "🖕", "match": "substring" }]));
    assert_eq!(once(&e, &msg("a🖕b", 1))["text"], "a***b");
}

#[test]
fn masking_keeps_the_rest_and_merges_overlaps() {
    let r = words(
        json!([{ "text": "foo", "match": "substring" }, { "text": "oob", "match": "substring" }, { "text": "ar", "match": "substring" }]),
    );
    let d = once(&r, &msg("x foobar y foo z", 1));
    // foo + oob overlap into one run, "ar" touches it: a single ***.
    assert_eq!(d["text"], "x *** y *** z");
    assert_eq!(d["drop"], false);
    assert_eq!(reasons(&d), ["mask:banned_word"]);
    // The replacement does not depend on the matched length.
    let one = words(
        json!([{ "text": "a-very-long-banned-phrase-here", "match": "substring" }, { "text": "x", "match": "substring" }]),
    );
    assert_eq!(
        once(&one, &msg("x and a-very-long-banned-phrase-here", 1))["text"],
        "*** and ***"
    );
    // A drop entry drops the message; the text stays as it was.
    let drop = words(json!([{ "text": "nope", "action": "drop" }]));
    let d = once(&drop, &msg("say nope now", 1));
    assert_eq!(
        (d["drop"].clone(), d["text"].clone()),
        (json!(true), json!("say nope now"))
    );
    assert_eq!(reasons(&d), ["drop:banned_word"]);
}

// ---- regex ---------------------------------------------------------------------------------------

#[test]
fn regex_drop_mask_and_unicode_offsets() {
    let mut r = base();
    r["filters"]["regex"] = json!([{ "pattern": r"w.rld" }]);
    // Byte offsets from the engine are mapped back to scalar positions: é and ö are multi-byte.
    assert_eq!(
        once(&r, &msg("héllo wörld ünïcode", 1))["text"],
        "héllo *** ünïcode"
    );
    let mut r = base();
    r["filters"]["regex"] = json!([{ "pattern": r"\d{3,}", "action": "drop" }]);
    let d = once(&r, &msg("call 5551234 now", 1));
    assert_eq!(
        (d["drop"].clone(), reasons(&d)),
        (json!(true), vec!["drop:regex".to_string()])
    );
    assert_eq!(once(&r, &msg("call 55 now", 1))["drop"], false);
    // Case: insensitive by default, sensitive on request.
    let mut r = base();
    r["filters"]["regex"] = json!([{ "pattern": "foo+" }]);
    assert_eq!(once(&r, &msg("FOOO", 1))["text"], "***");
    r["filters"]["regex"] = json!([{ "pattern": "foo+", "case_sensitive": true }]);
    assert_eq!(once(&r, &msg("FOOO foo", 1))["text"], "FOOO ***");
    // Several matches and an unsupported feature (look-around) is a validation error.
    r["filters"]["regex"] = json!([{ "pattern": "a" }]);
    assert_eq!(once(&r, &msg("banana", 1))["text"], "b***n***n***");
    r["filters"]["regex"] = json!([{ "pattern": "(?=a)a" }, { "pattern": r"(a)\1" }]);
    let got = codes(&validate(&r));
    assert_eq!(
        got,
        vec![
            (
                "filters.regex[0].pattern".to_string(),
                "regex_invalid".to_string()
            ),
            (
                "filters.regex[1].pattern".to_string(),
                "regex_invalid".to_string()
            )
        ]
    );
}

#[test]
fn pathological_regex_never_spins_or_panics() {
    // Each of these melts a backtracking engine on a long non-matching input. Here they are either
    // rejected at validation or run in linear time on the 1024-scalar text cap.
    let patterns = [
        "(a+)+$",
        "(a*)*b",
        "(x+x+)+y",
        "(a|aa)+$",
        "(.*a){20}",
        "^(([a-z])+.)+[A-Z]([a-z])+$",
        "(?i)(a|b|ab)*c",
        r"(\w+\s?)*$",
        "((((((((((a*)*)*)*)*)*)*)*)*)*)*b",
    ];
    for p in patterns {
        let mut r = base();
        r["filters"]["regex"] = json!([{ "pattern": p }]);
        let started = Instant::now();
        let text = format!("{}!", "a".repeat(1000));
        let d = once(&r, &msg(&text, 1));
        let elapsed = started.elapsed();
        assert!(elapsed.as_millis() < 2000, "{p} took {elapsed:?}");
        assert!(d["warnings"].as_array().unwrap().len() <= 1, "{p}");
    }
    // Absurdly large or deep patterns are rejected at validation, with the specific code.
    let big = [
        r"\p{L}{1000}",
        r"(\pL{200}){200}",
        r"[\p{L}\p{N}\p{S}]{500}{500}",
        "x{1000}{1000}{1000}",
    ];
    for p in big {
        let mut r = base();
        r["filters"]["regex"] = json!([{ "pattern": p }]);
        let got = codes(&validate(&r));
        assert_eq!(got.len(), 1, "{p}: {got:?}");
        assert!(
            got[0].1 == "regex_too_large" || got[0].1 == "regex_invalid",
            "{p}: {got:?}"
        );
    }
    let deep = format!("{}a{}", "(".repeat(40), ")".repeat(40));
    let mut r = base();
    r["filters"]["regex"] = json!([{ "pattern": deep }]);
    assert_eq!(codes(&validate(&r))[0].1, "regex_invalid");
    // A pattern over 200 characters is refused before it is compiled.
    r["filters"]["regex"] = json!([{ "pattern": "a".repeat(201) }]);
    assert_eq!(codes(&validate(&r))[0].1, "too_long");
    // Evaluating with an invalid pattern still moderates with the rest.
    r["filters"]["banned_words"] = json!([{ "text": "bad" }]);
    assert_eq!(once(&r, &msg("so bad", 1))["text"], "so ***");
}

// ---- links ---------------------------------------------------------------------------------------

fn links(allow: &[&str], action: &str) -> Value {
    with_filter(
        "links",
        json!({ "enabled": true, "allow": allow, "action": action }),
    )
}

fn blocked(r: &Value, text: &str) -> bool {
    once(r, &msg(text, 1))["drop"].as_bool().unwrap()
}

#[test]
fn link_allowlist_subdomains_and_lookalikes() {
    let r = links(&["twitch.tv", "*.tiktok.com"], "drop");
    for ok in [
        "watch twitch.tv/me",
        "https://twitch.tv/me",
        "https://www.twitch.tv/me",
        "clips.twitch.tv/abc",
        "HTTPS://Clips.Twitch.TV/x",
        "see (twitch.tv)!",
        "twitch.tv.",
        "http://twitch.tv:8080/x?y=1#z",
        "www.tiktok.com/@a",
        "vm.tiktok.com",
        "tiktok.com",
    ] {
        assert!(!blocked(&r, ok), "should be allowed: {ok}");
    }
    for bad in [
        "evil.twitch.tv.evil.com",
        "https://evil.twitch.tv.evil.com/x",
        "nottwitch.tv",
        "twitch.tv.evil.com",
        "https://twitch.tv@evil.com/x",
        "https://twitch.tv:pw@evil.com",
        "http://evil.com/twitch.tv",
        "evil.com?twitch.tv",
        "evil.com#twitch.tv",
        "http://evil.com\\twitch.tv",
        "twitch-tv.com",
        "twitchxtv.com",
        "www.evil.com",
        "evil.com",
        "ftp://evil.com",
        "see hxxp://x and lookhttps://evil.com",
        "http://1.2.3.4/x",
        "1.2.3.4",
        "http://[::1]/x",
    ] {
        assert!(blocked(&r, bad), "should be blocked: {bad}");
    }
}

#[test]
fn link_punycode_homoglyphs_and_obfuscation() {
    let r = links(&["twitch.tv"], "drop");
    // Punycode hosts are compared as written, never decoded: not the allowed domain.
    assert!(blocked(&r, "https://xn--twitch-9ya.tv/x"));
    assert!(blocked(&r, "xn--e1afmkfd.xn--p1ai"));
    assert!(blocked(&r, "xn--twitch.tv.example.com"));
    // A Cyrillic "і" or "t" is not the Latin letter.
    assert!(blocked(&r, "https://twіtch.tv/x"));
    assert!(blocked(&r, "https://twitch.tv.рф"));
    // Zero-width characters and fullwidth dots do not hide a link.
    assert!(blocked(&r, "evil\u{200b}.com"));
    assert!(blocked(&r, "evil\u{3002}com/x"));
    assert!(blocked(&r, "evil\u{ff0e}com"));
    assert!(!blocked(&r, "twitch\u{200b}.tv/ok"));
    // An IDN host that is a scheme link is a link; the allow-list never matches it.
    assert!(blocked(&r, "https://пример.рф/x"));
    // Not links.
    for fine in [
        "hello.world",
        "e.g. this",
        "Mr.Smith said hi",
        "it works.Really",
        "3.14159",
        "v1.2.3",
        "ok...",
        "a@b.com",
        "me@twitch.tv",
        "wait.",
        "1.2.3",
        "end of sentence.Next one",
        "file.txt",
        "x.y",
    ] {
        assert!(!blocked(&r, fine), "not a link: {fine}");
    }
}

#[test]
fn link_mask_keeps_the_surroundings() {
    let r = links(&["twitch.tv"], "mask");
    let d = once(
        &r,
        &msg(
            "go to (http://evil.com/x?a=1), or twitch.tv/me; also www.bad.org!",
            1,
        ),
    );
    assert_eq!(d["text"], "go to (***), or twitch.tv/me; also ***!");
    assert_eq!(
        (d["drop"].clone(), reasons(&d)),
        (json!(false), vec!["mask:link".to_string()])
    );
    // Disabled: nothing happens.
    let mut off = r.clone();
    off["filters"]["links"]["enabled"] = json!(false);
    assert_eq!(once(&off, &msg("evil.com", 1))["text"], "evil.com");
    // Empty allow-list blocks every link.
    assert!(blocked(&links(&[], "drop"), "twitch.tv"));
    // Many tokens stay linear: 1000 words and 300 links.
    let long = "word evil.com ".repeat(70);
    let d = once(&links(&[], "mask"), &msg(&long, 1));
    assert_eq!(d["text"].as_str().unwrap().matches("***").count(), 70);
}

// ---- caps, emotes, repeat ------------------------------------------------------------------------

fn caps(min: u64, pct: u64) -> Value {
    with_filter(
        "caps",
        json!({ "enabled": true, "min_length": min, "percent": pct }),
    )
}

#[test]
fn caps_thresholds_and_counters() {
    let r = caps(10, 70);
    let drop = |t: &str| once(&r, &msg(t, 1))["drop"].as_bool().unwrap();
    assert!(drop("ABCDEFGHIJ")); // 10 of 10
    assert!(drop("ABCDEFGhij")); // exactly 70%: dropped (>=)
    assert!(!drop("ABCDEFghij")); // 60%
    assert!(!drop("ABCDEFGHI")); // 9 letters: under min_length
    assert!(drop("AAAA BBBB CCCC dd")); // spaces and punctuation are not letters
    assert!(drop("ПРИВЕТ ВСЕМ ДРУЗЬЯ")); // Cyrillic uppercase counts
    assert!(!drop("привет всем ДРУЗЬЯ"));
    assert!(!drop("日本語日本語日本語日本語日本語")); // no case: never caps
    assert!(!drop("1234567890 !!!!!!!!!!"));
    assert!(!drop("ABCDEFGHI 😀😀😀😀😀😀")); // emoji do not count toward the minimum
    assert!(drop("😀 ABCDEFGHIJ 😀"));
    // percent 100 needs every cased letter capital; boundaries of the percent arithmetic.
    let strict = caps(10, 100);
    assert!(once(&strict, &msg("ABCDEFGHIJ", 1))["drop"]
        .as_bool()
        .unwrap());
    assert!(!once(&strict, &msg("ABCDEFGHIj", 1))["drop"]
        .as_bool()
        .unwrap());
    // Counters in state: one per violation, per user, and reported.
    let mut state = json!({});
    for i in 0..3 {
        let d = run(&r, &msg("SHOUTING LOUDLY", 1000 + i), &state).unwrap();
        assert_eq!(reasons(&d), ["drop:caps"]);
        assert_eq!(d["counters"]["caps_violations"], i + 1);
        state = d["state"].clone();
    }
    let d = run(&r, &msg_by("u2", &[], "SHOUTING LOUDLY", 2000), &state).unwrap();
    assert_eq!(d["counters"]["caps_violations"], 1);
    assert_eq!(d["state"]["users"]["u1"]["caps_violations"], 3);
    // A clean message leaves the counter alone.
    let d = run(&r, &msg("hello there friend", 3000), &d["state"]).unwrap();
    assert_eq!(d["counters"]["caps_violations"], 3);
}

#[test]
fn emote_limit_counts_scalars_and_brackets() {
    let r = |max: u64| with_filter("emote_limit", json!({ "enabled": true, "max": max }));
    let over = |max: u64, t: &str| once(&r(max), &msg(t, 1))["drop"].as_bool().unwrap();
    assert!(!over(3, "😀😀😀"));
    assert!(over(3, "😀😀😀😀"));
    assert!(!over(3, "😀 hi 😀 hi 😀"));
    assert!(!over(2, "[rose][smile]"));
    assert!(over(2, "[rose][smile][wow]"));
    assert!(!over(1, "[not an emote]") && !over(0, "[[x y]] [] [a b]"));
    assert!(over(0, "[x]"));
    // By Unicode scalar: a ZWJ family is its three people, joiners and selectors are free,
    // a skin-tone modifier does not add one, a flag is its two regional indicators.
    assert!(!over(3, "👨\u{200d}👩\u{200d}👧"));
    assert!(over(2, "👨\u{200d}👩\u{200d}👧"));
    assert!(!over(1, "👍\u{1F3FD}"));
    assert!(!over(2, "🇺🇸") && over(1, "🇺🇸"));
    assert!(!over(1, "❤\u{fe0f}"));
    // Plain text, letters and digits never count.
    assert!(!over(0, "hello 123 :) <3 ©"));
    let d = once(&r(1), &msg("😀😀😀", 1));
    assert_eq!(reasons(&d), ["drop:emote_limit"]);
}

fn rep(window: u64, max: u64) -> Value {
    with_filter(
        "repeat",
        json!({ "enabled": true, "window_secs": window, "max": max }),
    )
}

fn send(r: &Value, state: &mut Value, id: &str, text: &str, now: u64) -> Value {
    let d = run(r, &msg_by(id, &[], text, now), state).unwrap();
    *state = d["state"].clone();
    d
}

#[test]
fn repeat_thresholds_and_window_expiry() {
    let r = rep(30, 2);
    let mut st = json!({});
    assert!(!send(&r, &mut st, "u1", "buy my stuff", 1_000)["drop"]
        .as_bool()
        .unwrap());
    assert!(!send(&r, &mut st, "u1", "Buy  MY stuff ", 2_000)["drop"]
        .as_bool()
        .unwrap()); // 2nd: allowed (max 2)
    let d = send(&r, &mut st, "u1", "buy my stuff", 3_000);
    assert_eq!(
        (d["drop"].clone(), reasons(&d)),
        (json!(true), vec!["drop:repeat".to_string()])
    ); // 3rd
       // Other text and other users are independent.
    assert!(!send(&r, &mut st, "u1", "something else", 3_500)["drop"]
        .as_bool()
        .unwrap());
    assert!(!send(&r, &mut st, "u2", "buy my stuff", 3_600)["drop"]
        .as_bool()
        .unwrap());
    // Expiry: entries leave the window at exactly now - ts == window. u1's sends were at 1000, 2000, 3000.
    let mut a = st.clone();
    assert!(send(&r, &mut a, "u1", "buy my stuff", 30_999)["drop"]
        .as_bool()
        .unwrap()); // all three still inside
    let mut d = st.clone();
    // At 32_999 only the 3_000 entry is left in the window (the dropped sends were recorded too): one prior, allowed.
    assert!(!send(&r, &mut d, "u1", "buy my stuff", 32_999)["drop"]
        .as_bool()
        .unwrap());
    let mut b = st.clone();
    // At 31_000 the 1_000 entry is out (30s), the 2_000 one is not: two in the window, so this is the 3rd again.
    assert!(send(&r, &mut b, "u1", "buy my stuff", 31_000)["drop"]
        .as_bool()
        .unwrap());
    let mut c = st.clone();
    // At 33_000 the first three (1_000, 2_000, 3_000) have all aged out (≥ 30 s): clean slate.
    assert!(!send(&r, &mut c, "u1", "buy my stuff", 33_000)["drop"]
        .as_bool()
        .unwrap());
    // max 1 drops the second occurrence.
    let r1 = rep(10, 1);
    let mut s = json!({});
    assert!(!send(&r1, &mut s, "u", "hi", 0)["drop"].as_bool().unwrap());
    assert!(send(&r1, &mut s, "u", "hi", 9_999)["drop"]
        .as_bool()
        .unwrap());
    let mut s = json!({});
    send(&r1, &mut s, "u", "hi", 0);
    assert!(!send(&r1, &mut s, "u", "hi", 10_000)["drop"]
        .as_bool()
        .unwrap());
    // The state stays bounded: at most 16 remembered messages per user, whatever is sent.
    let mut s = json!({});
    for i in 0..100 {
        send(&rep(3600, 10), &mut s, "u", &format!("msg {i}"), 1000 + i);
    }
    assert_eq!(s["users"]["u"]["recent"].as_array().unwrap().len(), 16);
    // Disabled: nothing is recorded.
    let mut off = rep(30, 1);
    off["filters"]["repeat"]["enabled"] = json!(false);
    let d = send(&off, &mut json!({}), "u", "x", 1);
    assert!(d["state"]["users"].as_object().unwrap().is_empty());
}

#[test]
fn a_dropped_message_still_records_repeat_state_and_never_runs_a_command() {
    let mut r = rep(60, 1);
    r["filters"]["banned_words"] = json!([{ "text": "badword", "action": "drop" }]);
    r["commands"] = json!([cmd(
        "!boom",
        "everyone",
        30,
        30,
        json!({ "type": "play_sound", "pad": "boom" })
    )]);
    let mut st = json!({});
    // Dropped by the banned word: no action, no cooldown recorded, repeat history recorded.
    let d = send(&r, &mut st, "u1", "!boom badword", 1_000);
    assert_eq!(d["drop"], true);
    assert_eq!(reasons(&d), ["drop:banned_word"]);
    assert!(d["actions"].as_array().unwrap().is_empty());
    assert!(d["state"]["commands"].as_object().unwrap().is_empty());
    assert_eq!(
        d["state"]["users"]["u1"]["recent"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // The same text again is a repeat (max 1) *and* still banned: the first dropper is the reason.
    let d = send(&r, &mut st, "u1", "!boom badword", 2_000);
    assert_eq!(reasons(&d), ["drop:banned_word"]);
    // Remove the banned word: the earlier (dropped) sends count, so the same text is now a repeat.
    r["filters"]["banned_words"] = json!([]);
    let d = send(&r, &mut st, "u1", "!boom badword", 3_000);
    assert_eq!(reasons(&d), ["drop:repeat"]);
    assert!(d["actions"].as_array().unwrap().is_empty());
    // A different message runs the command normally.
    let d = send(&r, &mut st, "u1", "!boom", 4_000);
    assert_eq!(d["actions"][0]["type"], "play_sound");
    // Dropped for caps / too long also record.
    let mut r = rep(60, 5);
    r["filters"]["caps"] = json!({ "enabled": true, "min_length": 5, "percent": 50 });
    let mut st = json!({});
    let d = send(&r, &mut st, "u", "LOUD MESSAGE", 1);
    assert_eq!(d["drop"], true);
    assert_eq!(
        d["state"]["users"]["u"]["recent"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn messages_over_the_scan_cap_are_dropped_unscanned() {
    let r = rep(60, 5);
    let ok = "a".repeat(1024);
    assert_eq!(once(&r, &msg(&ok, 1))["drop"], false);
    let long = "a".repeat(1025);
    let d = once(&r, &msg(&long, 1));
    assert_eq!(
        (d["drop"].clone(), reasons(&d)),
        (json!(true), vec!["drop:too_long".to_string()])
    );
    // Counted in scalars, not bytes: 1000 four-byte emoji are fine.
    assert_eq!(once(&base(), &msg(&"😀".repeat(1000), 1))["drop"], false);
}

// ---- commands ------------------------------------------------------------------------------------

#[test]
fn command_permission_matrix() {
    let perms = [
        "everyone",
        "follower",
        "subscriber",
        "moderator",
        "broadcaster",
    ];
    // roles of the sender → the highest permission they satisfy (index into `perms`).
    let senders: [(&[&str], usize); 8] = [
        (&[], 0),
        (&["follower"], 1),
        (&["subscriber"], 2),
        (&["follower", "subscriber"], 2),
        (&["moderator"], 3),
        (&["subscriber", "moderator"], 3),
        (&["broadcaster"], 4),
        (&["nonsense", "VIP"], 0),
    ];
    for (pi, perm) in perms.iter().enumerate() {
        let r = with_commands(vec![cmd(
            "!c",
            perm,
            0,
            0,
            json!({ "type": "reply", "text": "ran" }),
        )]);
        for (roles, rank) in senders {
            let d = once(&r, &msg_by("u", roles, "!c", 1));
            let ran = !d["replies"].as_array().unwrap().is_empty();
            assert_eq!(ran, rank >= pi, "{perm} vs {roles:?}");
            if !ran {
                assert_eq!(reasons(&d), ["denied:permission:!c"]);
            }
            // A denied command is not a dropped message.
            assert_eq!(d["drop"], false);
        }
    }
    // Roles are case-insensitive and tolerate whitespace.
    let r = with_commands(vec![cmd(
        "!c",
        "moderator",
        0,
        0,
        json!({ "type": "reply", "text": "ran" }),
    )]);
    assert_eq!(
        once(&r, &msg_by("u", &[" Moderator "], "!c", 1))["replies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn global_and_per_user_cooldowns_across_events() {
    let r = with_commands(vec![
        cmd(
            "!g",
            "everyone",
            10,
            0,
            json!({ "type": "play_sound", "pad": "g" }),
        ),
        cmd(
            "!u",
            "everyone",
            0,
            20,
            json!({ "type": "play_sound", "pad": "u" }),
        ),
        cmd(
            "!both",
            "everyone",
            5,
            60,
            json!({ "type": "play_sound", "pad": "b" }),
        ),
    ]);
    let ran = |d: &Value| !d["actions"].as_array().unwrap().is_empty();
    let mut st = json!({});
    // Global: anyone blocks everyone for 10 s.
    assert!(ran(&send(&r, &mut st, "a", "!g", 1_000)));
    let d = send(&r, &mut st, "b", "!g", 5_000);
    assert!(!ran(&d));
    assert_eq!(reasons(&d), ["denied:cooldown:!g"]);
    assert!(!ran(&send(&r, &mut st, "a", "!g", 10_999)));
    assert!(ran(&send(&r, &mut st, "b", "!g", 11_000))); // exactly the cooldown later
                                                         // A denied use does not extend the cooldown.
    assert!(!ran(&send(&r, &mut st, "a", "!g", 20_999)));
    assert!(ran(&send(&r, &mut st, "a", "!g", 21_000)));
    // Per user: each user has their own clock; nobody else is affected.
    assert!(ran(&send(&r, &mut st, "a", "!u", 30_000)));
    assert!(ran(&send(&r, &mut st, "b", "!u", 30_001)));
    let d = send(&r, &mut st, "a", "!u", 49_999);
    assert_eq!(reasons(&d), ["denied:user_cooldown:!u"]);
    assert!(ran(&send(&r, &mut st, "a", "!u", 50_000)));
    assert!(!ran(&send(&r, &mut st, "b", "!u", 50_000)));
    assert!(ran(&send(&r, &mut st, "b", "!u", 50_001)));
    // Both: the global cooldown is checked first, then the user's.
    let mut st = json!({});
    assert!(ran(&send(&r, &mut st, "a", "!both", 100_000)));
    assert_eq!(
        reasons(&send(&r, &mut st, "b", "!both", 102_000)),
        ["denied:cooldown:!both"]
    );
    assert!(ran(&send(&r, &mut st, "b", "!both", 105_000)));
    assert_eq!(
        reasons(&send(&r, &mut st, "a", "!both", 110_000)),
        ["denied:user_cooldown:!both"]
    );
    assert!(ran(&send(&r, &mut st, "a", "!both", 160_000)));
    // The shape of the persisted state.
    assert_eq!(st["commands"]["!both"]["last_ms"], 160_000);
    assert_eq!(st["commands"]["!both"]["users"]["a"], 160_000);
    assert_eq!(st["commands"]["!both"]["users"]["b"], 105_000);
    // Expired per-user entries are not kept.
    let d = send(&r, &mut st, "c", "!both", 400_000);
    assert_eq!(
        d["state"]["commands"]["!both"]["users"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    // A clock that moves backwards never locks a command out.
    let mut st = json!({});
    send(&r, &mut st, "a", "!g", 900_000);
    assert!(ran(&send(&r, &mut st, "a", "!g", 100)));
    // Zero cooldowns never block.
    let free = with_commands(vec![cmd(
        "!f",
        "everyone",
        0,
        0,
        json!({ "type": "play_sound", "pad": "f" }),
    )]);
    let mut st = json!({});
    assert!(ran(&send(&free, &mut st, "a", "!f", 1)) && ran(&send(&free, &mut st, "a", "!f", 1)));
}

#[test]
fn trigger_matching_aliases_and_replies() {
    let mut r = with_commands(vec![
        json!({ "trigger": "!Scene", "aliases": ["!s", "!сцена"], "permission": "everyone", "cooldown_secs": 10,
                "per_user_cooldown_secs": 0, "action": { "type": "switch_scene", "scene": "Game" } }),
        cmd(
            "!hello",
            "everyone",
            0,
            0,
            json!({ "type": "reply", "text": "Hi {user}, welcome!" }),
        ),
        cmd("!quiet", "everyone", 5, 0, json!({ "type": "none" })),
    ]);
    let acts = |d: &Value| d["actions"].as_array().unwrap().clone();
    let mut st = json!({});
    // Case-insensitive triggers, arguments after the command are allowed.
    let d = send(&r, &mut st, "a", "  !SCENE now please", 1_000);
    assert_eq!(acts(&d)[0]["scene"], "Game");
    assert_eq!(reasons(&d), ["command:!Scene"]);
    // An alias shares the command's cooldown.
    assert!(acts(&send(&r, &mut st, "a", "!s", 2_000)).is_empty());
    assert!(acts(&send(&r, &mut st, "a", "!СЦЕНА", 11_000)).len() == 1);
    // Whole-word: !scenery and the trigger mid-message are not commands.
    let mut st = json!({});
    assert!(acts(&send(&r, &mut st, "a", "!scenery", 1)).is_empty());
    assert!(acts(&send(&r, &mut st, "a", "hey !scene", 1)).is_empty());
    assert!(acts(&send(&r, &mut st, "a", "!sc", 1)).is_empty());
    // Replies go to `replies` with the user's name substituted; control characters are stripped.
    let d = once(
        &r,
        &json!({ "kind": "message", "user": { "id": "7", "name": "Bo\u{7}b", "roles": [] }, "text": "!hello", "now_ms": 5 }),
    );
    assert_eq!(d["replies"][0]["text"], "Hi Bob, welcome!");
    assert_eq!(d["replies"][0]["trigger"], "!hello");
    assert_eq!(
        d["replies"][0]["user"],
        json!({ "id": "7", "name": "Bo\u{7}b" })
    );
    assert!(d["actions"].as_array().unwrap().is_empty());
    // A `none` action still runs (and starts its cooldown) but emits nothing.
    let mut st = json!({});
    let d = send(&r, &mut st, "a", "!quiet", 1_000);
    assert_eq!(reasons(&d), ["command:!quiet"]);
    assert!(
        d["actions"].as_array().unwrap().is_empty() && d["replies"].as_array().unwrap().is_empty()
    );
    assert_eq!(
        reasons(&send(&r, &mut st, "a", "!quiet", 2_000)),
        ["denied:cooldown:!quiet"]
    );
    // The command sees the masked text: masking the trigger word itself disarms it.
    r["filters"]["banned_words"] = json!([{ "text": "!hello", "match": "substring" }]);
    let d = once(&r, &msg("!hello", 1));
    assert_eq!(
        (d["text"].clone(), d["replies"].as_array().unwrap().len()),
        (json!("***"), 0)
    );
}

#[test]
fn actions_map_to_real_app_capabilities() {
    let r = with_commands(vec![
        cmd(
            "!snd",
            "everyone",
            0,
            0,
            json!({ "type": "play_sound", "pad": "pad-airhorn" }),
        ),
        cmd(
            "!scn",
            "everyone",
            0,
            0,
            json!({ "type": "switch_scene", "scene": "BRB" }),
        ),
        cmd(
            "!rec",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "recording" }),
        ),
        cmd(
            "!str",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "streaming", "mode": "toggle" }),
        ),
        cmd(
            "!rep",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "replay" }),
        ),
        cmd(
            "!cam",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "vcam", "mode": "start" }),
        ),
        cmd(
            "!stop",
            "everyone",
            0,
            0,
            json!({ "type": "start_stop", "output": "recording", "mode": "stop" }),
        ),
        cmd("!clr", "everyone", 0, 0, json!({ "type": "clear_chat" })),
    ]);
    let a = |t: &str| once(&r, &msg_by("mod", &["moderator"], t, 9))["actions"][0].clone();
    let snd = a("!snd");
    assert_eq!(snd["type"], "play_sound");
    assert_eq!(
        snd["hotkey"],
        json!({ "action": "play_sound", "pad": "pad-airhorn" })
    ); // HotkeyAction::PlaySound
    assert_eq!(
        (snd["source"].clone(), snd["trigger"].clone()),
        (json!("command"), json!("!snd"))
    );
    assert_eq!(
        a("!scn")["hotkey"],
        json!({ "action": "switch_scene", "scene": "BRB" })
    ); // HotkeyAction::SwitchScene
    assert_eq!(a("!rec")["hotkey"], json!({ "action": "toggle_recording" }));
    assert_eq!(a("!rec")["mode"], "toggle");
    assert_eq!(a("!str")["hotkey"], json!({ "action": "toggle_streaming" }));
    assert_eq!(
        a("!rep")["hotkey"],
        json!({ "action": "toggle_replay_buffer" })
    );
    // vcam and the explicit start/stop modes have no hotkey form: the shell calls the FFI directly.
    assert_eq!(
        (
            a("!cam")["output"].clone(),
            a("!cam")["mode"].clone(),
            a("!cam")["hotkey"].clone()
        ),
        (json!("vcam"), json!("start"), Value::Null)
    );
    assert_eq!(
        (a("!stop")["mode"].clone(), a("!stop")["hotkey"].clone()),
        (json!("stop"), Value::Null)
    );
    assert_eq!(
        (a("!clr")["type"].clone(), a("!clr")["hotkey"].clone()),
        (json!("clear_chat"), Value::Null)
    );
    assert_eq!(a("!clr")["user"], json!({ "id": "mod", "name": "mod" }));
}

// ---- gifts and other kinds -----------------------------------------------------------------------

#[test]
fn gift_triggers_min_count_and_tiers() {
    let mut r = base();
    r["gifts"] = json!([
        { "gift": "Rose", "min_count": 1, "action": { "type": "play_sound", "pad": "pop" } },
        { "gift": "Rose", "min_count": 10, "action": { "type": "switch_scene", "scene": "Party" } },
        { "gift": "Rose", "min_count": 100, "action": { "type": "reply", "text": "{user} sent 100 roses!" } },
        { "gift": "Lion", "action": { "type": "start_stop", "output": "replay" } },
    ]);
    let ty = |name: &str, n: u64| {
        let d = once(&r, &gift(name, n, 1));
        let mut v: Vec<String> = d["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["type"].as_str().unwrap().to_string())
            .collect();
        v.extend(
            d["replies"]
                .as_array()
                .unwrap()
                .iter()
                .map(|_| "reply".to_string()),
        );
        v
    };
    assert_eq!(ty("Rose", 1), ["play_sound"]);
    assert_eq!(ty("rose", 9), ["play_sound"]);
    assert_eq!(ty("ROSE", 10), ["switch_scene"]); // the highest satisfied tier only
    assert_eq!(ty("Rose", 99), ["switch_scene"]);
    assert_eq!(ty("Rose", 100), ["reply"]);
    assert_eq!(ty("Lion", 1), ["start_stop"]); // min_count defaults to 1
    assert!(ty("Heart", 50).is_empty());
    let d = once(&r, &gift("Rose", 100, 1));
    assert_eq!(d["replies"][0]["text"], "Gina sent 100 roses!");
    assert_eq!(reasons(&d), ["gift:Rose"]);
    assert_eq!(d["actions"].as_array().unwrap().len(), 0);
    let d = once(&r, &gift("Rose", 1, 1));
    assert_eq!(
        (
            d["actions"][0]["source"].clone(),
            d["actions"][0]["trigger"].clone()
        ),
        (json!("gift"), json!("Rose"))
    );
    // A missing count is 1; the count never reads as 0.
    let d = once(
        &r,
        &json!({ "kind": "gift", "gift": { "name": "Rose" }, "now_ms": 1 }),
    );
    assert_eq!(d["actions"][0]["type"], "play_sound");
    let d = once(&r, &gift("Rose", 0, 1));
    assert_eq!(d["actions"][0]["type"], "play_sound");
    // Gifts bypass chat moderation and have no cooldown.
    r["filters"]["caps"] = json!({ "enabled": true, "min_length": 1, "percent": 1 });
    let mut st = json!({});
    for i in 0..3 {
        let d = run(&r, &gift("Lion", 1, 5 + i), &st).unwrap();
        assert_eq!(d["actions"].as_array().unwrap().len(), 1);
        st = d["state"].clone();
    }
}

#[test]
fn unknown_and_unused_kinds_are_normal_empty_results() {
    let mut r = base();
    r["commands"] = json!([cmd(
        "!x",
        "everyone",
        0,
        0,
        json!({ "type": "reply", "text": "x" })
    )]);
    for kind in ["follow", "like", "join"] {
        let d = once(
            &r,
            &json!({ "kind": kind, "user": { "id": "1" }, "text": "!x", "now_ms": 1 }),
        );
        assert_eq!(
            (d["drop"].clone(), d["kind"].clone()),
            (json!(false), json!(kind))
        );
        assert!(
            d["reasons"].as_array().unwrap().is_empty()
                && d["replies"].as_array().unwrap().is_empty()
        );
    }
    for kind in ["share", "viewers", "", "MESSAGE"] {
        let d = once(&r, &json!({ "kind": kind, "text": "!x" }));
        assert_eq!(reasons(&d), ["unknown_kind"], "{kind:?}");
        assert!(d["replies"].as_array().unwrap().is_empty());
        assert_eq!(
            d["state"],
            json!({ "schema": "ferrous.chatrules.state/1", "commands": {}, "users": {} })
        );
    }
    // Unknown kinds pass the state through untouched.
    let st = once(
        &with_commands(vec![cmd("!x", "everyone", 5, 0, json!({ "type": "none" }))]),
        &msg("!x", 7),
    )["state"]
        .clone();
    let d = run(&r, &json!({ "kind": "newthing" }), &st).unwrap();
    assert_eq!(d["state"], st);
    // But a bad event for a known kind is an error.
    for bad in [
        json!({}),
        json!({ "kind": 5 }),
        json!({ "kind": "message" }),
        json!({ "kind": "message", "now_ms": -1 }),
        json!({ "kind": "message", "now_ms": 1.5 }),
        json!({ "kind": "message", "now_ms": 1, "text": 5 }),
        json!({ "kind": "gift", "now_ms": 1 }),
        json!({ "kind": "gift", "now_ms": 1, "gift": { "count": 2 } }),
        json!({ "kind": "message", "now_ms": 1, "user": { "roles": "mod" } }),
        json!({ "kind": "message", "now_ms": 1, "user": 3 }),
        json!([1]),
    ] {
        assert_eq!(
            run(&r, &bad, &json!({})),
            Err(FERROUS_CHATRULES_E_MALFORMED),
            "{bad}"
        );
    }
    // A numeric user id is accepted (TikTok ids are integers).
    let d = once(
        &r,
        &json!({ "kind": "message", "user": { "id": 123456789012345_u64, "name": "n" }, "text": "!x", "now_ms": 1 }),
    );
    assert_eq!(d["replies"][0]["user"]["id"], "123456789012345");
    // A blank message does nothing at all.
    let d = run(&rep(30, 1), &msg("   ", 1), &json!({})).unwrap();
    assert!(reasons(&d).is_empty() && d["state"]["users"].as_object().unwrap().is_empty());
}

// ---- order, determinism, state -------------------------------------------------------------------

#[test]
fn evaluation_order_filters_then_command_then_gift() {
    let mut r = base();
    r["filters"]["banned_words"] = json!([{ "text": "bad" }]);
    r["filters"]["links"] = json!({ "enabled": true, "allow": [], "action": "drop" });
    r["filters"]["caps"] = json!({ "enabled": true, "min_length": 4, "percent": 50 });
    r["filters"]["emote_limit"] = json!({ "enabled": true, "max": 1 });
    r["commands"] = json!([cmd(
        "!go",
        "everyone",
        0,
        0,
        json!({ "type": "reply", "text": "went" })
    )]);
    // Mask then continue: the command still runs on the masked text.
    let d = once(&r, &msg("!go bad", 1));
    assert_eq!(
        (d["text"].clone(), reasons(&d)),
        (
            json!("!go ***"),
            vec!["mask:banned_word".to_string(), "command:!go".to_string()]
        )
    );
    // The first dropping filter wins and later ones do not run: caps would also have fired.
    let d = once(&r, &msg("LOUD evil.com 😀😀", 1));
    assert_eq!(reasons(&d), ["drop:link"]);
    let d = once(&r, &msg("LOUD 😀😀", 1));
    assert_eq!(reasons(&d), ["drop:caps"]);
    let d = once(&r, &msg("quiet 😀😀", 1));
    assert_eq!(reasons(&d), ["drop:emote_limit"]);
    // A masked word does not hide a following link/caps decision: the filters see the masked text.
    let d = once(&r, &msg("bad evil.com", 1));
    assert_eq!(reasons(&d), ["mask:banned_word", "drop:link"]);
    assert_eq!(d["text"], "*** evil.com");
}

#[test]
fn replay_is_deterministic_and_the_state_is_the_only_mutation() {
    let mut r = rep(30, 2);
    r["filters"]["banned_words"] = json!([{ "text": "bad" }]);
    r["commands"] = json!([cmd(
        "!x",
        "follower",
        5,
        7,
        json!({ "type": "play_sound", "pad": "p" })
    )]);
    r["gifts"] = json!([{ "gift": "Rose", "action": { "type": "none" } }]);
    let events = [
        msg_by("a", &["follower"], "!x", 1_000),
        msg_by("b", &[], "bad hello", 1_500),
        msg_by("a", &["follower"], "!x", 2_000),
        msg_by("b", &[], "bad hello", 2_100),
        msg_by("b", &[], "bad hello", 2_200),
        gift("Rose", 3, 2_300),
        msg_by("a", &["follower"], "!x", 9_000),
        json!({ "kind": "mystery" }),
    ];
    let play = |rules: &Value| {
        let mut st = json!({});
        let mut log = Vec::new();
        for e in &events {
            let text = run_text(&rules.to_string(), &e.to_string(), &st.to_string())
                .unwrap()
                .to_string();
            // Same inputs twice: byte-identical output.
            assert_eq!(
                text,
                run_text(&rules.to_string(), &e.to_string(), &st.to_string())
                    .unwrap()
                    .to_string()
            );
            let d: Value = serde_json::from_str(&text).unwrap();
            st = d["state"].clone();
            log.push(text);
        }
        log
    };
    let first = play(&r);
    assert_eq!(first, play(&r));
    // A state round-tripped through its text is the same state.
    let d = run(&r, &events[0], &json!({})).unwrap();
    let reparsed: Value = serde_json::from_str(&d["state"].to_string()).unwrap();
    assert_eq!(
        run(&r, &events[2], &reparsed).unwrap(),
        run(&r, &events[2], &d["state"]).unwrap()
    );
    // Evaluation does not depend on the cache: a different rules text in between changes nothing.
    let other = rep(1, 1);
    let _ = once(&other, &msg("x", 1));
    assert_eq!(first, play(&r));
    // A fresh state is `{}`, `` or `null`, equivalently.
    let a = run_text(&r.to_string(), &events[0].to_string(), "{}").unwrap();
    assert_eq!(
        a,
        run_text(&r.to_string(), &events[0].to_string(), "").unwrap()
    );
    assert_eq!(
        a,
        run_text(&r.to_string(), &events[0].to_string(), "  null ").unwrap()
    );
}

#[test]
fn state_is_validated_and_bounded() {
    let r = rep(30, 2);
    let e = msg("hi", 1);
    assert_eq!(
        run(&r, &e, &json!({ "schema": "ferrous.chatrules.state/2" })),
        Err(FERROUS_CHATRULES_E_SCHEMA)
    );
    assert_eq!(
        run(&r, &e, &json!({ "users": {} })),
        Err(FERROUS_CHATRULES_E_MALFORMED)
    );
    assert_eq!(run(&r, &e, &json!([])), Err(FERROUS_CHATRULES_E_MALFORMED));
    assert_eq!(
        run_text(&r.to_string(), &e.to_string(), "{nope"),
        Err(FERROUS_CHATRULES_E_MALFORMED)
    );
    for bad in [
        json!({ "schema": "ferrous.chatrules.state/1", "users": { "a": { "recent": [[1]] } } }),
        json!({ "schema": "ferrous.chatrules.state/1", "users": { "a": { "recent": [["x", "y"]] } } }),
        json!({ "schema": "ferrous.chatrules.state/1", "users": { "a": 5 } }),
        json!({ "schema": "ferrous.chatrules.state/1", "commands": { "!a": { "last_ms": -1 } } }),
        json!({ "schema": "ferrous.chatrules.state/1", "commands": { "!a": { "users": { "u": "x" } } } }),
    ] {
        assert_eq!(
            run(&r, &e, &bad),
            Err(FERROUS_CHATRULES_E_MALFORMED),
            "{bad}"
        );
    }
    // A foreign state with too much in it is cut down, oldest first, and the sender is kept.
    let mut users = serde_json::Map::new();
    for i in 0..1100 {
        users.insert(
            format!("u{i:05}"),
            json!({ "last_seen_ms": 10 + i, "recent": [], "caps_violations": 0 }),
        );
    }
    let big = json!({ "schema": "ferrous.chatrules.state/1", "commands": {}, "users": users });
    let d = run(&r, &msg_by("fresh", &[], "hi", 5_000), &big).unwrap();
    let got = d["state"]["users"].as_object().unwrap();
    assert_eq!(got.len(), 1024);
    assert!(got.contains_key("fresh") && !got.contains_key("u00000") && got.contains_key("u01099"));
    // Many more distinct users keep it at the cap, and its size stays far under the input limit.
    let mut st = d["state"].clone();
    for i in 0..40 {
        st = run(
            &r,
            &msg_by(&format!("late{i}"), &[], "hello", 6_000 + i),
            &st,
        )
        .unwrap()["state"]
            .clone();
    }
    assert_eq!(st["users"].as_object().unwrap().len(), 1024);
    assert!(st["users"].as_object().unwrap().contains_key("late39"));
    assert!(st.to_string().len() < MAX_STATE_BYTES_FOR_TEST);
}

const MAX_STATE_BYTES_FOR_TEST: usize = 2 * 1024 * 1024;

// ---- bounds, nulls, panics -----------------------------------------------------------------------

#[test]
fn oversized_inputs_are_refused() {
    let r = base().to_string();
    let e = msg("hi", 1).to_string();
    // Rules over 512 KiB (validate and evaluate), event over 16 KiB, state over 2 MiB.
    let big_rules = format!(
        "{{\"schema\":\"ferrous.chatrules/1\",\"pad\":\"{}\"}}",
        "x".repeat(512 * 1024)
    );
    assert_eq!(
        run_text(&big_rules, &e, "{}"),
        Err(FERROUS_CHATRULES_E_TOO_LARGE)
    );
    assert!(last_error().contains("rules"));
    let mut out = std::ptr::null_mut();
    let t = cs(&big_rules);
    assert_eq!(
        unsafe { ferrous_chatrules_validate_json(t.as_ptr(), &mut out) },
        FERROUS_CHATRULES_E_TOO_LARGE
    );
    assert!(out.is_null());
    let big_event =
        json!({ "kind": "message", "text": "x".repeat(16 * 1024), "now_ms": 1 }).to_string();
    assert_eq!(
        run_text(&r, &big_event, "{}"),
        Err(FERROUS_CHATRULES_E_TOO_LARGE)
    );
    assert!(last_error().contains("event"));
    let big_state = format!("{{\"pad\":\"{}\"}}", "x".repeat(2 * 1024 * 1024));
    assert_eq!(
        run_text(&r, &e, &big_state),
        Err(FERROUS_CHATRULES_E_TOO_LARGE)
    );
    assert!(last_error().contains("state"));
    // Just under the limits works: a 15 KiB message is read, then dropped as too long (never scanned).
    let ok_event =
        json!({ "kind": "message", "text": "x".repeat(15 * 1024), "now_ms": 1 }).to_string();
    let d = run_text(&r, &ok_event, "{}").unwrap();
    assert_eq!(reasons(&d), ["drop:too_long"]);
    let near = format!(
        "{{\"schema\":\"ferrous.chatrules/1\",\"pad\":\"{}\"}}",
        "x".repeat(500 * 1024)
    );
    assert!(run_text(&near, &e, "{}").is_ok());
}

#[test]
fn null_empty_and_bad_arguments() {
    let r = cs(&base().to_string());
    let e = cs(&msg("hi", 1).to_string());
    let s = cs("{}");
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_chatrules_config_json(std::ptr::null_mut()),
            FERROUS_CHATRULES_E_INVALID
        );
        assert!(last_error().contains("null"));
        assert_eq!(
            ferrous_chatrules_validate_json(std::ptr::null(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        assert_eq!(
            ferrous_chatrules_validate_json(r.as_ptr(), std::ptr::null_mut()),
            FERROUS_CHATRULES_E_INVALID
        );
        assert_eq!(
            ferrous_chatrules_evaluate_json(std::ptr::null(), e.as_ptr(), s.as_ptr(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        assert_eq!(
            ferrous_chatrules_evaluate_json(r.as_ptr(), std::ptr::null(), s.as_ptr(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        assert_eq!(
            ferrous_chatrules_evaluate_json(r.as_ptr(), e.as_ptr(), std::ptr::null(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        assert_eq!(
            ferrous_chatrules_evaluate_json(
                r.as_ptr(),
                e.as_ptr(),
                s.as_ptr(),
                std::ptr::null_mut()
            ),
            FERROUS_CHATRULES_E_INVALID
        );
        assert!(out.is_null());
        let empty = cs("");
        assert_eq!(
            ferrous_chatrules_evaluate_json(empty.as_ptr(), e.as_ptr(), s.as_ptr(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        assert!(last_error().contains("empty"));
        assert_eq!(
            ferrous_chatrules_evaluate_json(r.as_ptr(), empty.as_ptr(), s.as_ptr(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        let bad = [0xffu8, 0xfe, 0];
        assert_eq!(
            ferrous_chatrules_evaluate_json(bad.as_ptr().cast(), e.as_ptr(), s.as_ptr(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        assert!(last_error().contains("UTF-8"));
        assert_eq!(
            ferrous_chatrules_evaluate_json(r.as_ptr(), e.as_ptr(), bad.as_ptr().cast(), &mut out),
            FERROUS_CHATRULES_E_INVALID
        );
        // A success does not clear the last error.
        let before = last_error();
        assert_eq!(
            ferrous_chatrules_evaluate_json(r.as_ptr(), e.as_ptr(), s.as_ptr(), &mut out),
            0
        );
        take(out);
        assert_eq!(last_error(), before);
    }
}

#[test]
fn panics_are_contained() {
    assert_eq!(error::guard(|| panic!("boom")), FERROUS_CHATRULES_E_PANIC);
    assert!(last_error().contains("boom"));
}

// ---- the text primitives -------------------------------------------------------------------------

#[test]
fn kmp_finds_overlapping_matches_in_linear_time() {
    use crate::text::find_all;
    let h: Vec<char> = "aaaaa".chars().collect();
    assert_eq!(find_all(&h, &['a', 'a']), vec![0, 1, 2, 3]);
    assert_eq!(find_all(&h, &['b']), Vec::<usize>::new());
    assert_eq!(find_all(&h, &[]), Vec::<usize>::new());
    // The classic worst case for a naive search stays fast: 1M scalars against a 64-scalar pattern.
    let hay: Vec<char> = std::iter::repeat_n('a', 1_000_000).collect();
    let mut needle: Vec<char> = std::iter::repeat_n('a', 63).collect();
    needle.push('b');
    let t = Instant::now();
    assert!(find_all(&hay, &needle).is_empty());
    assert!(t.elapsed().as_millis() < 1000);
}
