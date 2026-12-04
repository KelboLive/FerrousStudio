//! Parsing and validation of a `ferrous.watchdog/1` document.
//!
//! One pass reads every field with its type and range; a bad value is reported and replaced by the
//! default so the rest of the document is still checked. Every issue carries the path of the
//! offending field (`fps.min_ratio`, `render_overrun.good_seconds`). Unknown fields are errors.

use serde_json::{Map, Value};

use crate::config::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

pub struct Report {
    pub config: Config,
    pub issues: Vec<Issue>,
    pub truncated: bool,
}

struct Ctx {
    issues: Vec<Issue>,
    truncated: bool,
}

impl Ctx {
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
}

fn join(base: &str, key: &str) -> String {
    if base.is_empty() {
        key.to_string()
    } else {
        format!("{base}.{key}")
    }
}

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

fn number(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    d: f64,
    lo: f64,
    hi: f64,
) -> f64 {
    match m.get(key) {
        None => d,
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() && n >= lo && n <= hi => n,
            Some(_) => {
                c.add(
                    &join(path, key),
                    "range",
                    format!("must be a number from {lo} to {hi}"),
                );
                d
            }
            None => {
                c.add(&join(path, key), "type", "expected a number");
                d
            }
        },
    }
}

fn uint(
    c: &mut Ctx,
    m: &Map<String, Value>,
    key: &str,
    path: &str,
    d: u32,
    lo: u32,
    hi: u32,
) -> u32 {
    match m.get(key) {
        None => d,
        Some(v) => match v.as_u64() {
            Some(n) if n >= u64::from(lo) && n <= u64::from(hi) => n as u32,
            Some(_) => {
                c.add(
                    &join(path, key),
                    "range",
                    format!("must be a whole number from {lo} to {hi}"),
                );
                d
            }
            None => {
                c.add(
                    &join(path, key),
                    "type",
                    "expected a non-negative whole number",
                );
                d
            }
        },
    }
}

fn boolean(c: &mut Ctx, m: &Map<String, Value>, key: &str, path: &str, d: bool) -> bool {
    match m.get(key) {
        None => d,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            c.add(&join(path, key), "type", "expected true or false");
            d
        }
    }
}

fn ratio_rule(c: &mut Ctx, m: &Map<String, Value>, key: &str, d: &RatioRule) -> RatioRule {
    let path = join("", key);
    let Some(v) = m.get(key) else {
        return d.clone();
    };
    let Some(sub) = object(c, v, &path, &["min_ratio", "bad_seconds", "good_seconds"]) else {
        return d.clone();
    };
    RatioRule {
        min_ratio: number(
            c,
            sub,
            "min_ratio",
            &path,
            d.min_ratio,
            RATIO_MIN,
            RATIO_MAX,
        ),
        bad_seconds: uint(
            c,
            sub,
            "bad_seconds",
            &path,
            d.bad_seconds,
            SECONDS_MIN,
            BAD_SECONDS_MAX,
        ),
        good_seconds: uint(
            c,
            sub,
            "good_seconds",
            &path,
            d.good_seconds,
            SECONDS_MIN,
            GOOD_SECONDS_MAX,
        ),
    }
}

fn hysteresis(c: &mut Ctx, m: &Map<String, Value>, key: &str, d: &Hysteresis) -> Hysteresis {
    let path = join("", key);
    let Some(v) = m.get(key) else {
        return d.clone();
    };
    let Some(sub) = object(c, v, &path, &["bad_seconds", "good_seconds"]) else {
        return d.clone();
    };
    Hysteresis {
        bad_seconds: uint(
            c,
            sub,
            "bad_seconds",
            &path,
            d.bad_seconds,
            SECONDS_MIN,
            BAD_SECONDS_MAX,
        ),
        good_seconds: uint(
            c,
            sub,
            "good_seconds",
            &path,
            d.good_seconds,
            SECONDS_MIN,
            GOOD_SECONDS_MAX,
        ),
    }
}

fn overrun_rule(c: &mut Ctx, m: &Map<String, Value>, key: &str, d: &OverrunRule) -> OverrunRule {
    let path = join("", key);
    let Some(v) = m.get(key) else {
        return d.clone();
    };
    let Some(sub) = object(c, v, &path, &["ratio", "bad_seconds", "good_seconds"]) else {
        return d.clone();
    };
    OverrunRule {
        ratio: number(c, sub, "ratio", &path, d.ratio, OVERRUN_MIN, OVERRUN_MAX),
        bad_seconds: uint(
            c,
            sub,
            "bad_seconds",
            &path,
            d.bad_seconds,
            SECONDS_MIN,
            BAD_SECONDS_MAX,
        ),
        good_seconds: uint(
            c,
            sub,
            "good_seconds",
            &path,
            d.good_seconds,
            SECONDS_MIN,
            GOOD_SECONDS_MAX,
        ),
    }
}

