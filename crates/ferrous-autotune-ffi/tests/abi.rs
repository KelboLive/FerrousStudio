//! Black-box tests of the exported C ABI. Everything here uses the disabled-config path or
//! rejected configs, so no FFmpeg, encoder or GPU is touched. (A full encode is the `#[ignore]`d
//! test at the bottom.) Worker-state rules, queue overflow and cancellation, which need a job that
//! can be controlled, are unit tests inside `src/`.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ferrous_autotune_ffi::*;

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(p: *mut c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { ferrous_autotune_string_free(p) };
    Some(s)
}

fn last_error() -> String {
    take(ferrous_autotune_last_error()).unwrap_or_default()
}

fn blank() -> FerrousAutotuneEvent {
    FerrousAutotuneEvent {
        struct_size: 0,
        kind: 0,
        done: 0,
        total: 0,
        dropped: 0,
        reserved: 0,
        text: std::ptr::null_mut(),
    }
}

fn start(cfg: &str) -> *mut FerrousAutotune {
    let c = cstr(cfg);
    unsafe { ferrous_autotune_start(c.as_ptr(), None, std::ptr::null_mut()) }
}

fn wait_done(h: *mut FerrousAutotune) {
    let end = Instant::now() + Duration::from_secs(10);
    while unsafe { ferrous_autotune_state(h) } == FERROUS_AUTOTUNE_STATE_RUNNING {
        assert!(Instant::now() < end, "never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn version_and_abi() {
    assert_eq!(ferrous_autotune_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_autotune_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-autotune-ffi "), "{v}");
    assert!(v.contains("ABI 1.0"));
}

#[test]
fn struct_layout_matches_the_header() {
    use std::mem::{align_of, size_of};
    // six u32 then one pointer
    assert_eq!(size_of::<FerrousAutotuneEvent>(), 24 + size_of::<usize>());
    assert_eq!(align_of::<FerrousAutotuneEvent>(), align_of::<usize>());
    assert_eq!(FERROUS_AUTOTUNE_EVENT_QUEUE, 64);
    // The numeric values are the ABI; they must never be renumbered.
    assert_eq!(
        [
            FERROUS_AUTOTUNE_EV_PROBING,
            FERROUS_AUTOTUNE_EV_PREPARING,
            FERROUS_AUTOTUNE_EV_ENCODING,
            FERROUS_AUTOTUNE_EV_MEASURING,
            FERROUS_AUTOTUNE_EV_VERIFYING,
            FERROUS_AUTOTUNE_EV_DONE,
            FERROUS_AUTOTUNE_EV_FAILED,
            FERROUS_AUTOTUNE_EV_CANCELLED
        ],
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert_eq!(
        [
            FERROUS_AUTOTUNE_OK,
            FERROUS_AUTOTUNE_E_INVALID,
            FERROUS_AUTOTUNE_E_STATE,
            FERROUS_AUTOTUNE_E_PANIC
        ],
        [0, -1, -2, -3]
    );
}

#[test]
fn default_config_round_trips_into_start() {
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_autotune_default_config_json(&mut out) },
        FERROUS_AUTOTUNE_OK
    );
    let json = take(out).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["enabled"], true);
    assert_eq!(v["width"], 1920);
    assert_eq!(v["fps"], 60);
    // The default must be accepted by start (validated) -- but not run, so disable it.
    let mut v = v;
    v["enabled"] = false.into();
    let h = start(&v.to_string());
    assert!(!h.is_null(), "{}", last_error());
    unsafe { ferrous_autotune_free(h) };
    assert_eq!(
        unsafe { ferrous_autotune_default_config_json(std::ptr::null_mut()) },
        FERROUS_AUTOTUNE_E_INVALID
    );
}

#[test]
fn disabled_config_finishes_fast_with_the_disabled_result() {
    let t = Instant::now();
    let h = start(r#"{"enabled": false}"#);
    assert!(!h.is_null(), "{}", last_error());
    wait_done(h);
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "disabled must be quick"
    );
    assert_eq!(
        unsafe { ferrous_autotune_state(h) },
        FERROUS_AUTOTUNE_STATE_DONE
    );

    // Exactly one event: DONE carrying the result.
    let mut ev = [blank(), blank(), blank()];
    let n = unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 3) };
    assert_eq!(n, 1);
    assert_eq!(ev[0].kind, FERROUS_AUTOTUNE_EV_DONE);
    assert_eq!(ev[0].dropped, 0);
    assert_eq!(
        ev[0].struct_size as usize,
        std::mem::size_of::<FerrousAutotuneEvent>()
    );
    let from_event = take(ev[0].text).unwrap();

    let v: serde_json::Value = serde_json::from_str(&from_event).unwrap();
    assert_eq!(v["schema"], "ferrous.autotune/1");
    assert_eq!(v["enabled"], false);
    assert!(v["chosen"].is_null());
    assert!(v["candidates"].as_array().unwrap().is_empty());
    assert!(v["notes"][0].as_str().unwrap().contains("disabled"));

    // result_json is non-destructive and equals the event's payload.
    for _ in 0..2 {
        let mut out = std::ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_autotune_result_json(h, &mut out) },
            FERROUS_AUTOTUNE_OK
        );
        assert_eq!(take(out).unwrap(), from_event);
    }
    // Nothing left to poll; cancel after done is harmless; free is safe.
    assert_eq!(
        unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 3) },
        0
    );
    assert_eq!(unsafe { ferrous_autotune_cancel(h) }, FERROUS_AUTOTUNE_OK);
    assert_eq!(
        unsafe { ferrous_autotune_state(h) },
        FERROUS_AUTOTUNE_STATE_DONE
    );
    unsafe { ferrous_autotune_free(h) };
}

