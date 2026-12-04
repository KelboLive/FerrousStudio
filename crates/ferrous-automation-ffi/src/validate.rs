//! Parsing and validation of a `ferrous.automation/1` document.
//!
//! One pass reads every field with its type and range; a bad value is reported and the rule it
//! belongs to is dropped, so the rest of the document is still checked. Every issue carries the
//! path of the offending field (`rules[3].trigger.minutes`, `rules[0].action.scene`). Unknown
//! fields are errors at every level, and duplicate rule ids are errors: a typo must not silently
//! keep a rule the user believes they changed.
//!
//! `evaluate` uses the same parser, so a rule `validate` rejects is a rule `evaluate` skips (with a
//! warning) rather than one it half-understands.

use serde_json::{Map, Value};

use crate::config::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    pub(crate) fn to_json(&self) -> Value {
        serde_json::json!({
            "path": self.path,
            "code": self.code,
            "message": self.message,
        })
    }
}

pub(crate) struct Report {
    /// The rules that validated. Rules with any issue are absent.
    pub rules: Vec<Rule>,
    pub issues: Vec<Issue>,
    pub truncated: bool,
    /// `Some` when the document itself cannot be evaluated (not JSON, not an object, the wrong
    /// `schema`, or `rules` that is not an array). Individual bad rules are not fatal.
    pub fatal: Option<(&'static str, String)>,
}

struct Ctx {
    issues: Vec<Issue>,
    truncated: bool,
}

impl Ctx {
    fn new() -> Self {
        Self {
            issues: Vec::new(),
            truncated: false,
        }
    }

    fn add(&mut self, path: &str, code: &'static str, message: impl Into<String>) {
        if self.issues.len() >= MAX_ISSUES {
            self.truncated = true;
            return;
        }
        self.issues.push(Issue {
            path: if path.is_empty() {
                "$".into()
            } else {
                path.into()
            },
            code,
            message: message.into(),
        });
    }

    fn report(self, rules: Vec<Rule>, fatal: Option<(&'static str, String)>) -> Report {
        Report {
            rules,
            issues: self.issues,
            truncated: self.truncated,
            fatal,
        }
    }
}

fn join(base: &str, key: &str) -> String {
    if base.is_empty() {
        key.to_string()
    } else {
        format!("{base}.{key}")
    }
}

fn at(base: &str, index: usize) -> String {
    format!("{base}[{index}]")
}

fn list(names: &[&str]) -> String {
    names.join(", ")
}

/// Checks that `v` is an object and reports unknown keys. Returns `None` (with an issue) when it is
/// not an object.
fn object<'a>(
    c: &mut Ctx,
    v: &'a Value,
    path: &str,
    known: &[&str],
) -> Option<&'a Map<String, Value>> {
    let Some(m) = v.as_object() else {
        c.add(path, "type", "expected an object");
        return None;
    };
    for k in m.keys() {
        if !known.contains(&k.as_str()) {
            c.add(
                &join(path, k),
                "unknown_field",
                format!("unknown field \"{k}\""),
            );
        }
    }
    Some(m)
}

/// A required string of 1 to `max` characters.
fn text(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str, max: usize) -> Option<String> {
    let p = join(path, key);
    match m.get(key) {
        None | Some(Value::Null) => {
            c.add(&p, "missing", "required");
            None
        }
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                c.add(&p, "empty", "must not be empty");
                return None;
            }
            if s.chars().count() > max {
                c.add(&p, "too_long", format!("must be at most {max} characters"));
                return None;
            }
            Some(s.clone())
        }
        Some(_) => {
            c.add(&p, "type", "expected a string");
            None
        }
    }
}

/// An optional string of at most `max` characters; absent and `null` are empty.
fn text_opt(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    max: usize,
) -> Option<String> {
    let p = join(path, key);
    match m.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) if s.chars().count() <= max => Some(s.clone()),
        Some(Value::String(_)) => {
            c.add(&p, "too_long", format!("must be at most {max} characters"));
            None
        }
        Some(_) => {
            c.add(&p, "type", "expected a string");
            None
        }
    }
}

