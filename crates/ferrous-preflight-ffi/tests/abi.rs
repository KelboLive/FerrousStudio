//! End-to-end tests through the C ABI. No internet is needed: FFmpeg is a shim, the ingest server is
//! a local listener, and the disk checks run in a temp directory.

mod common;

use std::ffi::{c_char, c_void, CStr, CString};
use std::net::TcpListener;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use common::{make_shim, temp_dir, Shim};
use ferrous_preflight_ffi::*;
use serde_json::{json, Value};

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    let p = ferrous_preflight_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

#[derive(Debug, Clone)]
struct Ev {
    seq: u64,
    kind: i32,
    status: i32,
    id: String,
    message: String,
}

fn text(a: &[c_char]) -> String {
    unsafe { CStr::from_ptr(a.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn blank() -> FerrousPreflightEvent {
    FerrousPreflightEvent {
        struct_size: std::mem::size_of::<FerrousPreflightEvent>() as u32,
        kind: 0,
        status: 0,
        reserved: 0,
        seq: 0,
        id: [0; 32],
        message: [0; 256],
    }
}

fn poll(h: *mut FerrousPreflight, dropped: &mut u64) -> Vec<Ev> {
    let mut buf = [blank(); 8];
    let n = unsafe { ferrous_preflight_poll_event(h, buf.as_mut_ptr(), 8, dropped) };
    assert!(n >= 0, "poll failed: {}", last_error());
    buf[..n as usize]
        .iter()
        .map(|e| Ev {
            seq: e.seq,
            kind: e.kind,
            status: e.status,
            id: text(&e.id),
            message: text(&e.message),
        })
        .collect()
}

fn start(cfg: &Value) -> *mut FerrousPreflight {
    let c = cs(&cfg.to_string());
    let h = unsafe { ferrous_preflight_start(c.as_ptr(), None, ptr::null_mut()) };
    assert!(!h.is_null(), "start failed: {}", last_error());
    h
}

fn terminal(k: i32) -> bool {
    matches!(
        k,
        FERROUS_PREFLIGHT_EVENT_DONE
            | FERROUS_PREFLIGHT_EVENT_FAILED
            | FERROUS_PREFLIGHT_EVENT_CANCELLED
    )
}

fn drain_until_terminal(h: *mut FerrousPreflight, limit: Duration) -> Vec<Ev> {
    let t = Instant::now();
    let mut all = Vec::new();
    let mut d = 0;
    loop {
        let got = poll(h, &mut d);
        let done = got.iter().any(|e| terminal(e.kind));
        all.extend(got);
        if done {
            return all;
        }
        assert!(
            t.elapsed() < limit,
            "no terminal event in {limit:?}: {all:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn result(h: *mut FerrousPreflight) -> Value {
    let mut out: *mut c_char = ptr::null_mut();
    let rc = unsafe { ferrous_preflight_result_json(h, &mut out) };
    assert_eq!(rc, FERROUS_PREFLIGHT_OK, "{}", last_error());
    let t = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_preflight_string_free(out) };
    serde_json::from_str(&t).unwrap()
}

/// Runs a config to the end and returns events, the parsed result and its raw text.
fn run(cfg: Value) -> (Vec<Ev>, Value) {
    let h = start(&cfg);
    let ev = drain_until_terminal(h, Duration::from_secs(20));
    let res = result(h);
    unsafe { ferrous_preflight_free(h) };
    (ev, res)
}

fn check<'a>(res: &'a Value, id: &str) -> &'a Value {
    res["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no check {id} in {res}"))
}

fn shim_path(kind: Shim, tag: &str) -> String {
    make_shim(&temp_dir(tag), kind)
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------- preamble and arguments

#[test]
fn version_and_error_semantics() {
    assert_eq!(ferrous_preflight_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_preflight_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-preflight-ffi"));
    unsafe { ferrous_preflight_string_free(ptr::null_mut()) };
    // failure sets it, success does not clear it, other threads start clean
    let c = cs("{\"video\":{\"fps\":0}}");
    assert!(unsafe { ferrous_preflight_start(c.as_ptr(), None, ptr::null_mut()) }.is_null());
    let msg = last_error();
    assert!(msg.contains("video.fps"), "{msg}");
    let (_, _) = run(json!({"checks": ["obs_host"]}));
    assert_eq!(last_error(), msg);
    assert!(
        std::thread::spawn(|| ferrous_preflight_last_error().is_null())
            .join()
            .unwrap()
    );
}

#[test]
fn null_empty_and_bad_arguments() {
    unsafe {
        let none = ferrous_preflight_start(ptr::null(), None, ptr::null_mut());
        assert!(none.is_null());
        let empty = cs("");
        assert!(ferrous_preflight_start(empty.as_ptr(), None, ptr::null_mut()).is_null());
        assert!(last_error().contains("empty"));
        let bad = [0xffu8, 0xfe, 0];
        assert!(
            ferrous_preflight_start(bad.as_ptr() as *const c_char, None, ptr::null_mut()).is_null()
        );
        for doc in [
            "not json",
            "[1]",
            "null",
            r#"{"nope":1}"#,
            r#"{"ffmpeg_path":5}"#,
            r#"{"encoder":{"bitrate_kbps":1}}"#,
            r#"{"checks":["x"]}"#,
        ] {
            let c = cs(doc);
            assert!(
                ferrous_preflight_start(c.as_ptr(), None, ptr::null_mut()).is_null(),
                "{doc}"
            );
        }
        // a config over 64 KiB
        let big = cs(&format!("{{\"server\":\"{}\"}}", "a".repeat(70_000)));
        assert!(ferrous_preflight_start(big.as_ptr(), None, ptr::null_mut()).is_null());
        assert!(last_error().contains("larger"));

        // null and garbage handles
        let mut out: *mut c_char = ptr::null_mut();
        let mut ev = [blank()];
        let mut d = 0u64;
        assert_eq!(
            ferrous_preflight_cancel(ptr::null_mut()),
            FERROUS_PREFLIGHT_E_INVALID
        );
        assert_eq!(
            ferrous_preflight_result_json(ptr::null_mut(), &mut out),
            FERROUS_PREFLIGHT_E_INVALID
        );
        assert_eq!(
            ferrous_preflight_poll_event(ptr::null_mut(), ev.as_mut_ptr(), 1, &mut d),
            FERROUS_PREFLIGHT_E_INVALID
        );
        let garbage = 0x1234usize as *mut FerrousPreflight;
        assert_eq!(
            ferrous_preflight_cancel(garbage),
            FERROUS_PREFLIGHT_E_INVALID
        );
        ferrous_preflight_free(garbage);
        ferrous_preflight_free(ptr::null_mut());
    }
}

#[test]
fn poll_argument_checks_and_double_free() {
    let h = start(&json!({"checks": ["obs_host"]}));
    let mut ev = [blank()];
    let mut d = 0u64;
    unsafe {
        assert_eq!(
            ferrous_preflight_poll_event(h, ptr::null_mut(), 1, &mut d),
            FERROUS_PREFLIGHT_E_INVALID
        );
        assert_eq!(
            ferrous_preflight_poll_event(h, ev.as_mut_ptr(), 0, &mut d),
            FERROUS_PREFLIGHT_E_INVALID
        );
        assert_eq!(
            ferrous_preflight_poll_event(h, ev.as_mut_ptr(), 65, &mut d),
            FERROUS_PREFLIGHT_E_INVALID
        );
        ev[0].struct_size = 7;
        assert_eq!(
            ferrous_preflight_poll_event(h, ev.as_mut_ptr(), 1, &mut d),
            FERROUS_PREFLIGHT_E_INVALID
        );
        assert!(last_error().contains("struct_size"));
        // struct_size 0 and a NULL dropped pointer are accepted
        ev[0].struct_size = 0;
        assert!(ferrous_preflight_poll_event(h, ev.as_mut_ptr(), 1, ptr::null_mut()) >= 0);
        // result_json with a NULL out
        drain_until_terminal(h, Duration::from_secs(10));
        assert_eq!(
            ferrous_preflight_result_json(h, ptr::null_mut()),
            FERROUS_PREFLIGHT_E_INVALID
        );
        // free twice
        ferrous_preflight_free(h);
        ferrous_preflight_free(h);
        assert_eq!(ferrous_preflight_cancel(h), FERROUS_PREFLIGHT_E_INVALID);
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_preflight_result_json(h, &mut out),
            FERROUS_PREFLIGHT_E_INVALID
        );
    }
}

// ---------------------------------------------------------------- events and result state

#[test]
fn events_are_ordered_and_the_result_matches() {
    let ff = shim_path(Shim::Full, "ordered");
    let (ev, res) = run(json!({"ffmpeg_path": ff, "checks": ["ffmpeg", "encoders", "obs_host"]}));
    assert_eq!(ev[0].kind, FERROUS_PREFLIGHT_EVENT_STARTED);
    assert_eq!(ev.last().unwrap().kind, FERROUS_PREFLIGHT_EVENT_DONE);
    let seqs: Vec<u64> = ev.iter().map(|e| e.seq).collect();
    assert_eq!(
        seqs,
        (1..=5).collect::<Vec<u64>>(),
        "STARTED, three CHECK, DONE in order"
    );
    let mut ids: Vec<&str> = ev
        .iter()
        .filter(|e| e.kind == FERROUS_PREFLIGHT_EVENT_CHECK)
        .map(|e| e.id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["encoders", "ffmpeg", "obs_host"]);
    for e in ev
        .iter()
        .filter(|e| e.kind == FERROUS_PREFLIGHT_EVENT_CHECK)
    {
        let c = check(&res, &e.id);
        let want = match c["status"].as_str().unwrap() {
            "ok" => 0,
            "warn" => 1,
            _ => 2,
        };
        assert_eq!(e.status, want, "{}", e.id);
        assert!(!e.message.is_empty());
    }
    // the result lists checks in canonical order, not completion order
    let order: Vec<&str> = res["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["ffmpeg", "encoders", "obs_host"]);
    assert_eq!(res["schema"], "ferrous.preflight/1");
    assert_eq!(
        res["summary"]["ok"].as_u64().unwrap()
            + res["summary"]["warn"].as_u64().unwrap()
            + res["summary"]["fail"].as_u64().unwrap(),
        3
    );
    assert_eq!(
        ev.last().unwrap().status,
        if res["worst"] == "warn" { 1 } else { 0 }
    );
    for c in res["checks"].as_array().unwrap() {
        for k in [
            "id",
            "label",
            "status",
            "detail",
            "fix",
            "fix_action",
            "data",
        ] {
            assert!(c.get(k).is_some(), "{} lacks {k}", c["id"]);
        }
    }
}

#[test]
fn result_json_rules_and_free_after_done() {
    let h = start(&json!({"checks": ["obs_host"]}));
    // before done (or right after start) it is E_STATE or a result, never garbage
    let mut out: *mut c_char = ptr::null_mut();
    let rc = unsafe { ferrous_preflight_result_json(h, &mut out) };
    if rc != FERROUS_PREFLIGHT_OK {
        assert_eq!(rc, FERROUS_PREFLIGHT_E_STATE);
        assert!(out.is_null());
        assert!(last_error().contains("not finished"));
    } else {
        unsafe { ferrous_preflight_string_free(out) };
    }
    drain_until_terminal(h, Duration::from_secs(10));
    let a = result(h);
    let b = result(h);
    assert_eq!(a, b, "non-destructive");
    // cancel after done changes nothing
    assert_eq!(unsafe { ferrous_preflight_cancel(h) }, FERROUS_PREFLIGHT_OK);
    assert_eq!(result(h), a);
    let mut d = 0;
    assert!(poll(h, &mut d).is_empty(), "no CANCELLED after DONE");
    unsafe { ferrous_preflight_free(h) };
}

#[test]
fn cancel_mid_run_kills_the_command_and_ends_cleanly() {
    let ff = shim_path(Shim::Hang, "cancel");
    let h = start(&json!({"ffmpeg_path": ff, "checks": ["ffmpeg", "encoders"]}));
    let mut d = 0;
    let t = Instant::now();
    let mut seen = Vec::new();
    while seen.is_empty() {
        seen = poll(h, &mut d);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen[0].kind, FERROUS_PREFLIGHT_EVENT_STARTED);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(unsafe { ferrous_preflight_cancel(h) }, FERROUS_PREFLIGHT_OK);
    let rest = drain_until_terminal(h, Duration::from_secs(4));
    assert_eq!(rest.last().unwrap().kind, FERROUS_PREFLIGHT_EVENT_CANCELLED);
    assert!(
        t.elapsed() < Duration::from_secs(4),
        "cancel must not wait for the 5 s timeout"
    );
    let mut out: *mut c_char = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_preflight_result_json(h, &mut out) },
        FERROUS_PREFLIGHT_E_STATE
    );
    assert!(last_error().contains("cancelled"));
    unsafe { ferrous_preflight_free(h) };
}

#[test]
fn free_while_running_is_bounded() {
    let ff = shim_path(Shim::Hang, "freerun");
    let h = start(&json!({"ffmpeg_path": ff, "checks": ["ffmpeg", "encoders"]}));
    std::thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    unsafe { ferrous_preflight_free(h) };
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    assert_eq!(
        unsafe { ferrous_preflight_cancel(h) },
        FERROUS_PREFLIGHT_E_INVALID
    );
}

static WAKES: AtomicUsize = AtomicUsize::new(0);
unsafe extern "C" fn wake(user: *mut c_void) {
    assert_eq!(user as usize, 0xABCD);
    WAKES.fetch_add(1, SeqCst);
}

#[test]
fn notify_runs_per_event_and_never_after_free() {
    WAKES.store(0, SeqCst);
    let c = cs(&json!({"checks": ["obs_host"]}).to_string());
    let h = unsafe { ferrous_preflight_start(c.as_ptr(), Some(wake), 0xABCD as *mut c_void) };
    assert!(!h.is_null());
    let ev = drain_until_terminal(h, Duration::from_secs(10));
    unsafe { ferrous_preflight_free(h) };
    let after = WAKES.load(SeqCst);
    assert!(after >= ev.len(), "{after} wakes for {} events", ev.len());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(WAKES.load(SeqCst), after);
}

// ---------------------------------------------------------------- ffmpeg and encoders

#[test]
fn good_ffmpeg_passes_with_version_and_nvenc() {
    let ff = shim_path(Shim::Full, "good");
    let (_, res) = run(json!({"ffmpeg_path": ff, "checks": ["ffmpeg", "encoders"]}));
    assert_eq!(res["ok"], true);
    let f = check(&res, "ffmpeg");
    assert_eq!(f["status"], "ok");
    assert_eq!(f["data"]["version"], "6.1.1-test");
    assert_eq!(f["data"]["source"], "setting");
    assert!(f["fix"].is_null());
    let e = check(&res, "encoders");
    assert_eq!(e["status"], "ok");
    for k in ["libx264", "aac", "h264_nvenc", "hevc_nvenc", "av1_nvenc"] {
        assert_eq!(e["data"]["encoders"][k], true, "{k}");
    }
}

#[test]
fn missing_nvenc_is_a_warning_not_a_failure() {
    let ff = shim_path(Shim::NoNvenc, "nonv");
    let (_, res) = run(json!({"ffmpeg_path": ff, "checks": ["encoders"]}));
    let e = check(&res, "encoders");
    assert_eq!(e["status"], "warn");
    assert_eq!(e["data"]["encoders"]["h264_nvenc"], false);
    assert_eq!(res["ok"], true);
    assert!(e["fix"].is_string());
}

#[test]
fn missing_x264_fails() {
    let ff = shim_path(Shim::NoX264, "nox264");
    let (_, res) = run(json!({"ffmpeg_path": ff, "checks": ["encoders"]}));
    let e = check(&res, "encoders");
    assert_eq!(e["status"], "fail");
    assert!(e["detail"].as_str().unwrap().contains("libx264"));
    assert_eq!(res["ok"], false);
    assert_eq!(e["fix_action"]["action"], "browse_file");
}

#[test]
fn a_hung_ffmpeg_is_killed_at_the_timeout() {
    let ff = shim_path(Shim::Hang, "hang");
    let t = Instant::now();
    let (_, res) = run(json!({"ffmpeg_path": ff, "checks": ["ffmpeg", "encoders"]}));
    let el = t.elapsed();
    assert!(
        el >= Duration::from_secs(4) && el < Duration::from_secs(9),
        "{el:?}"
    );
    for id in ["ffmpeg", "encoders"] {
        let c = check(&res, id);
        assert_eq!(c["status"], "fail", "{id}");
        assert!(c["detail"].as_str().unwrap().contains("did not answer"));
    }
    assert_eq!(res["ok"], false);
}

#[test]
fn a_failing_ffmpeg_reports_its_exit_code() {
    let ff = shim_path(Shim::Exit(3), "exit3");
    let (_, res) = run(json!({"ffmpeg_path": ff, "checks": ["ffmpeg", "encoders"]}));
    let f = check(&res, "ffmpeg");
    assert_eq!(f["status"], "fail");
    let d = f["detail"].as_str().unwrap();
    assert!(d.contains("exit code 3") && d.contains("boom"), "{d}");
    assert_eq!(check(&res, "encoders")["status"], "fail");
}

#[test]
fn something_that_is_not_ffmpeg_is_flagged() {
    let ff = shim_path(Shim::Junk, "junk");
    let (_, res) = run(json!({"ffmpeg_path": ff, "checks": ["ffmpeg"]}));
    let f = check(&res, "ffmpeg");
    assert_eq!(f["status"], "warn");
    assert!(f["data"]["version"].is_null());
}

#[test]
fn a_file_that_cannot_run_fails_with_the_os_reason() {
    let d = temp_dir("norun");
    let p = d.join("ffmpeg-fake");
    std::fs::write(&p, "not a program").unwrap();
    let (_, res) = run(json!({"ffmpeg_path": p.to_string_lossy(), "checks": ["ffmpeg"]}));
    assert_eq!(check(&res, "ffmpeg")["status"], "fail");
    assert!(check(&res, "ffmpeg")["detail"]
        .as_str()
        .unwrap()
        .contains("could not be started"));
}

// ---------------------------------------------------------------- ingest

fn ingest(server: &str) -> Value {
    let (_, res) = run(json!({"server": server, "checks": ["ingest"]}));
    check(&res, "ingest").clone()
}

#[test]
fn reachable_server_passes_and_the_key_stays_out() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let url = format!("rtmp://user:hunter2@127.0.0.1:{port}/live/live_SECRETKEY_0123?token=ABCDEF");
    let (ev, res) = run(json!({"server": url, "checks": ["ingest"]}));
    let c = check(&res, "ingest");
    assert_eq!(c["status"], "ok", "{c}");
    assert_eq!(c["data"]["verified"], "tcp");
    assert_eq!(c["data"]["host"], "127.0.0.1");
    assert_eq!(c["data"]["port"], port);
    let all = format!("{res} {ev:?}");
    for secret in ["SECRETKEY", "hunter2", "ABCDEF", "/live/"] {
        assert!(!all.contains(secret), "{secret} leaked: {all}");
    }
    drop(l);
}

