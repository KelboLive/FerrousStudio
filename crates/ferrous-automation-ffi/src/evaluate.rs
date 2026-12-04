//! One event, the state the shell saved, and the rules: what fires, and the state to save next.
//!
//! Nothing here reads a clock, a file or the engine. The shell supplies `now_ms` (and, for `daily`
//! rules, the local wall clock), so replaying the same events over the same state gives the same
//! actions byte for byte.
//!
//! Event kinds and what they evaluate:
//!
//! * `tick` — `every` and `daily` rules only.
//! * `output` — `on_output` rules for that output and transition only.
//! * `scene` — `on_scene` rules only.
//! * `startup` — `on_startup` rules only, and the stored level baselines (outputs, scene, watchdog)
//!   are cleared so the first level observed after a launch is a baseline, not an edge.
//! * `watchdog` — `on_watchdog` rules for that incident kind only.
//!
//! A rule fires at most once per call, in config order.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::config::*;
use crate::validate::Report;

/// The kinds of event the shell sends.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EventKind {
    Tick,
    Output { output: Output, active: bool },
    Scene { scene: String },
    Startup,
    Watchdog { kind: WatchdogKind },
}

/// One validated event.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub now_ms: u64,
    pub kind: EventKind,
    /// Local calendar day (days since 1970-01-01). Only `daily` needs it.
    pub local_day: Option<u64>,
    /// Local wall-clock minute of day, 0 to 1439. Only `daily` needs it.
    pub local_minutes: Option<u32>,
}

const EVENT_KEYS: [&str; 8] = [
    "now_ms",
    "kind",
    "output",
    "active",
    "scene",
    "watchdog_kind",
    "local_day",
    "local_minutes",
];

fn non_empty<'a>(m: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    match m.get(key) {
        None | Some(Value::Null) => Err(format!("{key} is required")),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

impl Event {
    /// Parses one event. Strict: unknown keys and fields that do not belong to the kind are
    /// refused, so a shell that renamed a field fails loudly instead of silently firing nothing.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let doc: Value = serde_json::from_str(text).map_err(|e| {
            format!(
                "event is not valid JSON (line {}, column {})",
                e.line(),
                e.column()
            )
        })?;
        let Some(m) = doc.as_object() else {
            return Err("event must be a JSON object".into());
        };
        for key in m.keys() {
            if !EVENT_KEYS.contains(&key.as_str()) {
                return Err(format!("unknown event field \"{key}\""));
            }
        }
        let now_ms = m.get("now_ms").and_then(Value::as_u64).ok_or_else(|| {
            "now_ms is required and must be a non-negative whole number".to_string()
        })?;
        let kind = non_empty(m, "kind")?;
        let allowed: &[&str] = match kind {
            "tick" => &["now_ms", "kind", "local_day", "local_minutes"],
            "output" => &["now_ms", "kind", "output", "active"],
            "scene" => &["now_ms", "kind", "scene"],
            "startup" => &["now_ms", "kind"],
            "watchdog" => &["now_ms", "kind", "watchdog_kind"],
            other => {
                return Err(format!(
                    "kind \"{other}\" is not one of tick, output, scene, startup, watchdog"
                ))
            }
        };
        for key in m.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("field \"{key}\" does not belong to a {kind} event"));
            }
        }
        let local_day = match m.get("local_day") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_u64()
                    .ok_or_else(|| "local_day must be a non-negative whole number".to_string())?,
            ),
        };
        let local_minutes = match m.get("local_minutes") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let minutes = v
                    .as_u64()
                    .ok_or_else(|| "local_minutes must be a whole number".to_string())?;
                if minutes > 1439 {
                    return Err("local_minutes must be from 0 to 1439".into());
                }
                Some(minutes as u32)
            }
        };
        let kind = match kind {
            "tick" => EventKind::Tick,
            "output" => {
                let output = non_empty(m, "output")?;
                let output = Output::parse(output).ok_or_else(|| {
                    format!("\"{output}\" is not one of recording, streaming, replay, vcam")
                })?;
                let active = match m.get("active") {
                    Some(Value::Bool(b)) => *b,
                    None | Some(Value::Null) => return Err("active is required".into()),
                    Some(_) => return Err("active must be true or false".into()),
                };
                EventKind::Output { output, active }
            }
            "scene" => EventKind::Scene {
                scene: non_empty(m, "scene")?.to_string(),
            },
            "startup" => EventKind::Startup,
            "watchdog" => {
                let kind = non_empty(m, "watchdog_kind")?;
                let kind = WatchdogKind::parse(kind)
                    .ok_or_else(|| format!("\"{kind}\" is not a known watchdog incident kind"))?;
                EventKind::Watchdog { kind }
            }
            _ => unreachable!("the kind was checked above"),
        };
        Ok(Event {
            now_ms,
            kind,
            local_day,
            local_minutes,
        })
    }
}