/// A required whole number in `lo..=hi`.
fn uint_req(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    lo: u32,
    hi: u32,
) -> Option<u32> {
    let p = join(path, key);
    match m.get(key) {
        None | Some(Value::Null) => {
            c.add(&p, "missing", "required");
            None
        }
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if v >= u64::from(lo) && v <= u64::from(hi) => Some(v as u32),
            _ => {
                c.add(
                    &p,
                    "range",
                    format!("must be a whole number from {lo} to {hi}"),
                );
                None
            }
        },
        Some(_) => {
            c.add(&p, "type", "expected a whole number");
            None
        }
    }
}

/// An optional whole number in `lo..=hi`; absent and `null` use `default`.
fn uint_opt(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    default: u32,
    lo: u32,
    hi: u32,
) -> Option<u32> {
    match m.get(key) {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if v >= u64::from(lo) && v <= u64::from(hi) => Some(v as u32),
            _ => {
                c.add(
                    &join(path, key),
                    "range",
                    format!("must be a whole number from {lo} to {hi}"),
                );
                None
            }
        },
        Some(_) => {
            c.add(&join(path, key), "type", "expected a whole number");
            None
        }
    }
}

/// A required `true`/`false`.
fn bool_req(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str) -> Option<bool> {
    let p = join(path, key);
    match m.get(key) {
        None | Some(Value::Null) => {
            c.add(&p, "missing", "required");
            None
        }
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            c.add(&p, "type", "expected true or false");
            None
        }
    }
}

/// An optional `true`/`false`; absent and `null` use `default`.
fn bool_opt(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    default: bool,
) -> Option<bool> {
    match m.get(key) {
        None | Some(Value::Null) => Some(default),
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            c.add(&join(path, key), "type", "expected true or false");
            None
        }
    }
}

/// `output` is required and must be one of the four outputs.
fn output(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str) -> Option<Output> {
    let p = join(path, key);
    match m.get(key) {
        None | Some(Value::Null) => {
            c.add(&p, "missing", "required");
            None
        }
        Some(Value::String(s)) => match Output::parse(s) {
            Some(o) => Some(o),
            None => {
                let names: Vec<&str> = Output::ALL.iter().map(|o| o.as_str()).collect();
                c.add(
                    &p,
                    "bad_output",
                    format!("\"{s}\" is not one of {}", list(&names)),
                );
                None
            }
        },
        Some(_) => {
            c.add(&p, "type", "expected a string");
            None
        }
    }
}

/// `HH:MM` on a 24-hour local clock, strictly two digits each.
pub(crate) fn parse_hh_mm(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return None;
    }
    let digits = [b[0], b[1], b[3], b[4]];
    if digits.iter().any(|d| !d.is_ascii_digit()) {
        return None;
    }
    let hh = u32::from(b[0] - b'0') * 10 + u32::from(b[1] - b'0');
    let mm = u32::from(b[3] - b'0') * 10 + u32::from(b[4] - b'0');
    if hh > 23 || mm > 59 {
        return None;
    }
    Some(hh * 60 + mm)
}

