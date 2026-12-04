//! The ABI as the shell uses it: a handle, a stream of samples, the incidents each one changed.
//!
//! Every test goes through the exported functions, so the JSON shapes, the codes and the handle
//! plumbing are covered together with the rules.

use std::ffi::{c_char, CStr, CString};

use serde_json::{json, Value};

use crate::*;

// ---- helpers ---------------------------------------------------------------------------------

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    // SAFETY: produced by the library under test.
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_watchdog_string_free(out) };
    s
}

fn last_error() -> String {
    let p = ferrous_watchdog_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// A watchdog behind the C ABI, freed on drop.
struct Wd(*mut FerrousWatchdog);

impl Wd {
    fn new(config: Option<&str>) -> Self {
        let h = match config {
            None => unsafe { ferrous_watchdog_new(std::ptr::null()) },
            Some(t) => unsafe { ferrous_watchdog_new(c(t).as_ptr()) },
        };
        assert!(!h.is_null(), "{}", last_error());
        Wd(h)
    }

    fn push(&self, sample: &Value) -> Value {
        let text = c(&sample.to_string());
        let mut out = std::ptr::null_mut();
        let code = unsafe { ferrous_watchdog_push_json(self.0, text.as_ptr(), &mut out) };
        assert_eq!(code, FERROUS_WATCHDOG_OK, "{}", last_error());
        serde_json::from_str(&take(out)).unwrap()
    }

    fn push_code(&self, text: &str) -> (i32, Option<Value>) {
        let text = c(text);
        let mut out = std::ptr::null_mut();
        let code = unsafe { ferrous_watchdog_push_json(self.0, text.as_ptr(), &mut out) };
        let value = (!out.is_null()).then(|| serde_json::from_str(&take(out)).unwrap());
        (code, value)
    }

    fn active(&self) -> Value {
        let mut out = std::ptr::null_mut();
        let code = unsafe { ferrous_watchdog_active_json(self.0, &mut out) };
        assert_eq!(code, FERROUS_WATCHDOG_OK, "{}", last_error());
        serde_json::from_str(&take(out)).unwrap()
    }

    fn config(&self) -> Value {
        let mut out = std::ptr::null_mut();
        let code = unsafe { ferrous_watchdog_get_config_json(self.0, &mut out) };
        assert_eq!(code, FERROUS_WATCHDOG_OK, "{}", last_error());
        serde_json::from_str(&take(out)).unwrap()
    }

    fn reset(&self) {
        assert_eq!(
            unsafe { ferrous_watchdog_reset(self.0) },
            FERROUS_WATCHDOG_OK,
            "{}",
            last_error()
        );
    }
}

impl Drop for Wd {
    fn drop(&mut self) {
        unsafe { ferrous_watchdog_free(self.0) };
    }
}

/// A running sample with the given clock.
fn run(now: u64) -> Value {
    json!({ "now_ms": now, "output": "running" })
}

fn with(mut v: Value, key: &str, value: Value) -> Value {
    v[key] = value;
    v
}

/// fps and target, the usual bad/good pair.
fn fps(v: Value, fps: f64, target: f64) -> Value {
    with(with(v, "fps", json!(fps)), "target_fps", json!(target))
}

fn bitrate(v: Value, kbps: f64, configured: f64) -> Value {
    with(
        with(v, "bitrate_kbps", json!(kbps)),
        "configured_kbps",
        json!(configured),
    )
}

fn render(v: Value, ms: f64, budget: f64) -> Value {
    with(
        with(v, "render_ms", json!(ms)),
        "frame_budget_ms",
        json!(budget),
    )
}

fn kinds(v: &Value) -> Vec<&str> {
    v["active"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect()
}

fn one(v: &Value) -> &Value {
    let list = v["incidents"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{v}");
    &list[0]
}

// ---- configuration ---------------------------------------------------------------------------

#[test]
fn the_default_document_is_the_schema() {
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_watchdog_config_json(&mut out) },
        FERROUS_WATCHDOG_OK
    );
    let text = take(out);
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["schema"], "ferrous.watchdog/1");
    assert_eq!(doc["fps"]["min_ratio"], 0.9);
    assert_eq!(doc["fps"]["bad_seconds"], 3);
    assert_eq!(doc["bitrate"]["min_ratio"], 0.6);
    assert_eq!(doc["reconnect"]["bad_seconds"], 1);
    assert_eq!(doc["encoder_drops"]["per_minute"], 5);
    assert_eq!(doc["gpu_stalls"]["max"], 0);
    assert_eq!(doc["render_overrun"]["ratio"], 1.0);
    assert_eq!(doc["advice"], true);

    let text = c(&text);
    let mut res = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_watchdog_validate_json(text.as_ptr(), &mut res) },
        FERROUS_WATCHDOG_OK
    );
    let report: Value = serde_json::from_str(&take(res)).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["errors"].as_array().unwrap().len(), 0);
    assert_eq!(report["truncated"], false);
}