#[test]
fn refused_is_told_apart_from_other_failures() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let c = ingest(&format!("rtmp://127.0.0.1:{port}/app/KEY"));
    assert_eq!(c["status"], "fail");
    assert_eq!(c["data"]["reason"], "refused");
    assert!(c["detail"].as_str().unwrap().contains("refused"));
    assert_eq!(c["fix_action"]["tab"], "stream");
}

#[test]
fn bad_schemes_and_addresses_fail_without_echoing_them() {
    for (url, needle) in [
        ("ftp://example.com/live/SECRETKEY", "must start with"),
        ("example.com/live/SECRETKEY", "needs a scheme"),
        ("rtmp://127.0.0.1:0/live/SECRETKEY", "port"),
        ("rtmp://ho st/live/SECRETKEY", "host"),
    ] {
        let c = ingest(url);
        assert_eq!(c["status"], "fail", "{url}");
        assert_eq!(c["data"]["reason"], "bad_url");
        assert!(c["detail"].as_str().unwrap().contains(needle), "{c}");
        assert!(!c.to_string().contains("SECRETKEY"));
    }
}

#[test]
fn an_unresolvable_host_is_a_dns_failure() {
    let t = Instant::now();
    let c = ingest("rtmp://no-such-host.invalid/app/SECRETKEY");
    assert_eq!(c["status"], "fail");
    let reason = c["data"]["reason"].as_str().unwrap();
    // A resolver that never answers is reported as a timeout of the lookup.
    assert!(
        reason == "dns" || (reason == "timeout" && c["data"]["phase"] == "dns"),
        "{c}"
    );
    assert!(t.elapsed() < Duration::from_secs(6));
    assert!(!c.to_string().contains("SECRETKEY"));
}