fn parse_trigger(c: &mut Ctx, v: &Value, path: &str) -> Option<Trigger> {
    let Some(m) = v.as_object() else {
        c.add(path, "type", "expected an object");
        return None;
    };
    let type_path = join(path, "type");
    let ty = match m.get("type") {
        None | Some(Value::Null) => {
            c.add(&type_path, "missing", "required");
            return None;
        }
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            c.add(&type_path, "type", "expected a string");
            return None;
        }
    };
    let allowed: &[&str] = match ty.as_str() {
        "every" => &["type", "minutes"],
        "daily" => &["type", "at"],
        "on_output" => &["type", "output", "state"],
        "on_scene" => &["type", "scene"],
        "on_startup" => &["type"],
        "on_watchdog" => &["type", "kind"],
        other => {
            c.add(
                &type_path,
                "bad_trigger",
                format!("\"{other}\" is not one of {}", list(&TRIGGER_TYPES)),
            );
            return None;
        }
    };
    let mut ok = true;
    for k in m.keys() {
        if !allowed.contains(&k.as_str()) {
            c.add(
                &join(path, k),
                "unknown_field",
                format!("unknown field \"{k}\""),
            );
            ok = false;
        }
    }
    let trigger = match ty.as_str() {
        "every" => {
            let minutes =
                match uint_req(c, m, "minutes", path, MIN_EVERY_MINUTES, MAX_EVERY_MINUTES) {
                    Some(v) => v,
                    None => {
                        ok = false;
                        MIN_EVERY_MINUTES
                    }
                };
            Trigger::Every { minutes }
        }
        "daily" => {
            let at_path = join(path, "at");
            let at_minutes = match m.get("at") {
                None | Some(Value::Null) => {
                    c.add(&at_path, "missing", "required");
                    ok = false;
                    0
                }
                Some(Value::String(s)) => match parse_hh_mm(s) {
                    Some(v) => v,
                    None => {
                        c.add(
                            &at_path,
                            "bad_time",
                            format!("\"{s}\" is not HH:MM from 00:00 to 23:59"),
                        );
                        ok = false;
                        0
                    }
                },
                Some(_) => {
                    c.add(&at_path, "type", "expected a string");
                    ok = false;
                    0
                }
            };
            Trigger::Daily { at_minutes }
        }
        "on_output" => {
            let out = match output(c, m, "output", path) {
                Some(o) => o,
                None => {
                    ok = false;
                    Output::Recording
                }
            };
            let state_path = join(path, "state");
            let edge = match m.get("state") {
                None | Some(Value::Null) => {
                    c.add(&state_path, "missing", "required");
                    ok = false;
                    OutputEdge::Start
                }
                Some(Value::String(s)) => match OutputEdge::parse(s) {
                    Some(e) => e,
                    None => {
                        c.add(
                            &state_path,
                            "bad_state",
                            format!("\"{s}\" is not start or stop"),
                        );
                        ok = false;
                        OutputEdge::Start
                    }
                },
                Some(_) => {
                    c.add(&state_path, "type", "expected a string");
                    ok = false;
                    OutputEdge::Start
                }
            };
            Trigger::OnOutput { output: out, edge }
        }
        "on_scene" => {
            let scene = match text(c, m, "scene", path, MAX_STRING_CHARS) {
                Some(s) => s,
                None => {
                    ok = false;
                    String::new()
                }
            };
            Trigger::OnScene { scene }
        }
        "on_startup" => Trigger::OnStartup,
        "on_watchdog" => {
            let kind_path = join(path, "kind");
            let kind = match m.get("kind") {
                None | Some(Value::Null) => {
                    c.add(&kind_path, "missing", "required");
                    ok = false;
                    WatchdogKind::LowFps
                }
                Some(Value::String(s)) => match WatchdogKind::parse(s) {
                    Some(k) => k,
                    None => {
                        let names: Vec<&str> =
                            WatchdogKind::ALL.iter().map(|k| k.as_str()).collect();
                        c.add(
                            &kind_path,
                            "bad_watchdog_kind",
                            format!("\"{s}\" is not one of {}", list(&names)),
                        );
                        ok = false;
                        WatchdogKind::LowFps
                    }
                },
                Some(_) => {
                    c.add(&kind_path, "type", "expected a string");
                    ok = false;
                    WatchdogKind::LowFps
                }
            };
            Trigger::OnWatchdog { kind }
        }
        _ => unreachable!("the type was checked above"),
    };
    if ok {
        Some(trigger)
    } else {
        None
    }
}