#[test]
fn validation_reports_every_path_and_never_fails_the_call() {
    let doc = c(
        r#"{"schema":"ferrous.watchdog/9","fps":{"min_ratio":2,"bad_seconds":0},
            "bitrate":{"good_seconds":601},"reconnect":{"bad_seconds":0},
            "encoder_drops":{"per_minute":-1},"gpu_stalls":{"max":"x"},
            "render_overrun":{"ratio":0},"advice":1,"extra":true}"#,
    );
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_watchdog_validate_json(doc.as_ptr(), &mut out) },
        FERROUS_WATCHDOG_OK
    );
    let report: Value = serde_json::from_str(&take(out)).unwrap();
    assert_eq!(report["ok"], false);
    let paths: Vec<&str> = report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    for want in [
        "schema",
        "fps.min_ratio",
        "fps.bad_seconds",
        "bitrate.good_seconds",
        "reconnect.bad_seconds",
        "encoder_drops.per_minute",
        "gpu_stalls.max",
        "render_overrun.ratio",
        "advice",
        "extra",
    ] {
        assert!(paths.contains(&want), "{want} missing from {paths:?}");
    }

    // A document that is not JSON is a result, not an API error.
    let bad = c("{");
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_watchdog_validate_json(bad.as_ptr(), &mut out) },
        FERROUS_WATCHDOG_OK
    );
    let report: Value = serde_json::from_str(&take(out)).unwrap();
    assert_eq!(report["errors"][0]["code"], "malformed_json");
    assert_eq!(report["errors"][0]["path"], "$");
}