/// Parses and validates a config document. A document that is not JSON or not an object is a
/// `malformed_json` issue against `$`; the returned config is then the default one.
pub(crate) fn parse(text: &str) -> Report {
    let mut c = Ctx {
        issues: Vec::new(),
        truncated: false,
    };
    let d = Config::default();
    let doc: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            c.add(
                "$",
                "malformed_json",
                format!("not valid JSON (line {}, column {})", e.line(), e.column()),
            );
            return Report {
                config: d,
                issues: c.issues,
                truncated: c.truncated,
            };
        }
    };
    if !doc.is_object() {
        c.add("$", "type", "expected a JSON object");
        return Report {
            config: d,
            issues: c.issues,
            truncated: c.truncated,
        };
    }
    let Some(m) = object(&mut c, &doc, "", &ROOT_KEYS) else {
        return Report {
            config: d,
            issues: c.issues,
            truncated: c.truncated,
        };
    };
    if let Some(v) = m.get("schema") {
        match v.as_str() {
            Some(s) if s == SCHEMA => {}
            Some(s) => c.add("schema", "schema", format!("\"{s}\" is not \"{SCHEMA}\"")),
            None => c.add("schema", "type", "expected a string"),
        }
    }
    let fps = ratio_rule(&mut c, m, "fps", &d.fps);
    let bitrate = ratio_rule(&mut c, m, "bitrate", &d.bitrate);
    let reconnect = hysteresis(&mut c, m, "reconnect", &d.reconnect);
    let encoder_drops = {
        let path = join("", "encoder_drops");
        match m.get("encoder_drops") {
            None => d.encoder_drops.clone(),
            Some(v) => match object(&mut c, v, &path, &["per_minute"]) {
                Some(sub) => DropsRule {
                    per_minute: uint(
                        &mut c,
                        sub,
                        "per_minute",
                        &path,
                        d.encoder_drops.per_minute,
                        0,
                        COUNTER_MAX,
                    ),
                },
                None => d.encoder_drops.clone(),
            },
        }
    };
    let gpu_stalls = {
        let path = join("", "gpu_stalls");
        match m.get("gpu_stalls") {
            None => d.gpu_stalls.clone(),
            Some(v) => match object(&mut c, v, &path, &["max"]) {
                Some(sub) => StallsRule {
                    max: uint(&mut c, sub, "max", &path, d.gpu_stalls.max, 0, COUNTER_MAX),
                },
                None => d.gpu_stalls.clone(),
            },
        }
    };
    let render_overrun = overrun_rule(&mut c, m, "render_overrun", &d.render_overrun);
    let advice = boolean(&mut c, m, "advice", "", d.advice);
    Report {
        config: Config {
            schema: SCHEMA.into(),
            fps,
            bitrate,
            reconnect,
            encoder_drops,
            gpu_stalls,
            render_overrun,
            advice,
        },
        issues: c.issues,
        truncated: c.truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_from_empty_object() {
        let r = parse("{}");
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert_eq!(r.config, Config::default());
    }

    #[test]
    fn partial_document_keeps_other_defaults() {
        let r = parse(r#"{"fps":{"min_ratio":0.75},"advice":false}"#);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert_eq!(r.config.fps.min_ratio, 0.75);
        assert_eq!(r.config.fps.bad_seconds, 3);
        assert!(!r.config.advice);
    }

    #[test]
    fn every_bad_field_is_reported_with_its_path() {
        let r = parse(
            r#"{"fps":{"min_ratio":0.0,"bad_seconds":0,"good_seconds":601},"bitrate":{"min_ratio":1.5},
                "reconnect":{"bad_seconds":-1},"encoder_drops":{"per_minute":"x"},
                "gpu_stalls":{"max":-2},"render_overrun":{"ratio":0.0,"good_seconds":0},
                "advice":"yes"}"#,
        );
        let paths: Vec<&str> = r.issues.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"fps.min_ratio"), "{paths:?}");
        assert!(paths.contains(&"fps.bad_seconds"), "{paths:?}");
        assert!(paths.contains(&"fps.good_seconds"), "{paths:?}");
        assert!(paths.contains(&"bitrate.min_ratio"), "{paths:?}");
        assert!(paths.contains(&"reconnect.bad_seconds"), "{paths:?}");
        assert!(paths.contains(&"encoder_drops.per_minute"), "{paths:?}");
        assert!(paths.contains(&"gpu_stalls.max"), "{paths:?}");
        assert!(paths.contains(&"render_overrun.ratio"), "{paths:?}");
        assert!(paths.contains(&"render_overrun.good_seconds"), "{paths:?}");
        assert!(paths.contains(&"advice"), "{paths:?}");
    }

    #[test]
    fn unknown_keys_are_errors_at_every_level() {
        for doc in [
            r#"{"nope":1}"#,
            r#"{"fps":{"nope":1}}"#,
            r#"{"render_overrun":{"nope":1}}"#,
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
    fn malformed_and_non_object_documents() {
        assert_eq!(parse("{").issues[0].code, "malformed_json");
        assert_eq!(parse("[1]").issues[0].code, "type");
        assert_eq!(parse("null").issues[0].code, "type");
        assert_eq!(
            parse(r#"{"schema":"ferrous.multiview/1"}"#).issues[0].code,
            "schema"
        );
    }

    #[test]
    fn the_default_document_validates() {
        let r = parse(&default_json());
        assert!(r.issues.is_empty(), "{:?}", r.issues);
    }
}