static NOTIFIED: AtomicU32 = AtomicU32::new(0);
unsafe extern "C" fn on_notify(user: *mut c_void) {
    assert_eq!(user as usize, 0x5EED);
    NOTIFIED.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn notify_fires_once_for_the_single_disabled_event() {
    NOTIFIED.store(0, Ordering::SeqCst);
    let c = cstr("{\"enabled\":false}");
    let h = unsafe { ferrous_autotune_start(c.as_ptr(), Some(on_notify), 0x5EED as *mut c_void) };
    assert!(!h.is_null());
    wait_done(h);
    unsafe { ferrous_autotune_free(h) };
    assert_eq!(NOTIFIED.load(Ordering::SeqCst), 1);
}

#[test]
fn start_rejects_bad_input_and_says_why() {
    let cases: &[(&str, &str)] = &[
        ("", "empty"),
        ("   ", "empty"),
        ("not json", "invalid config JSON"),
        ("[]", "expected an object"),
        ("42", "expected an object"),
        (r#"{"clip_seconds": 3}"#, "unknown field `clip_seconds`"),
        (r#"{"width": "wide"}"#, "invalid config JSON"),
        (r#"{"width": 100}"#, "320"),
        (r#"{"width": 1921}"#, "even"),
        (r#"{"fps": 0}"#, "frame rate"),
        (r#"{"clip_secs": 0.0}"#, "clip length"),
        (r#"{"time_budget_secs": 1.0}"#, "time budget"),
        (r#"{"presets_per_encoder": 9}"#, "presets_per_encoder"),
    ];
    for (cfg, needle) in cases {
        let h = start(cfg);
        assert!(h.is_null(), "{cfg:?} should be rejected");
        let e = last_error();
        assert!(e.contains(needle), "{cfg:?}: {e}");
    }
    // Null pointer.
    let h = unsafe { ferrous_autotune_start(std::ptr::null(), None, std::ptr::null_mut()) };
    assert!(h.is_null());
    assert!(last_error().contains("null"));
    // Invalid UTF-8.
    let bad = [b'{', 0xFF, b'}', 0];
    let h = unsafe { ferrous_autotune_start(bad.as_ptr().cast(), None, std::ptr::null_mut()) };
    assert!(h.is_null());
    assert!(last_error().contains("UTF-8"));
    // A disabled run is never validated (it never runs).
    let h = start(r#"{"enabled": false, "width": 1}"#);
    assert!(!h.is_null());
    unsafe { ferrous_autotune_free(h) };
}

#[test]
fn last_error_is_cleared_by_the_next_call() {
    assert!(start("nope").is_null());
    assert!(!last_error().is_empty());
    let h = start(r#"{"enabled": false}"#);
    assert!(!h.is_null());
    assert!(take(ferrous_autotune_last_error()).is_none());
    unsafe { ferrous_autotune_free(h) };
}

#[test]
fn null_and_invalid_arguments_fail_cleanly() {
    let null: *mut FerrousAutotune = std::ptr::null_mut();
    let mut ev = [blank()];
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(ferrous_autotune_cancel(null), FERROUS_AUTOTUNE_E_INVALID);
        assert_eq!(ferrous_autotune_state(null), FERROUS_AUTOTUNE_E_INVALID);
        assert_eq!(
            ferrous_autotune_poll_event(null, ev.as_mut_ptr(), 1),
            FERROUS_AUTOTUNE_E_INVALID
        );
        assert_eq!(
            ferrous_autotune_result_json(null, &mut out),
            FERROUS_AUTOTUNE_E_INVALID
        );
        assert!(out.is_null());
        ferrous_autotune_free(null);
        ferrous_autotune_string_free(std::ptr::null_mut());
    }

    let h = start(r#"{"enabled": false}"#);
    assert!(!h.is_null());
    wait_done(h);
    unsafe {
        // Null out pointers.
        assert_eq!(
            ferrous_autotune_poll_event(h, std::ptr::null_mut(), 1),
            FERROUS_AUTOTUNE_E_INVALID
        );
        assert_eq!(
            ferrous_autotune_result_json(h, std::ptr::null_mut()),
            FERROUS_AUTOTUNE_E_INVALID
        );
        // max == 0 reads nothing and loses nothing.
        assert_eq!(ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 0), 0);
        // A too-small struct_size is rejected and loses nothing.
        ev[0].struct_size = 4;
        assert_eq!(
            ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 1),
            FERROUS_AUTOTUNE_E_INVALID
        );
        assert!(last_error().contains("struct_size"));
        // Zero and the exact size are both accepted; the DONE event is still there.
        ev[0].struct_size = std::mem::size_of::<FerrousAutotuneEvent>() as u32;
        assert_eq!(ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 1), 1);
        ferrous_autotune_string_free(ev[0].text);
        ferrous_autotune_free(h);
    }
}

#[test]
fn many_handles_can_run_and_free_independently() {
    let handles: Vec<_> = (0..8).map(|_| start(r#"{"enabled": false}"#)).collect();
    for &h in &handles {
        assert!(!h.is_null());
        wait_done(h);
    }
    // Free in a different order than created, from another thread.
    let addrs: Vec<usize> = handles.iter().rev().map(|&h| h as usize).collect();
    std::thread::spawn(move || {
        for a in addrs {
            unsafe { ferrous_autotune_free(a as *mut FerrousAutotune) };
        }
    })
    .join()
    .unwrap();
}

/// Full encode on this PC: needs FFmpeg and at least one working encoder. Run on a real
/// machine with `cargo test -p ferrous-autotune-ffi -- --ignored --nocapture`.
#[test]
#[ignore = "runs a real short encode; needs FFmpeg"]
fn real_run_on_this_pc() {
    let cfg = r#"{"width":320,"height":180,"fps":30,"clip_secs":0.6,"time_budget_secs":40.0,
        "max_candidates":3,"presets_per_encoder":1,"measure_vmaf":false,"verify_realtime":false}"#;
    let h = start(cfg);
    assert!(!h.is_null(), "{}", last_error());
    let end = Instant::now() + Duration::from_secs(120);
    let mut ev = [blank(), blank(), blank(), blank()];
    let mut finished = false;
    while !finished && Instant::now() < end {
        let n = unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 4) };
        assert!(n >= 0);
        for e in ev.iter_mut().take(n as usize) {
            let kind = e.kind;
            let text = take(e.text);
            e.text = std::ptr::null_mut();
            println!(
                "event {kind} {}/{} {:?}",
                e.done,
                e.total,
                text.as_deref().map(|t| &t[..t.len().min(60)])
            );
            finished |= kind >= FERROUS_AUTOTUNE_EV_DONE;
            if kind == FERROUS_AUTOTUNE_EV_DONE {
                assert!(text.unwrap().contains("ferrous.autotune/1"));
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(finished, "no terminal event");
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_autotune_result_json(h, &mut out) },
        FERROUS_AUTOTUNE_OK
    );
    assert!(take(out).unwrap().contains("\"chosen\""));
    unsafe { ferrous_autotune_free(h) };
}