#[test]
fn new_refuses_an_invalid_config_and_null_means_defaults() {
    let bad = c(r#"{"fps":{"min_ratio":2}}"#);
    let h = unsafe { ferrous_watchdog_new(bad.as_ptr()) };
    assert!(h.is_null());
    assert!(last_error().contains("fps.min_ratio"), "{}", last_error());

    let empty = c("{}");
    let h = unsafe { ferrous_watchdog_new(empty.as_ptr()) };
    assert!(!h.is_null());
    unsafe { ferrous_watchdog_free(h) };
}

#[test]
fn the_handle_reports_the_config_it_was_built_with() {
    let wd = Wd::new(Some(
        r#"{"fps":{"min_ratio":0.75,"good_seconds":2},"advice":false}"#,
    ));
    let doc = wd.config();
    assert_eq!(doc["fps"]["min_ratio"], 0.75);
    assert_eq!(doc["fps"]["good_seconds"], 2);
    assert_eq!(doc["fps"]["bad_seconds"], 3);
    assert_eq!(doc["advice"], false);
    assert_eq!(doc["schema"], "ferrous.watchdog/1");
}

// ---- fps / bitrate hysteresis ----------------------------------------------------------------

#[test]
fn three_bad_samples_start_an_incident_and_one_good_keeps_it() {
    let wd = Wd::new(None);
    for t in [1000, 2000] {
        let out = wd.push(&fps(run(t), 30.0, 60.0));
        assert!(out["incidents"].as_array().unwrap().is_empty(), "t={t}");
        assert!(out["active"].as_array().unwrap().is_empty(), "t={t}");
    }

    let out = wd.push(&fps(run(3000), 30.0, 60.0));
    let inc = one(&out);
    assert_eq!(inc["id"], "low_fps");
    assert_eq!(inc["kind"], "low_fps");
    assert_eq!(inc["severity"], "warn");
    assert_eq!(inc["started_ms"], 1000);
    assert_eq!(inc["updated_ms"], 3000);
    assert_eq!(inc["resolved_ms"], Value::Null);
    assert_eq!(inc["evidence"]["fps"], 30.0);
    assert_eq!(inc["evidence"]["target_fps"], 60.0);
    assert_eq!(inc["evidence"]["ratio"], 0.5);
    assert_eq!(inc["evidence"]["threshold"], 0.9);
    assert_eq!(inc["evidence"]["samples"], 3);
    assert!(inc["advice"].as_str().unwrap().contains("frame rate"));
    assert_eq!(kinds(&out), ["low_fps"]);

    // One good sample does not clear it; the incident stays, with its original start.
    let out = wd.push(&fps(run(4000), 60.0, 60.0));
    assert!(out["incidents"].as_array().unwrap().is_empty(), "{out}");
    assert_eq!(kinds(&out), ["low_fps"]);
    assert_eq!(out["active"][0]["started_ms"], 1000);
    assert_eq!(out["active"][0]["updated_ms"], 3000);
}

#[test]
fn five_good_samples_resolve_and_the_boundary_is_exact() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000] {
        wd.push(&fps(run(t), 30.0, 60.0));
    }
    // Good samples 1 to 4: still active.
    for t in [4000, 5000, 6000, 7000] {
        let out = wd.push(&fps(run(t), 60.0, 60.0));
        assert!(out["incidents"].as_array().unwrap().is_empty(), "t={t}");
        assert_eq!(kinds(&out), ["low_fps"], "t={t}");
    }
    // The fifth good sample resolves.
    let out = wd.push(&fps(run(8000), 60.0, 60.0));
    let inc = one(&out);
    assert_eq!(inc["kind"], "low_fps");
    assert_eq!(inc["resolved_ms"], 8000);
    assert_eq!(inc["updated_ms"], 8000);
    assert_eq!(inc["started_ms"], 1000);
    assert!(out["active"].as_array().unwrap().is_empty());
    assert_eq!(out["state"]["started"], 1);
    assert_eq!(out["state"]["resolved"], 1);
}

#[test]
fn a_single_good_sample_does_not_cause_flapping() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000] {
        wd.push(&fps(run(t), 30.0, 60.0));
    }
    // Bad, good, bad, good, bad, good: never five consecutive good samples, so never resolved.
    for (i, fps_value) in [30.0, 60.0, 30.0, 60.0, 30.0, 60.0].iter().enumerate() {
        let out = wd.push(&fps(run(4000 + i as u64 * 1000), *fps_value, 60.0));
        assert!(
            out["incidents"].as_array().unwrap().is_empty(),
            "sample {i}: {out}"
        );
        assert_eq!(kinds(&out), ["low_fps"], "sample {i}");
        assert_eq!(out["state"]["started"], 1);
        assert_eq!(out["state"]["resolved"], 0);
    }
    for t in 10000..10005 {
        wd.push(&fps(run(t), 60.0, 60.0));
    }
    let out = wd.push(&fps(run(10005), 60.0, 60.0));
    assert_eq!(out["state"]["resolved"], 1, "{out}");
    assert!(out["active"].as_array().unwrap().is_empty());
}

#[test]
fn a_ratio_of_exactly_the_threshold_is_good() {
    let wd = Wd::new(None);
    // 54/60 = 0.9 and 3600/6000 = 0.6: at the threshold, not below it.
    for t in [1000, 2000, 3000, 4000] {
        let out = wd.push(&bitrate(fps(run(t), 54.0, 60.0), 3600.0, 6000.0));
        assert!(out["active"].as_array().unwrap().is_empty(), "t={t}: {out}");
    }
}

#[test]
fn severity_escalates_without_restarting_the_incident() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000] {
        wd.push(&fps(run(t), 40.0, 60.0)); // ratio 0.667: warn
    }
    assert_eq!(wd.active()["active"][0]["severity"], "warn");

    let out = wd.push(&fps(run(4000), 20.0, 60.0)); // ratio 0.333: error
    let inc = one(&out);
    assert_eq!(inc["severity"], "error");
    assert_eq!(inc["started_ms"], 1000);
    assert_eq!(inc["updated_ms"], 4000);
    assert_eq!(inc["resolved_ms"], Value::Null);
    assert_eq!(out["state"]["started"], 1);
    assert_eq!(kinds(&out), ["low_fps"]);
}