fn parse_action(c: &mut Ctx, v: &Value, path: &str) -> Option<Action> {
    let Some(m) = v.as_object() else {
        c.add(path, "type", "expected an object");
        return None;
    };
    let type_path = join(path, "type");
    let ty = match m.get("type") {
        None | Some(Value::Null) => {
            c.add(&type_path, "missing", "required");
            return None;
        }
        Some(Value::String(s)) => s.clone(),
        Some(_) => {
            c.add(&type_path, "type", "expected a string");
            return None;
        }
    };
    let allowed: &[&str] = match ty.as_str() {
        "switch_scene" => &["type", "scene"],
        "set_output" => &["type", "output", "active"],
        "play_sound" => &["type", "pad"],
        "set_source_visible" => &["type", "source_id", "visible"],
        "notify" => &["type", "text"],
        "none" => &["type"],
        other => {
            c.add(
                &type_path,
                "bad_action",
                format!("\"{other}\" is not one of {}", list(&ACTION_TYPES)),
            );
            return None;
        }
    };
    let mut ok = true;
    for k in m.keys() {
        if !allowed.contains(&k.as_str()) {
            c.add(
                &join(path, k),
                "unknown_field",
                format!("unknown field \"{k}\""),
            );
            ok = false;
        }
    }
    let action = match ty.as_str() {
        "switch_scene" => {
            let scene = match text(c, m, "scene", path, MAX_STRING_CHARS) {
                Some(s) => s,
                None => {
                    ok = false;
                    String::new()
                }
            };
            Action::SwitchScene { scene }
        }
        "set_output" => {
            let out = match output(c, m, "output", path) {
                Some(o) => o,
                None => {
                    ok = false;
                    Output::Recording
                }
            };
            let active = match bool_req(c, m, "active", path) {
                Some(b) => b,
                None => {
                    ok = false;
                    false
                }
            };
            Action::SetOutput {
                output: out,
                active,
            }
        }
        "play_sound" => {
            let pad = match text(c, m, "pad", path, MAX_STRING_CHARS) {
                Some(s) => s,
                None => {
                    ok = false;
                    String::new()
                }
            };
            Action::PlaySound { pad }
        }
        "set_source_visible" => {
            let source_id = match text(c, m, "source_id", path, MAX_STRING_CHARS) {
                Some(s) => s,
                None => {
                    ok = false;
                    String::new()
                }
            };
            let visible = match bool_req(c, m, "visible", path) {
                Some(b) => b,
                None => {
                    ok = false;
                    false
                }
            };
            Action::SetSourceVisible { source_id, visible }
        }
        "notify" => {
            let text = match text(c, m, "text", path, MAX_TEXT_CHARS) {
                Some(s) => s,
                None => {
                    ok = false;
                    String::new()
                }
            };
            Action::Notify { text }
        }
        "none" => Action::None,
        _ => unreachable!("the type was checked above"),
    };
    if ok {
        Some(action)
    } else {
        None
    }
}

fn parse_rule(c: &mut Ctx, v: &Value, path: &str) -> Option<Rule> {
    let m = object(c, v, path, &RULE_KEYS)?;
    let mut ok = true;
    let id = match text(c, m, "id", path, MAX_ID_CHARS) {
        Some(s) => s,
        None => {
            ok = false;
            String::new()
        }
    };
    let name = match text_opt(c, m, "name", path, MAX_NAME_CHARS) {
        Some(s) => s,
        None => {
            ok = false;
            String::new()
        }
    };
    let enabled = match bool_opt(c, m, "enabled", path, true) {
        Some(b) => b,
        None => {
            ok = false;
            true
        }
    };
    let cooldown_secs = match uint_opt(c, m, "cooldown_secs", path, 0, 0, MAX_COOLDOWN_SECS) {
        Some(n) => n,
        None => {
            ok = false;
            0
        }
    };
    let trigger_path = join(path, "trigger");
    let trigger = match m.get("trigger") {
        None | Some(Value::Null) => {
            c.add(&trigger_path, "missing", "required");
            ok = false;
            None
        }
        Some(v) => parse_trigger(c, v, &trigger_path),
    };
    let action_path = join(path, "action");
    let action = match m.get("action") {
        None | Some(Value::Null) => {
            c.add(&action_path, "missing", "required");
            ok = false;
            None
        }
        Some(v) => parse_action(c, v, &action_path),
    };
    match (ok, trigger, action) {
        (true, Some(trigger), Some(action)) => Some(Rule {
            id,
            name,
            enabled,
            trigger,
            action,
            cooldown_secs,
        }),
        _ => None,
    }
}