/// What the state remembers about one rule. All fields are optional; absent means "never".
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RuleState {
    /// The last real fire, for `cooldown_secs`.
    pub last_fired_ms: Option<u64>,
    /// The tick that started an `every` timer, or its last fire.
    pub last_every_ms: Option<u64>,
    /// The local day a `daily` rule last fired.
    pub last_daily_day: Option<u64>,
}

/// Everything the shell persists between calls. `evaluate` returns it; the shell stores and passes
/// it back. A tag, not a handle: there is no hidden state and no reset call.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct State {
    /// The last accepted event time; a lower one is ignored.
    pub now_ms: Option<u64>,
    pub last_scene: Option<String>,
    pub outputs: BTreeMap<Output, bool>,
    pub last_watchdog: Option<WatchdogKind>,
    pub rules: BTreeMap<String, RuleState>,
}

fn state_uint(m: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} in a rule's state must be a non-negative whole number")),
    }
}

impl State {
    /// Parses the shell's saved state. Unknown fields are ignored so a newer state document does
    /// not wedge this library; a known field of the wrong type is `Err((false, ...))`, and a
    /// different `schema` is `Err((true, ...))`.
    pub(crate) fn from_value(v: &Value) -> Result<Self, (bool, String)> {
        let Some(m) = v.as_object() else {
            return Err((false, "state must be a JSON object".into()));
        };
        if let Some(schema) = m.get("schema") {
            match schema.as_str() {
                Some(s) if s == STATE_SCHEMA => {}
                Some(s) => {
                    return Err((true, format!("\"{s}\" is not \"{STATE_SCHEMA}\"")));
                }
                None => return Err((true, "state schema must be a string".into())),
            }
        }
        let mut state = State {
            now_ms: state_uint(m, "now_ms").map_err(|e| (false, e))?,
            ..State::default()
        };
        match m.get("last_scene") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => state.last_scene = Some(s.clone()),
            Some(_) => return Err((false, "last_scene must be a string".into())),
        }
        match m.get("outputs") {
            None | Some(Value::Null) => {}
            Some(Value::Object(outputs)) => {
                for (name, value) in outputs {
                    let Some(output) = Output::parse(name) else {
                        continue;
                    };
                    let Some(active) = value.as_bool() else {
                        return Err((false, format!("outputs.{name} must be true or false")));
                    };
                    state.outputs.insert(output, active);
                }
            }
            Some(_) => return Err((false, "outputs must be an object".into())),
        }
        match m.get("last_watchdog") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => state.last_watchdog = WatchdogKind::parse(s),
            Some(_) => return Err((false, "last_watchdog must be a string".into())),
        }
        match m.get("rules") {
            None | Some(Value::Null) => {}
            Some(Value::Object(rules)) => {
                for (id, value) in rules {
                    let Some(m) = value.as_object() else {
                        return Err((false, format!("rules.{id} must be an object")));
                    };
                    let last_fired_ms = state_uint(m, "last_fired_ms").map_err(|e| (false, e))?;
                    let last_every_ms = state_uint(m, "last_every_ms").map_err(|e| (false, e))?;
                    let last_daily_day = state_uint(m, "last_daily_day").map_err(|e| (false, e))?;
                    state.rules.insert(
                        id.clone(),
                        RuleState {
                            last_fired_ms,
                            last_every_ms,
                            last_daily_day,
                        },
                    );
                }
            }
            Some(_) => return Err((false, "rules in the state must be an object".into())),
        }
        Ok(state)
    }

    /// The document the shell persists. Rule entries for rules that no longer exist are dropped,
    /// so renaming or deleting rules cannot grow the state without bound.
    pub(crate) fn to_value(&self, rules: &[Rule]) -> Value {
        let ids: BTreeSet<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        let mut outputs = Map::new();
        for (output, active) in &self.outputs {
            outputs.insert(output.as_str().to_string(), Value::Bool(*active));
        }
        let mut stored = Map::new();
        for (id, rule) in &self.rules {
            if !ids.contains(id.as_str()) {
                continue;
            }
            let mut m = Map::new();
            if let Some(v) = rule.last_fired_ms {
                m.insert("last_fired_ms".into(), Value::from(v));
            }
            if let Some(v) = rule.last_every_ms {
                m.insert("last_every_ms".into(), Value::from(v));
            }
            if let Some(v) = rule.last_daily_day {
                m.insert("last_daily_day".into(), Value::from(v));
            }
            stored.insert(id.clone(), Value::Object(m));
        }
        serde_json::json!({
            "schema": STATE_SCHEMA,
            "now_ms": self.now_ms,
            "last_scene": self.last_scene,
            "outputs": Value::Object(outputs),
            "last_watchdog": self.last_watchdog.map(WatchdogKind::as_str),
            "rules": Value::Object(stored),
        })
    }
}