#[test]
fn bitrate_is_its_own_incident() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000] {
        let out = wd.push(&bitrate(run(t), 1000.0, 6000.0));
        assert_eq!(out["state"]["started"], if t == 3000 { 1 } else { 0 });
    }
    let active = wd.active();
    assert_eq!(kinds(&active), ["low_bitrate"]);
    assert_eq!(active["active"][0]["evidence"]["ratio"], 0.1667);
}

// ---- reconnecting ----------------------------------------------------------------------------

#[test]
fn reconnect_starts_after_one_bad_sample_and_resolves_after_five_good() {
    let wd = Wd::new(None);
    let out = wd.push(&with(
        fps(run(1000), 0.0, 60.0),
        "reconnecting",
        json!(true),
    ));
    assert_eq!(one(&out)["kind"], "reconnecting");
    assert_eq!(one(&out)["severity"], "warn");
    assert_eq!(one(&out)["started_ms"], 1000);

    // While reconnecting, fps 0 is not a low_fps incident.
    let out = wd.push(&with(
        fps(run(2000), 0.0, 60.0),
        "reconnecting",
        json!(true),
    ));
    assert_eq!(kinds(&out), ["reconnecting"]);

    for t in [3000, 4000, 5000, 6000] {
        let out = wd.push(&with(fps(run(t), 60.0, 60.0), "reconnecting", json!(false)));
        assert!(out["incidents"].as_array().unwrap().is_empty(), "t={t}");
        assert_eq!(kinds(&out), ["reconnecting"], "t={t}");
    }
    let out = wd.push(&with(
        fps(run(7000), 60.0, 60.0),
        "reconnecting",
        json!(false),
    ));
    assert_eq!(one(&out)["resolved_ms"], 7000);
    assert!(out["active"].as_array().unwrap().is_empty());
    assert!(kinds(&out).is_empty());
}

// ---- counter deltas --------------------------------------------------------------------------

#[test]
fn encoder_drops_use_the_delta_and_a_per_minute_rate() {
    let wd = Wd::new(None);
    // First sample sets the baseline: the 100 drops before it are not charged to this run.
    wd.push(&with(run(1000), "encoder_drops", json!(100)));
    wd.push(&with(run(2000), "encoder_drops", json!(100)));

    let out = wd.push(&with(run(3000), "encoder_drops", json!(101)));
    let inc = one(&out);
    assert_eq!(inc["kind"], "encoder_drops");
    assert_eq!(inc["severity"], "error");
    assert_eq!(inc["evidence"]["drops"], 1);
    assert_eq!(inc["evidence"]["rate_per_min"], 60.0);
    assert_eq!(inc["evidence"]["allowed_per_min"], 5);
    assert_eq!(inc["evidence"]["total"], 101);

    let out = wd.push(&with(run(4000), "encoder_drops", json!(102)));
    assert!(out["incidents"].as_array().unwrap().is_empty(), "{out}");
    assert_eq!(kinds(&out), ["encoder_drops"]);

    // No drop in the next second: resolved (counters do not need five good seconds).
    let out = wd.push(&with(run(5000), "encoder_drops", json!(102)));
    assert_eq!(one(&out)["resolved_ms"], 5000);
    assert!(out["active"].as_array().unwrap().is_empty());
}

#[test]
fn a_total_that_resets_is_a_reset_not_a_burst() {
    let wd = Wd::new(None);
    wd.push(&with(run(1000), "encoder_drops", json!(5000)));
    wd.push(&with(run(2000), "encoder_drops", json!(5000)));
    let out = wd.push(&with(run(3000), "encoder_drops", json!(5001)));
    assert_eq!(kinds(&out), ["encoder_drops"]);

    // The encoder restarted and the total went back to 0: delta 0, so the incident resolves.
    let out = wd.push(&with(run(4000), "encoder_drops", json!(0)));
    assert_eq!(one(&out)["resolved_ms"], 4000, "{out}");
    assert!(out["active"].as_array().unwrap().is_empty());
    assert_eq!(out["warnings"]["out_of_order"], 0);

    // The new baseline is 0, and one drop over one second is over the limit again.
    let out = wd.push(&with(run(5000), "encoder_drops", json!(2)));
    assert_eq!(one(&out)["kind"], "encoder_drops");
    assert_eq!(one(&out)["evidence"]["drops"], 2);
}