/// Parses and validates a config document. Text that is not JSON or not an object is a fatal
/// `malformed_json`/`type`; the caller turns `fatal` into an error code.
pub(crate) fn parse(text: &str) -> Report {
    let mut c = Ctx::new();
    let doc: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            let message = format!("not valid JSON (line {}, column {})", e.line(), e.column());
            c.add("$", "malformed_json", message.clone());
            return c.report(Vec::new(), Some(("malformed_json", message)));
        }
    };
    if !doc.is_object() {
        c.add("$", "type", "expected a JSON object");
        return c.report(
            Vec::new(),
            Some(("type", "config must be a JSON object".into())),
        );
    }
    let Some(m) = object(&mut c, &doc, "", &ROOT_KEYS) else {
        return c.report(
            Vec::new(),
            Some(("type", "config must be a JSON object".into())),
        );
    };
    if let Some(v) = m.get("schema") {
        match v.as_str() {
            Some(s) if s == SCHEMA => {}
            Some(s) => {
                let message = format!("\"{s}\" is not \"{SCHEMA}\"");
                c.add("schema", "schema", message.clone());
                return c.report(Vec::new(), Some(("schema", message)));
            }
            None => {
                let message = "schema must be a string".to_string();
                c.add("schema", "type", message.clone());
                return c.report(Vec::new(), Some(("type", message)));
            }
        }
    }
    let mut rules = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    match m.get("rules") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            if items.len() > MAX_RULES {
                c.add(
                    "rules",
                    "too_many",
                    format!("at most {MAX_RULES} rules; the rest are ignored"),
                );
            }
            for (i, item) in items.iter().take(MAX_RULES).enumerate() {
                let path = at("rules", i);
                if let Some(rule) = parse_rule(&mut c, item, &path) {
                    if let Some(first) = ids.iter().position(|id| id == &rule.id) {
                        c.add(
                            &join(&path, "id"),
                            "duplicate_id",
                            format!("rule id \"{}\" is already used by rules[{first}]", rule.id),
                        );
                    } else {
                        ids.push(rule.id.clone());
                        rules.push(rule);
                    }
                }
            }
        }
        Some(_) => {
            let message = "rules must be an array".to_string();
            c.add("rules", "type", message.clone());
            return c.report(Vec::new(), Some(("type", message)));
        }
    }
    c.report(rules, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_strictly() {
        assert_eq!(parse_hh_mm("00:00"), Some(0));
        assert_eq!(parse_hh_mm("09:05"), Some(545));
        assert_eq!(parse_hh_mm("23:59"), Some(1439));
        for bad in [
            "24:00", "9:05", "09:60", "0905", "09:5", "09:05:00", "", "aa:bb", " 9:05",
        ] {
            assert_eq!(parse_hh_mm(bad), None, "{bad}");
        }
    }

    #[test]
    fn defaults_from_empty_object() {
        let r = parse("{}");
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert!(r.rules.is_empty());
    }

    #[test]
    fn the_default_document_validates() {
        let r = parse(&default_json());
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert!(r.rules.is_empty());
    }

    #[test]
    fn a_full_document_parses() {
        let r = parse(
            r#"{"schema":"ferrous.automation/1","rules":[
                {"id":"a","name":"A","enabled":false,
                 "trigger":{"type":"every","minutes":30},
                 "action":{"type":"switch_scene","scene":"Game"},"cooldown_secs":60},
                {"id":"b","trigger":{"type":"daily","at":"09:30"},
                 "action":{"type":"set_output","output":"recording","active":true}},
                {"id":"c","trigger":{"type":"on_output","output":"streaming","state":"stop"},
                 "action":{"type":"notify","text":"done"}},
                {"id":"d","trigger":{"type":"on_scene","scene":"BRB"},
                 "action":{"type":"play_sound","pad":"p1"}},
                {"id":"e","trigger":{"type":"on_startup"},
                 "action":{"type":"set_source_visible","source_id":"cam","visible":false}},
                {"id":"f","trigger":{"type":"on_watchdog","kind":"low_fps"},
                 "action":{"type":"none"}}
            ]}"#,
        );
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert_eq!(r.rules.len(), 6);
        assert_eq!(r.rules[0].trigger, Trigger::Every { minutes: 30 });
        assert_eq!(r.rules[1].trigger, Trigger::Daily { at_minutes: 570 });
        assert!(!r.rules[0].enabled);
        assert_eq!(r.rules[0].cooldown_secs, 60);
    }

    #[test]
    fn every_bad_field_is_reported_with_its_path() {
        let r = parse(
            r#"{"rules":[
                {"id":"a","trigger":{"type":"every","minutes":0},
                 "action":{"type":"switch_scene","scene":""}},
                {"id":"a","trigger":{"type":"daily","at":"25:00"},
                 "action":{"type":"set_output","output":"tv","active":"yes"}},
                {"id":"b","trigger":{"type":"on_output","output":"recording","state":"pause"},
                 "action":{"type":"nope"}},
                {"id":"c","trigger":{"type":"on_watchdog","kind":"slow"},
                 "action":{"type":"notify","text":"x"},"cooldown_secs":99999999}
            ]}"#,
        );
        let paths: Vec<&str> = r.issues.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"rules[0].trigger.minutes"), "{paths:?}");
        assert!(paths.contains(&"rules[0].action.scene"), "{paths:?}");
        assert!(paths.contains(&"rules[1].trigger.at"), "{paths:?}");
        assert!(paths.contains(&"rules[1].action.output"), "{paths:?}");
        assert!(paths.contains(&"rules[1].action.active"), "{paths:?}");
        assert!(paths.contains(&"rules[2].trigger.state"), "{paths:?}");
        assert!(paths.contains(&"rules[2].action.type"), "{paths:?}");
        assert!(paths.contains(&"rules[3].trigger.kind"), "{paths:?}");
        assert!(paths.contains(&"rules[3].cooldown_secs"), "{paths:?}");
        // A rule with any issue is dropped whole: none of these four survives.
        assert!(r.rules.is_empty(), "{:?}", r.rules);
    }

    #[test]
    fn unknown_keys_are_errors_at_every_level() {
        for doc in [
            r#"{"nope":1}"#,
            r#"{"rules":[{"id":"a","nope":1,"trigger":{"type":"on_startup"},"action":{"type":"none"}}]}"#,
            r#"{"rules":[{"id":"a","trigger":{"type":"every","minutes":1,"nope":1},"action":{"type":"none"}}]}"#,
            r#"{"rules":[{"id":"a","trigger":{"type":"on_startup"},"action":{"type":"none","nope":1}}]}"#,
        ] {
            let r = parse(doc);
            assert!(
                r.issues.iter().any(|i| i.code == "unknown_field"),
                "{doc}: {:?}",
                r.issues
            );
        }
    }

    #[test]
    fn malformed_and_non_object_documents_are_fatal() {
        for (doc, expected) in [
            ("{", "malformed_json"),
            ("[1]", "type"),
            ("null", "type"),
            (r#"{"schema":"ferrous.automation/2"}"#, "schema"),
            (r#"{"rules":{}}"#, "type"),
        ] {
            let r = parse(doc);
            assert_eq!(r.fatal.map(|f| f.0), Some(expected), "{doc}");
            assert!(r.rules.is_empty());
        }
    }

    #[test]
    fn missing_rules_is_an_empty_list() {
        let r = parse(r#"{"schema":"ferrous.automation/1"}"#);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert!(r.rules.is_empty());
    }

    #[test]
    fn duplicate_ids_keep_the_first_and_report_the_rest() {
        let r = parse(
            r#"{"rules":[
                {"id":"x","trigger":{"type":"on_startup"},"action":{"type":"none"}},
                {"id":"x","trigger":{"type":"on_startup"},"action":{"type":"none"}}
            ]}"#,
        );
        assert_eq!(r.rules.len(), 1);
        assert_eq!(r.issues.len(), 1);
        assert_eq!(r.issues[0].path, "rules[1].id");
        assert_eq!(r.issues[0].code, "duplicate_id");
    }

    #[test]
    fn too_many_rules_are_reported() {
        let rules: Vec<Value> = (0..=MAX_RULES)
            .map(|i| {
                serde_json::json!({
                    "id": format!("r{i}"),
                    "trigger": { "type": "on_startup" },
                    "action": { "type": "none" },
                })
            })
            .collect();
        let doc = serde_json::json!({ "rules": rules }).to_string();
        let r = parse(&doc);
        assert_eq!(r.rules.len(), MAX_RULES);
        assert!(
            r.issues.iter().any(|i| i.code == "too_many"),
            "{:?}",
            r.issues
        );
    }

    #[test]
    fn cooldown_bounds() {
        let doc = |secs: i64| {
            format!(
                r#"{{"rules":[{{"id":"a","trigger":{{"type":"on_startup"}},"action":{{"type":"none"}},"cooldown_secs":{secs}}}]}}"#
            )
        };
        assert!(parse(&doc(0)).issues.is_empty());
        assert!(parse(&doc(i64::from(MAX_COOLDOWN_SECS))).issues.is_empty());
        assert_eq!(parse(&doc(-1)).issues[0].code, "range");
        assert_eq!(
            parse(&doc(i64::from(MAX_COOLDOWN_SECS) + 1)).issues[0].code,
            "range"
        );
    }

    #[test]
    fn every_string_field_has_a_length_limit() {
        let long = "x".repeat(MAX_ID_CHARS + 1);
        let doc = format!(
            r#"{{"rules":[{{"id":"{long}","trigger":{{"type":"on_startup"}},"action":{{"type":"none"}}}}]}}"#
        );
        let r = parse(&doc);
        assert!(
            r.issues.iter().any(|i| i.code == "too_long"),
            "{:?}",
            r.issues
        );
    }
}