/// One action the shell must perform, with the rule that asked for it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fired {
    pub rule_id: String,
    pub rule_name: String,
    pub action: Action,
}

/// The configuration problems `evaluate` had to skip, as one-line warnings.
pub(crate) fn config_warnings(report: &Report) -> Vec<String> {
    report
        .issues
        .iter()
        .map(|i| format!("config {}: {}", i.path, i.message))
        .collect()
}

fn output_edge(was: bool, now: bool, edge: OutputEdge) -> bool {
    match edge {
        OutputEdge::Start => !was && now,
        OutputEdge::Stop => was && !now,
    }
}

/// Applies one event. `warnings` is appended to and capped by the caller.
pub(crate) fn evaluate(
    rules: &[Rule],
    event: &Event,
    mut state: State,
    warnings: &mut Vec<String>,
) -> (Vec<Fired>, State) {
    // Time only moves forward. An out-of-order event changes nothing, so a shell whose clock
    // stepped back cannot fire a burst of rules.
    if let Some(previous) = state.now_ms {
        if event.now_ms < previous {
            warnings.push(format!(
                "event ignored: now_ms {} is before the state's {previous}",
                event.now_ms
            ));
            return (Vec::new(), state);
        }
    }

    // A launch invalidates every level the previous run observed: the first output, scene and
    // watchdog event after it establishes the baseline again.
    if matches!(event.kind, EventKind::Startup) {
        state.outputs.clear();
        state.last_scene = None;
        state.last_watchdog = None;
    }

    // The edge this event represents, if any.
    let mut changed_output: Option<(Output, bool, bool)> = None;
    let mut changed_scene: Option<String> = None;
    let mut changed_watchdog: Option<WatchdogKind> = None;
    match &event.kind {
        EventKind::Output { output, active } => {
            let was = state.outputs.insert(*output, *active);
            if let Some(was) = was {
                changed_output = Some((*output, was, *active));
            }
        }
        EventKind::Scene { scene } => {
            let was = state.last_scene.replace(scene.clone());
            if was.as_deref().is_some_and(|was| was != scene) {
                changed_scene = Some(scene.clone());
            }
        }
        EventKind::Watchdog { kind } => {
            let was = state.last_watchdog.replace(*kind);
            if was.is_some_and(|was| was != *kind) {
                changed_watchdog = Some(*kind);
            }
        }
        EventKind::Tick | EventKind::Startup => {}
    }

    let is_tick = matches!(event.kind, EventKind::Tick);
    let is_startup = matches!(event.kind, EventKind::Startup);
    let mut fired = Vec::new();

    for rule in rules {
        if !rule.enabled {
            continue;
        }
        let rule_state = state.rules.entry(rule.id.clone()).or_default();
        let mut fire = false;
        let mut daily_day = None;
        match &rule.trigger {
            Trigger::Every { minutes } => {
                if is_tick {
                    match rule_state.last_every_ms {
                        // The first tick starts the timer; the first action is one interval later.
                        None => rule_state.last_every_ms = Some(event.now_ms),
                        Some(last) => {
                            let interval = u64::from(*minutes) * 60_000;
                            fire = event.now_ms.saturating_sub(last) >= interval;
                        }
                    }
                }
            }
            Trigger::Daily { at_minutes } => {
                if is_tick {
                    match (event.local_day, event.local_minutes) {
                        (Some(day), Some(minutes)) => {
                            // Once per local day, at or after HH:MM.
                            fire = minutes >= *at_minutes
                                && rule_state.last_daily_day.is_none_or(|last| day > last);
                            if fire {
                                daily_day = Some(day);
                            }
                        }
                        _ => warnings.push(format!(
                            "rule \"{}\": a daily trigger needs local_day and local_minutes on the tick event; skipped",
                            rule.id
                        )),
                    }
                }
            }
            Trigger::OnOutput { output, edge } => {
                if let Some((changed, was, now)) = changed_output {
                    fire = changed == *output && output_edge(was, now, *edge);
                }
            }
            Trigger::OnScene { scene } => {
                fire = changed_scene.as_deref() == Some(scene.as_str());
            }
            Trigger::OnStartup => fire = is_startup,
            Trigger::OnWatchdog { kind } => fire = changed_watchdog == Some(*kind),
        }
        if !fire {
            continue;
        }
        if let Some(last) = rule_state.last_fired_ms {
            if event.now_ms.saturating_sub(last) < u64::from(rule.cooldown_secs) * 1000 {
                continue;
            }
        }
        rule_state.last_fired_ms = Some(event.now_ms);
        if matches!(rule.trigger, Trigger::Every { .. }) {
            rule_state.last_every_ms = Some(event.now_ms);
        }
        if let Some(day) = daily_day {
            rule_state.last_daily_day = Some(day);
        }
        fired.push(Fired {
            rule_id: rule.id.clone(),
            rule_name: rule.display_name().to_string(),
            action: rule.action.clone(),
        });
    }

    let live: BTreeSet<&str> = rules.iter().map(|r| r.id.as_str()).collect();
    state.rules.retain(|id, _| live.contains(id.as_str()));
    state.now_ms = Some(event.now_ms);
    (fired, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_needs_a_kind_and_a_clock() {
        for (doc, field) in [
            (r#"{"kind":"tick"}"#, "now_ms"),
            (r#"{"now_ms":1}"#, "kind"),
            (r#"{"now_ms":-1,"kind":"tick"}"#, "now_ms"),
            (r#"{"now_ms":1,"kind":"pause"}"#, "kind"),
            (r#"{"now_ms":1,"kind":"tick","nope":1}"#, "nope"),
            (
                r#"{"now_ms":1,"kind":"output","output":"recording"}"#,
                "active",
            ),
            (
                r#"{"now_ms":1,"kind":"output","output":"tv","active":true}"#,
                "tv",
            ),
            (r#"{"now_ms":1,"kind":"scene"}"#, "scene"),
            (
                r#"{"now_ms":1,"kind":"watchdog","watchdog_kind":"slow"}"#,
                "slow",
            ),
            (r#"{"now_ms":1,"kind":"tick","scene":"Game"}"#, "scene"),
            (
                r#"{"now_ms":1,"kind":"tick","local_minutes":1440}"#,
                "local_minutes",
            ),
        ] {
            let e = Event::parse(doc).unwrap_err();
            assert!(e.contains(field), "{doc}: {e}");
        }
    }

    #[test]
    fn state_round_trips() {
        let state = State {
            now_ms: Some(10),
            last_scene: Some("Game".into()),
            outputs: [(Output::Recording, true)].into_iter().collect(),
            last_watchdog: Some(WatchdogKind::LowFps),
            rules: [(
                "a".into(),
                RuleState {
                    last_fired_ms: Some(5),
                    last_every_ms: Some(5),
                    last_daily_day: Some(19_000),
                },
            )]
            .into_iter()
            .collect(),
        };
        let rules = vec![Rule {
            id: "a".into(),
            name: String::new(),
            enabled: true,
            trigger: Trigger::OnStartup,
            action: Action::None,
            cooldown_secs: 0,
        }];
        let value = state.to_value(&rules);
        assert_eq!(State::from_value(&value).unwrap(), state);
        assert_eq!(value["schema"], STATE_SCHEMA);
    }

    #[test]
    fn a_wrong_state_schema_is_a_schema_error_and_unknown_fields_are_ignored() {
        let err = State::from_value(&serde_json::json!({"schema": "x"})).unwrap_err();
        assert!(err.0);
        let state = State::from_value(&serde_json::json!({"now_ms": 1, "future": true})).unwrap();
        assert_eq!(state.now_ms, Some(1));
    }
}