#[test]
fn the_rate_uses_the_sample_interval() {
    let wd = Wd::new(None);
    wd.push(&with(run(0), "encoder_drops", json!(0)));
    // Five drops over a minute is exactly the limit: not bad.
    let out = wd.push(&with(run(60_000), "encoder_drops", json!(5)));
    assert!(out["active"].as_array().unwrap().is_empty(), "{out}");
    // Six over the next minute is over it.
    let out = wd.push(&with(run(120_000), "encoder_drops", json!(11)));
    assert_eq!(one(&out)["kind"], "encoder_drops");
    assert_eq!(one(&out)["evidence"]["rate_per_min"], 6.0);
}

#[test]
fn gpu_stalls_use_deltas_and_the_allowed_maximum() {
    let wd = Wd::new(None);
    wd.push(&with(run(1000), "gpu_stalls", json!(0)));
    let out = wd.push(&with(run(2000), "gpu_stalls", json!(1)));
    let inc = one(&out);
    assert_eq!(inc["kind"], "gpu_stalls");
    assert_eq!(inc["severity"], "error");
    assert_eq!(inc["evidence"]["stalls"], 1);
    assert_eq!(inc["evidence"]["allowed"], 0);

    // The total did not move: no stall in this second, so it resolves.
    let out = wd.push(&with(run(3000), "gpu_stalls", json!(1)));
    assert_eq!(one(&out)["resolved_ms"], 3000);
}

// ---- ordering --------------------------------------------------------------------------------

#[test]
fn out_of_order_and_duplicate_samples_are_ignored_with_warnings() {
    let wd = Wd::new(None);
    wd.push(&fps(run(5000), 60.0, 60.0));

    let out = wd.push(&fps(run(4000), 30.0, 60.0));
    assert_eq!(out["ignored"], true);
    assert_eq!(out["warnings"]["out_of_order"], 1);
    assert!(out["incidents"].as_array().unwrap().is_empty());
    assert_eq!(out["state"]["samples"], 1);

    let out = wd.push(&fps(run(5000), 30.0, 60.0));
    assert_eq!(out["ignored"], true);
    assert_eq!(out["warnings"]["duplicate"], 1);
    assert_eq!(out["warnings"]["out_of_order"], 1);
    assert_eq!(out["state"]["samples"], 1);

    // Ignored samples did not advance the bad streak: the first accepted bad sample is number 1.
    let out = wd.push(&fps(run(6000), 30.0, 60.0));
    assert_eq!(out["ignored"], false);
    assert_eq!(out["state"]["samples"], 2);
    assert!(out["active"].as_array().unwrap().is_empty());
}

// ---- output lifecycle ------------------------------------------------------------------------

#[test]
fn idle_resolves_every_active_incident() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000] {
        wd.push(&bitrate(fps(run(t), 30.0, 60.0), 1000.0, 6000.0));
    }
    assert_eq!(kinds(&wd.active()), ["low_fps", "low_bitrate"]);

    let out = wd.push(&json!({ "now_ms": 4000, "output": "idle" }));
    let resolved: Vec<&str> = out["incidents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(resolved, ["low_fps", "low_bitrate"]);
    for inc in out["incidents"].as_array().unwrap() {
        assert_eq!(inc["resolved_ms"], 4000);
    }
    assert!(out["active"].as_array().unwrap().is_empty());

    // Nothing left to resolve.
    let out = wd.push(&json!({ "now_ms": 5000, "output": "stopping" }));
    assert!(out["incidents"].as_array().unwrap().is_empty());
}

#[test]
fn starting_is_quiet_and_counts_as_a_fresh_baseline() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000, 4000] {
        let out = wd.push(&with(
            fps(json!({ "now_ms": t, "output": "starting" }), 0.0, 60.0),
            "encoder_drops",
            json!(50),
        ));
        assert!(out["active"].as_array().unwrap().is_empty(), "t={t}: {out}");
    }
    // The first running sample has a fresh baseline, so the warm-up drops are not a burst.
    let out = wd.push(&with(
        fps(run(5000), 60.0, 60.0),
        "encoder_drops",
        json!(50),
    ));
    assert!(out["active"].as_array().unwrap().is_empty(), "{out}");
}