#[test]
fn srt_resolves_the_name_only() {
    let c = ingest("srt://localhost:9000?streamid=SECRETKEY&passphrase=PASSPHRASE");
    assert_eq!(c["status"], "ok", "{c}");
    assert_eq!(c["data"]["verified"], "dns_only");
    assert_eq!(c["data"]["protocol"], "udp");
    assert!(!c.to_string().contains("SECRETKEY") && !c.to_string().contains("PASSPHRASE"));
}

#[test]
fn ingest_is_skipped_without_a_server() {
    let (ev, res) = run(json!({"checks": ["ingest", "obs_host"]}));
    assert!(res["checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["id"] != "ingest"));
    assert!(ev.iter().all(|e| e.id != "ingest"));
}

#[test]
fn a_timeout_is_reported_within_the_connect_budget() {
    // 10.255.255.1 is unroutable in most networks; where the sandbox rejects it at once this is
    // "unreachable" rather than "timeout", and either way it fails inside the budget.
    let t = Instant::now();
    let c = ingest("rtmp://10.255.255.1:1935/app/KEY");
    assert_eq!(c["status"], "fail", "{c}");
    assert!(
        ["timeout", "unreachable", "refused"].contains(&c["data"]["reason"].as_str().unwrap()),
        "{c}"
    );
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

// ---------------------------------------------------------------- disk

fn disk(folder: &Path, extra: Value) -> Value {
    let mut cfg = json!({"record_folder": folder.to_string_lossy(), "checks": ["disk"]});
    if let (Some(c), Some(e)) = (cfg.as_object_mut(), extra.as_object()) {
        c.extend(e.clone());
    }
    let (_, res) = run(cfg);
    check(&res, "disk").clone()
}

#[test]
fn a_missing_folder_is_created_and_a_second_run_changes_nothing() {
    let root = temp_dir("disk_create");
    let folder = root.join("a").join("b");
    let c = disk(&folder, json!({}));
    assert_ne!(c["status"], "fail", "{c}");
    assert_eq!(c["data"]["created"], true);
    assert!(folder.is_dir());
    assert_eq!(c["data"]["writable"], true);
    assert!(c["data"]["free_bytes"].as_u64().unwrap() > 0, "{c}");
    assert!(c["data"]["hours"].as_f64().is_some());
    let c2 = disk(&folder, json!({}));
    assert_eq!(c2["data"]["created"], false);
    // the probe file is gone
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
}

#[test]
fn a_folder_that_is_a_file_or_cannot_be_created_fails() {
    let root = temp_dir("disk_bad");
    let file = root.join("plain.txt");
    std::fs::write(&file, "x").unwrap();
    let c = disk(&file, json!({}));
    assert_eq!(c["status"], "fail");
    assert_eq!(c["data"]["reason"], "not_a_folder");
    let c = disk(&file.join("sub"), json!({}));
    assert_eq!(c["status"], "fail");
    assert_eq!(c["data"]["reason"], "create_failed");
    assert_eq!(c["fix_action"]["tab"], "recording");
}

#[cfg(unix)]
#[test]
fn an_unwritable_folder_fails() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_dir("disk_ro");
    let folder = root.join("ro");
    std::fs::create_dir(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let blocked = std::fs::write(folder.join("probe"), "x").is_err();
    let c = disk(&folder, json!({}));
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    if blocked {
        assert_eq!(c["status"], "fail", "{c}");
        assert_eq!(c["data"]["reason"], "not_writable");
        assert!(c["detail"].as_str().unwrap().contains("can't write"));
    } else {
        eprintln!("running as a user that ignores directory permissions; unwritable case skipped");
    }
}

#[test]
fn no_folder_given_is_a_warning() {
    let (_, res) = run(json!({"checks": ["disk"]}));
    let c = check(&res, "disk");
    assert_eq!(c["status"], "warn");
    assert_eq!(c["data"]["skipped"], true);
}

#[test]
fn bitrate_changes_the_estimate() {
    let root = temp_dir("disk_rate");
    let a = disk(&root, json!({"encoder": {"bitrate_kbps": 2000}}));
    let b = disk(&root, json!({"encoder": {"bitrate_kbps": 20000}}));
    let (ha, hb) = (
        a["data"]["hours"].as_f64().unwrap(),
        b["data"]["hours"].as_f64().unwrap(),
    );
    if a["data"]["free_bytes"] == b["data"]["free_bytes"] {
        assert!(ha > hb, "{ha} vs {hb}");
    }
}

// ---------------------------------------------------------------- obs host

#[test]
fn obs_host_absent_is_an_informational_warning() {
    let (_, res) = run(json!({"checks": ["obs_host"]}));
    let c = check(&res, "obs_host");
    // The test executable's folder has no ferrous-obs-host (unless FERROUS_OBS_HOST points at one).
    if std::env::var_os("FERROUS_OBS_HOST").is_none() {
        assert_eq!(c["status"], "warn");
        assert_eq!(c["data"]["optional"], true);
    }
    assert_eq!(
        res["ok"], true,
        "a missing optional host never fails the run"
    );
}

// ---------------------------------------------------------------- no key anywhere

#[test]
fn no_key_in_any_event_result_or_error() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let ff = shim_path(Shim::Full, "nokey");
    let url = format!("rtmps://127.0.0.1:{port}/app/live_SECRETKEY_999");
    let folder = temp_dir("nokey_rec");
    let cfg = json!({"ffmpeg_path": ff, "server": url, "record_folder": folder.to_string_lossy()});
    let (ev, res) = run(cfg);
    let all = format!("{ev:?} {res} {}", last_error());
    assert!(
        !all.contains("SECRETKEY") && !all.contains("/app/"),
        "{all}"
    );
    // an invalid config that contains the key also keeps it out of the error text
    let bad = cs(r#"{"server":"rtmp://h/live_SECRETKEY_999","video":{"fps":0}}"#);
    assert!(unsafe { ferrous_preflight_start(bad.as_ptr(), None, ptr::null_mut()) }.is_null());
    assert!(!last_error().contains("SECRETKEY"));
    drop(l);
}

#[test]
fn all_checks_run_together_inside_the_budget() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let ff = shim_path(Shim::Full, "all");
    let folder = temp_dir("all_rec");
    let t = Instant::now();
    let (ev, res) = run(json!({
        "ffmpeg_path": ff, "server": format!("rtmp://127.0.0.1:{port}/a/k"),
        "record_folder": folder.to_string_lossy(),
        "video": {"width": 1920, "height": 1080, "fps": 60}, "encoder": {"bitrate_kbps": 6000}
    }));
    assert!(t.elapsed() < Duration::from_secs(10));
    let order: Vec<&str> = res["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["ffmpeg", "encoders", "ingest", "disk", "obs_host"]);
    assert_eq!(
        ev.iter()
            .filter(|e| e.kind == FERROUS_PREFLIGHT_EVENT_CHECK)
            .count(),
        5
    );
    assert_eq!(res["ok"], true, "{res}");
    drop(l);
}