// ---- advice and determinism ------------------------------------------------------------------

#[test]
fn advice_is_null_only_when_it_is_switched_off() {
    let off = Wd::new(Some(r#"{"advice":false}"#));
    for t in [1000, 2000, 3000] {
        off.push(&fps(run(t), 30.0, 60.0));
    }
    let inc = &off.active()["active"][0];
    assert_eq!(inc["advice"], Value::Null);
    assert_eq!(inc["evidence"]["fps"], 30.0);

    let on = Wd::new(None);
    for t in [1000, 2000, 3000] {
        on.push(&fps(run(t), 30.0, 60.0));
    }
    let advice = on.active()["active"][0]["advice"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(advice.contains("Lower the output resolution"), "{advice}");

    // Advice never changes what is detected.
    assert_eq!(
        off.active()["active"][0]["kind"],
        on.active()["active"][0]["kind"]
    );
}

#[test]
fn replaying_the_same_series_gives_the_same_bytes() {
    let series = [
        bitrate(fps(run(1000), 60.0, 60.0), 6000.0, 6000.0),
        with(run(2000), "encoder_drops", json!(10)),
        bitrate(fps(run(3000), 50.0, 60.0), 3000.0, 6000.0),
        with(run(4000), "encoder_drops", json!(12)),
        with(
            with(fps(run(5000), 20.0, 60.0), "gpu_stalls", json!(1)),
            "reconnecting",
            json!(false),
        ),
        render(run(6000), 40.0, 16.0),
        with(run(7000), "encoder_drops", json!(12)),
        with(run(8000), "gpu_stalls", json!(1)),
        json!({ "now_ms": 9000, "output": "idle" }),
        json!({ "now_ms": 8000, "output": "idle" }),
        json!({ "now_ms": 9500, "output": "stopping" }),
    ];
    let a = Wd::new(None);
    let b = Wd::new(None);
    for (i, sample) in series.iter().enumerate() {
        let text = sample.to_string();
        let (ca, va) = a.push_code(&text);
        let (cb, vb) = b.push_code(&text);
        assert_eq!(ca, cb);
        assert_eq!(va, vb, "push {i}");
        assert_eq!(va.unwrap().to_string(), vb.unwrap().to_string(), "push {i}");
    }
    assert_eq!(a.active().to_string(), b.active().to_string());
    assert_eq!(a.config().to_string(), b.config().to_string());
}

// ---- robustness ------------------------------------------------------------------------------

#[test]
fn oversized_and_malformed_samples_are_refused() {
    let wd = Wd::new(None);

    let huge = format!(
        "{}{}",
        r#"{"now_ms":1,"output":"running"}"#,
        " ".repeat(20_000)
    );
    let (code, out) = wd.push_code(&huge);
    assert_eq!(code, FERROUS_WATCHDOG_E_TOO_LARGE);
    assert!(out.is_none());

    for (text, field) in [
        ("{", "not valid JSON"),
        ("[]", "object"),
        (r#"{"now_ms":1}"#, "output"),
        (r#"{"output":"running"}"#, "now_ms"),
        (r#"{"now_ms":1,"output":"running","bogus":1}"#, "bogus"),
        (r#"{"now_ms":1,"output":"running","fps":-1}"#, "fps"),
    ] {
        let (code, out) = wd.push_code(text);
        assert_eq!(code, FERROUS_WATCHDOG_E_MALFORMED, "{text}");
        assert!(out.is_none(), "{text}");
        assert!(last_error().contains(field), "{text}: {}", last_error());
    }
    // A refused sample changed nothing.
    assert_eq!(wd.active()["state"]["samples"], 0);
}

#[test]
fn null_arguments_are_refused_without_crashing() {
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_watchdog_config_json(std::ptr::null_mut()) },
        FERROUS_WATCHDOG_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_watchdog_validate_json(std::ptr::null(), &mut out) },
        FERROUS_WATCHDOG_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_watchdog_push_json(std::ptr::null(), std::ptr::null(), &mut out) },
        FERROUS_WATCHDOG_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_watchdog_active_json(std::ptr::null(), &mut out) },
        FERROUS_WATCHDOG_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_watchdog_get_config_json(std::ptr::null(), &mut out) },
        FERROUS_WATCHDOG_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_watchdog_reset(std::ptr::null()) },
        FERROUS_WATCHDOG_E_INVALID
    );

    let wd = Wd::new(None);
    let sample = c(r#"{"now_ms":1,"output":"running"}"#);
    assert_eq!(
        unsafe { ferrous_watchdog_push_json(wd.0, std::ptr::null(), &mut out) },
        FERROUS_WATCHDOG_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_watchdog_push_json(wd.0, sample.as_ptr(), std::ptr::null_mut()) },
        FERROUS_WATCHDOG_E_INVALID
    );

    unsafe { ferrous_watchdog_free(std::ptr::null_mut()) };
    unsafe { ferrous_watchdog_string_free(std::ptr::null_mut()) };
}

#[test]
fn reset_clears_state_and_keeps_the_config() {
    let wd = Wd::new(Some(r#"{"fps":{"min_ratio":0.75}}"#));
    for t in [1000, 2000, 3000] {
        wd.push(&fps(run(t), 30.0, 60.0));
    }
    assert_eq!(kinds(&wd.active()), ["low_fps"]);

    wd.reset();
    let out = wd.active();
    assert!(out["active"].as_array().unwrap().is_empty());
    assert_eq!(out["state"]["samples"], 0);
    assert_eq!(out["state"]["started"], 0);
    assert_eq!(out["warnings"]["out_of_order"], 0);
    assert_eq!(wd.config()["fps"]["min_ratio"], 0.75);
}

#[test]
fn active_json_is_non_destructive() {
    let wd = Wd::new(None);
    for t in [1000, 2000, 3000] {
        wd.push(&fps(run(t), 30.0, 60.0));
    }
    let first = wd.active().to_string();
    let second = wd.active().to_string();
    assert_eq!(first, second);
    assert!(first.contains(r#""id":"low_fps""#));

    // Reading does not advance the streaks either.
    let out = wd.push(&fps(run(4000), 60.0, 60.0));
    assert_eq!(kinds(&out), ["low_fps"]);
}

// ---- render overrun --------------------------------------------------------------------------

#[test]
fn render_overrun_is_strictly_above_the_ratio() {
    let wd = Wd::new(Some(
        r#"{"render_overrun":{"ratio":1.0,"bad_seconds":2,"good_seconds":2}}"#,
    ));
    // Exactly on budget is fine.
    let out = wd.push(&render(run(1000), 16.0, 16.0));
    assert!(out["active"].as_array().unwrap().is_empty());

    // One over budget is not enough.
    let out = wd.push(&render(run(2000), 17.0, 16.0));
    assert!(out["incidents"].as_array().unwrap().is_empty(), "{out}");
    let out = wd.push(&render(run(3000), 20.0, 16.0));
    let inc = one(&out);
    assert_eq!(inc["kind"], "render_overrun");
    assert_eq!(inc["severity"], "warn");
    assert_eq!(inc["evidence"]["ratio"], 1.25);
    assert_eq!(inc["started_ms"], 2000);

    let out = wd.push(&render(run(4000), 8.0, 16.0));
    assert!(out["incidents"].as_array().unwrap().is_empty(), "{out}");
    assert_eq!(kinds(&out), ["render_overrun"]);
    let out = wd.push(&render(run(5000), 8.0, 16.0));
    assert_eq!(one(&out)["resolved_ms"], 5000);
}

#[test]
fn abi_and_version_are_the_expected_generation() {
    assert_eq!(ferrous_watchdog_abi_version(), FERROUS_WATCHDOG_ABI_VERSION);
    assert_eq!(FERROUS_WATCHDOG_ABI_VERSION, 0x0001_0000);
    let v = ferrous_watchdog_version_string();
    assert!(!v.is_null());
    let text = unsafe { CStr::from_ptr(v) }.to_str().unwrap();
    assert!(text.starts_with("ferrous-watchdog-ffi "), "{text}");
}
