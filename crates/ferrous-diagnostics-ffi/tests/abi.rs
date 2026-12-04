//! End-to-end through the exported C ABI: real files in, a real .zip out, and the zip read back.

use std::collections::BTreeMap;
use std::ffi::{c_char, CStr, CString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use ferrous_diagnostics_ffi::*;
use serde_json::{json, Value};

const KEY: &str = "live_SECRETSTREAMKEY_9f8e7d6c5b";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fdiag_abi_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn last_error() -> String {
    let p = ferrous_diagnostics_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

type Call = unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> i32;

fn call(f: Call, cfg: &Value) -> Result<String, i32> {
    let c = CString::new(cfg.to_string()).unwrap();
    let mut out: *mut c_char = std::ptr::null_mut();
    let code = unsafe { f(c.as_ptr(), &mut out) };
    if code == FERROUS_DIAGNOSTICS_OK {
        assert!(!out.is_null());
        let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
        unsafe { ferrous_diagnostics_string_free(out) };
        Ok(s)
    } else {
        assert!(out.is_null(), "out must be null on failure");
        Err(code)
    }
}

fn preview(cfg: &Value) -> Result<Value, i32> {
    call(ferrous_diag_preview_json, cfg).map(|s| serde_json::from_str(&s).unwrap())
}

fn write(cfg: &Value) -> Result<PathBuf, i32> {
    call(ferrous_diag_write_bundle, cfg).map(PathBuf::from)
}

fn members(zip_path: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path).unwrap()).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let mut b = Vec::new();
        e.read_to_end(&mut b).unwrap();
        out.insert(e.name().unwrap().to_string(), b);
    }
    out
}

fn settings() -> Value {
    json!({
        "stream": {"server": "rtmp://live.example/app?auth=abc", "key": KEY, "bitrate": 6000},
        "destinations": [{"name": "second", "key": "second_KEY_0123456789"}],
        "obs": {"password": "hunter2hunter2"},
        "fps": 60
    })
}

fn base(dir: &Path) -> Value {
    fs::write(
        dir.join("app.log"),
        format!("start\nconnecting rtmp://live.example/app/{KEY}\nstream key {KEY}\nend\n"),
    )
    .unwrap();
    json!({
        "output_dir": dir.join("out"),
        "settings_json": settings(),
        "log_path": dir.join("app.log"),
        "gpu": "NVIDIA Test 4090",
        "notes": format!("it froze; I pasted {KEY} by mistake"),
        "versions": {"app": "1.2.3", "ferrous_ffi": "0.9.0", "config": "1.0"},
        "engine_running": false,
    })
}

#[test]
fn identity_and_string_free() {
    assert_eq!(ferrous_diagnostics_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_diagnostics_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-diagnostics-ffi "), "{v}");
    assert_eq!(
        ferrous_diagnostics_version_string(),
        ferrous_diagnostics_version_string()
    );
    unsafe { ferrous_diagnostics_string_free(std::ptr::null_mut()) };
}

#[test]
fn null_and_empty_arguments() {
    let mut out: *mut c_char = std::ptr::null_mut();
    for f in [
        ferrous_diag_preview_json as Call,
        ferrous_diag_write_bundle as Call,
    ] {
        assert_eq!(
            unsafe { f(std::ptr::null(), &mut out) },
            FERROUS_DIAGNOSTICS_E_INVALID
        );
        let empty = CString::new("").unwrap();
        assert_eq!(
            unsafe { f(empty.as_ptr(), &mut out) },
            FERROUS_DIAGNOSTICS_E_INVALID
        );
        assert!(out.is_null());
        let bad = [b'{', 0xff, 0xfe, 0];
        assert_eq!(
            unsafe { f(bad.as_ptr().cast(), &mut out) },
            FERROUS_DIAGNOSTICS_E_INVALID
        );
        let ok = CString::new("{}").unwrap();
        assert_eq!(
            unsafe { f(ok.as_ptr(), std::ptr::null_mut()) },
            FERROUS_DIAGNOSTICS_E_INVALID
        );
        for junk in ["[]", "{", "42", "{\"bogus\":1}"] {
            let c = CString::new(junk).unwrap();
            assert_eq!(
                unsafe { f(c.as_ptr(), &mut out) },
                FERROUS_DIAGNOSTICS_E_INVALID,
                "{junk}"
            );
        }
    }
}

#[test]
fn last_error_is_kept_by_a_success() {
    let mut out: *mut c_char = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_diag_preview_json(std::ptr::null(), &mut out) },
        FERROUS_DIAGNOSTICS_E_INVALID
    );
    let before = last_error();
    assert!(!before.is_empty());
    let d = tmp("keep");
    preview(&json!({"output_dir": d.join("o")})).unwrap();
    assert_eq!(last_error(), before);
}

#[test]
fn preview_equals_write_and_writes_nothing() {
    let d = tmp("equal");
    let cfg = base(&d);
    let p = preview(&cfg).unwrap();
    assert!(
        !d.join("out").exists(),
        "the preview must not create the output folder"
    );
    let path = write(&cfg).unwrap();
    assert!(path.is_absolute());
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("diagnostics-")
            && name.ends_with(".zip")
            && name.len() == "diagnostics-20261203-190705.zip".len(),
        "{name}"
    );
    let m = members(&path);
    let files = p["files"].as_array().unwrap();
    assert_eq!(files.len(), m.len());
    let mut total = 0;
    for f in files {
        let data = &m[f["path"].as_str().unwrap()];
        assert_eq!(
            data.len() as u64,
            f["bytes"].as_u64().unwrap(),
            "{}",
            f["path"]
        );
        total += data.len() as u64;
    }
    assert_eq!(total, p["total_bytes"].as_u64().unwrap());
    let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(
        paths,
        [
            "manifest.json",
            "README.txt",
            "settings.redacted.json",
            "notes.txt",
            "env.json",
            "logs/app.log.tail.txt"
        ]
    );
    assert!(
        p["warnings"][0].as_str().unwrap().contains("user name"),
        "{}",
        p["warnings"]
    );
    let kinds: Vec<&str> = files.iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["manifest", "readme", "settings", "notes", "env", "log"]
    );
    assert_eq!(
        Path::new(p["output_path"].as_str().unwrap()).file_name(),
        path.file_name()
    );
    assert_eq!(fs::read_dir(d.join("out")).unwrap().count(), 1);
}

#[test]
fn the_key_is_in_no_member_and_not_in_the_raw_archive() {
    let d = tmp("redact");
    let cfg = base(&d);
    let p = preview(&cfg).unwrap();
    let path = write(&cfg).unwrap();
    let secrets = [KEY, "second_KEY_0123456789", "hunter2hunter2", "auth=abc"];
    let raw = fs::read(&path).unwrap();
    let m = members(&path);
    for s in secrets {
        assert!(
            !raw.windows(s.len()).any(|w| w == s.as_bytes()),
            "raw archive holds {s}"
        );
        for (name, data) in &m {
            assert!(
                !data.windows(s.len()).any(|w| w == s.as_bytes()),
                "{name} holds {s}"
            );
        }
        assert!(!p.to_string().contains(s), "the preview holds {s}");
    }
    let doc: Value = serde_json::from_slice(&m["settings.redacted.json"]).unwrap();
    assert_eq!(doc["stream"]["key"], "<redacted>");
    assert_eq!(doc["destinations"][0]["key"], "<redacted>");
    assert_eq!(doc["obs"]["password"], "<redacted>");
    assert_eq!(doc["stream"]["bitrate"], 6000);
    assert_eq!(doc["fps"], 60);
    assert_eq!(
        doc["stream"]["server"],
        "rtmp://live.example/app?<redacted>"
    );
    let fields: Vec<&str> = p["redacted_fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for want in [
        "settings.stream.key",
        "settings.destinations[0].key",
        "settings.obs.password",
    ] {
        assert!(fields.contains(&want), "{fields:?}");
    }
    assert!(
        fields
            .iter()
            .any(|f| f.starts_with("logs/app.log.tail.txt: ")),
        "{fields:?}"
    );
    assert!(
        fields.iter().any(|f| f.starts_with("notes: ")),
        "{fields:?}"
    );
    let log = String::from_utf8(m["logs/app.log.tail.txt"].clone()).unwrap();
    assert!(
        log.contains("stream key <redacted>") && log.contains("rtmp://live.example/app/<redacted>"),
        "{log}"
    );
    let notes = String::from_utf8(m["notes.txt"].clone()).unwrap();
    assert_eq!(notes, "it froze; I pasted <redacted> by mistake");
    // The README states the privacy promise.
    let readme = String::from_utf8(m["README.txt"].clone()).unwrap();
    for must in [
        "did NOT upload",
        "never will",
        "Recordings",
        "attach",
        "user name",
    ] {
        assert!(readme.contains(must), "README lacks {must}");
    }
}

#[test]
fn manifest_content() {
    let d = tmp("manifest");
    let cfg = base(&d);
    let path = write(&cfg).unwrap();
    let m = members(&path);
    let man: Value = serde_json::from_slice(&m["manifest.json"]).unwrap();
    assert_eq!(man["schema"], 1);
    assert_eq!(man["app_version"], "1.2.3");
    assert_eq!(man["diagnostics_abi"], 0x0001_0000);
    assert_eq!(man["versions"]["ferrous_ffi"], "0.9.0");
    assert_eq!(man["engine_running"], false);
    assert_eq!(man["gpu"], "NVIDIA Test 4090");
    assert_eq!(man["os"]["arch"], std::env::consts::ARCH);
    assert_eq!(man["os"]["os"], std::env::consts::OS);
    let t = man["created_utc"].as_str().unwrap();
    assert!(
        t.len() == 20 && t.ends_with('Z') && t.as_bytes()[10] == b'T',
        "{t}"
    );
    let listed: Vec<&str> = man["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        !listed.contains(&"manifest.json")
            && listed.contains(&"env.json")
            && listed.contains(&"README.txt")
    );
    for f in man["files"].as_array().unwrap() {
        assert_eq!(
            m[f["path"].as_str().unwrap()].len() as u64,
            f["bytes"].as_u64().unwrap()
        );
    }
    // A shell that does not say leaves engine_running null.
    let mut c2 = base(&d);
    c2.as_object_mut().unwrap().remove("engine_running");
    c2["output_dir"] = json!(d.join("out2"));
    let m2 = members(&write(&c2).unwrap());
    let man2: Value = serde_json::from_slice(&m2["manifest.json"]).unwrap();
    assert!(man2["engine_running"].is_null());
}

#[test]
fn log_tail_cuts_at_a_line_boundary_and_reports_offsets() {
    let d = tmp("tail");
    let mut text = String::new();
    for i in 0..3000 {
        text.push_str(&format!("line {i:04}\n"));
    }
    assert_eq!(text.len(), 30_000);
    fs::write(d.join("big.log"), &text).unwrap();
    // 1024 bytes: the cut lands inside "line 2897", so that partial line is dropped.
    let cfg =
        json!({"output_dir": d.join("out"), "log_path": d.join("big.log"), "max_log_bytes": 1024});
    let m = members(&write(&cfg).unwrap());
    let t = String::from_utf8(m["logs/big.log.tail.txt"].clone()).unwrap();
    let (head, body) = t.split_once("---\n").unwrap();
    assert!(
        head.contains("source: big.log") && head.contains("original size: 30000 bytes"),
        "{head}"
    );
    assert!(head.contains("TRUNCATED: bytes 28980..30000"), "{head}");
    assert!(head.contains("bytes 0..28980 were left out"), "{head}");
    assert_eq!(body, &text[28_980..]);
    assert!(body.starts_with("line 2898\n") && body.ends_with("line 2999\n"));
    // A file under the limit is kept whole and says so.
    fs::write(d.join("small.log"), &text[..28_980]).unwrap();
    let cfg = json!({"output_dir": d.join("out4"), "log_path": d.join("small.log"), "max_log_bytes": 4_194_304});
    let t4 = String::from_utf8(members(&write(&cfg).unwrap())["logs/small.log.tail.txt"].clone())
        .unwrap();
    assert!(
        t4.contains("whole file: bytes 0..28980") && !t4.contains("TRUNCATED"),
        "{t4}"
    );
    assert!(t4.ends_with(&text[..28_980]));
}

#[test]
fn a_cut_exactly_on_a_line_start_keeps_the_whole_line() {
    let d = tmp("exactcut");
    // A 4-byte first line, then 300 lines of 10 bytes: 3004 bytes in all.
    let head = "abc\n";
    let body: String = (0..300).map(|i| format!("row {i:05}\n")).collect(); // 300 lines of 10 bytes... "row 00000\n"
    assert_eq!(body.len(), 3000);
    let full = format!("{head}{body}");
    fs::write(d.join("b.log"), &full).unwrap();
    // max 1030 -> start 1974 = 4 + 1970, which is exactly a line start: nothing is dropped.
    let cfg =
        json!({"output_dir": d.join("out"), "log_path": d.join("b.log"), "max_log_bytes": 1030});
    let t =
        String::from_utf8(members(&write(&cfg).unwrap())["logs/b.log.tail.txt"].clone()).unwrap();
    let (head, b) = t.split_once("---\n").unwrap();
    assert!(head.contains("TRUNCATED: bytes 1974..3004"), "{head}");
    assert_eq!(b, &full[1974..]);
    assert!(b.starts_with("row 00197\n"), "{b}");
    // One byte more of budget starts inside the previous line, which is dropped whole.
    let cfg =
        json!({"output_dir": d.join("out2"), "log_path": d.join("b.log"), "max_log_bytes": 1031});
    let t =
        String::from_utf8(members(&write(&cfg).unwrap())["logs/b.log.tail.txt"].clone()).unwrap();
    let (head, b) = t.split_once("---\n").unwrap();
    assert!(head.contains("TRUNCATED: bytes 1974..3004"), "{head}");
    assert!(b.starts_with("row 00197\n"));
}

#[test]
fn a_missing_log_is_a_warning_and_the_bundle_is_still_written() {
    let d = tmp("nolog");
    let cfg = json!({
        "output_dir": d.join("out"),
        "settings_json": settings(),
        "log_path": d.join("does-not-exist.log"),
    });
    let p = preview(&cfg).unwrap();
    assert!(
        p["warnings"]
            .to_string()
            .contains("does-not-exist.log was not found"),
        "{p}"
    );
    let path = write(&cfg).unwrap();
    let m = members(&path);
    assert!(!m.keys().any(|k| k.starts_with("logs/")));
    let man: Value = serde_json::from_slice(&m["manifest.json"]).unwrap();
    assert!(man["warnings"].to_string().contains("was not found"));
    // No log configured at all: also a warning.
    let p2 = preview(&json!({"output_dir": d.join("o2")})).unwrap();
    assert!(p2["warnings"].to_string().contains("no log file was given"));
    assert!(p2["warnings"]
        .to_string()
        .contains("no settings were given"));
}

#[test]
fn a_log_that_is_a_folder_is_a_warning_not_a_crash() {
    let d = tmp("dirlog");
    fs::create_dir_all(d.join("logdir")).unwrap();
    let cfg = json!({"output_dir": d.join("out"), "log_path": d.join("logdir")});
    let p = preview(&cfg).unwrap();
    assert!(
        p["warnings"]
            .to_string()
            .contains("logdir could not be read"),
        "{p}"
    );
    write(&cfg).unwrap();
}

#[test]
fn unreadable_settings_fail_cleanly_and_leave_nothing_behind() {
    let d = tmp("badsettings");
    let out = d.join("out");
    // Missing.
    let cfg = json!({"output_dir": out, "settings_path": d.join("nope.json")});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_NOT_FOUND);
    assert!(last_error().contains("nope.json does not exist"));
    // A folder.
    fs::create_dir_all(d.join("asdir")).unwrap();
    let cfg = json!({"output_dir": out, "settings_path": d.join("asdir")});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_IO);
    // Not JSON: the message names the position, never the content.
    fs::write(
        d.join("junk.json"),
        format!("{{\"stream\": {{\"key\": \"{KEY}\" oops"),
    )
    .unwrap();
    let cfg = json!({"output_dir": out, "settings_path": d.join("junk.json")});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_FORMAT);
    assert!(
        !last_error().contains("SECRETSTREAMKEY"),
        "{}",
        last_error()
    );
    // Not an object.
    fs::write(d.join("arr.json"), "[1,2]").unwrap();
    let cfg = json!({"output_dir": out, "settings_path": d.join("arr.json")});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_FORMAT);
    // Over 4 MiB.
    fs::write(d.join("huge.json"), vec![b' '; 4 * 1024 * 1024 + 1]).unwrap();
    let cfg = json!({"output_dir": out, "settings_path": d.join("huge.json")});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_TOO_LARGE);
    // The preview fails the same way, and nothing was created.
    let cfg = json!({"output_dir": out, "settings_path": d.join("nope.json")});
    assert_eq!(preview(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_NOT_FOUND);
    assert!(!out.exists(), "no output folder, so no partial archive");
}

#[test]
fn a_settings_file_is_read_and_redacted() {
    let d = tmp("settingsfile");
    fs::write(d.join("settings.json"), settings().to_string()).unwrap();
    let cfg = json!({"output_dir": d.join("out"), "settings_path": d.join("settings.json")});
    let m = members(&write(&cfg).unwrap());
    assert!(!String::from_utf8_lossy(&m["settings.redacted.json"]).contains("SECRETSTREAMKEY"));
    // settings_json as a string of JSON works too.
    let cfg = json!({"output_dir": d.join("out2"), "settings_json": settings().to_string()});
    let m = members(&write(&cfg).unwrap());
    assert!(String::from_utf8_lossy(&m["settings.redacted.json"]).contains("<redacted>"));
}

#[test]
fn a_second_bundle_in_the_same_second_is_refused_and_never_overwritten() {
    let d = tmp("refuse");
    let cfg = base(&d);
    let mut made: Vec<PathBuf> = Vec::new();
    let mut refused = false;
    for _ in 0..50 {
        match write(&cfg) {
            Ok(p) => {
                assert!(!made.contains(&p), "an existing bundle was returned again");
                made.push(p);
            }
            Err(code) => {
                assert_eq!(code, FERROUS_DIAGNOSTICS_E_EXISTS);
                assert!(last_error().contains("already exists"));
                refused = true;
                break;
            }
        }
    }
    assert!(
        refused,
        "50 writes in one second never collided: the guard is not working"
    );
    // Every earlier bundle is intact and there are no leftovers.
    for p in &made {
        assert!(members(p).contains_key("manifest.json"));
    }
    let n = fs::read_dir(d.join("out")).unwrap().count();
    assert_eq!(n, made.len());
}

#[test]
fn oversized_and_invalid_inputs_are_rejected() {
    let d = tmp("limits");
    for n in [0u64, 1023, 4_194_305, 1 << 40] {
        let cfg = json!({"output_dir": d.join("out"), "max_log_bytes": n});
        assert_eq!(
            write(&cfg).unwrap_err(),
            FERROUS_DIAGNOSTICS_E_INVALID,
            "{n}"
        );
    }
    assert!(!d.join("out").exists());
    let cfg = json!({"output_dir": d.join("out"), "notes": "x".repeat(16 * 1024 + 1)});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_INVALID);
    let cfg = json!({"output_dir": d.join("out"), "max_log_bytes": 4_194_304, "settings_json": settings()});
    preview(&cfg).unwrap();
}

#[test]
fn a_bundle_over_16_mib_is_refused_before_anything_is_written() {
    let d = tmp("toolarge");
    let big = vec![b'x'; 5 * 1024 * 1024];
    let mut logs = Vec::new();
    for i in 0..5 {
        let mut b = big.clone();
        for k in (0..b.len()).step_by(80) {
            b[k] = b'\n';
        }
        let p = d.join(format!("l{i}.log"));
        fs::write(&p, b).unwrap();
        logs.push(p);
    }
    let cfg = json!({
        "output_dir": d.join("out"),
        "log_path": logs[0],
        "extra_log_paths": [logs[1], logs[2], logs[3]],
        "max_log_bytes": 4_194_304,
    });
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_TOO_LARGE);
    assert_eq!(preview(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_TOO_LARGE);
    assert!(last_error().contains("16"), "{}", last_error());
    assert!(!d.join("out").exists());
    // With the default 2 MiB per log, the same four logs fit (8 MiB).
    let cfg = json!({
        "output_dir": d.join("out"),
        "log_path": logs[0],
        "extra_log_paths": [logs[1], logs[2], logs[3]],
    });
    let p = preview(&cfg).unwrap();
    assert!(p["total_bytes"].as_u64().unwrap() <= 16 * 1024 * 1024);
    let path = write(&cfg).unwrap();
    assert!(fs::metadata(&path).unwrap().len() <= 16 * 1024 * 1024);
    let m = members(&path);
    assert!(m.contains_key("logs/l0.log.tail.txt") && m.contains_key("logs/l3.log.tail.txt"));
}

#[test]
fn environment_is_an_allow_list() {
    let d = tmp("env");
    std::env::set_var("FERROUS_DIAG_TEST_ALLOWED", "yes please");
    std::env::set_var("FERROUS_DIAG_TEST_NOT_ALLOWED", "SHOULD_NOT_APPEAR");
    std::env::set_var("FERROUS_DIAG_TEST_TOKEN", "SHOULD_NOT_APPEAR_EITHER");
    std::env::set_var("FERROUS_PERF_LOG", "1");
    std::env::set_var("DIAG_TEST_SECRET_HOME_VAR", "SHOULD_NOT_APPEAR_3");
    let cfg = json!({"output_dir": d.join("out"), "env_allow": ["FERROUS_DIAG_TEST_ALLOWED", "FERROUS_DIAG_TEST_TOKEN"]});
    let m = members(&write(&cfg).unwrap());
    let raw = String::from_utf8(m["env.json"].clone()).unwrap();
    assert!(!raw.contains("SHOULD_NOT_APPEAR"), "{raw}");
    let env: Value = serde_json::from_str(&raw).unwrap();
    let vars = &env["allowed_variables"];
    assert_eq!(vars["FERROUS_DIAG_TEST_ALLOWED"], "yes please");
    assert_eq!(vars["FERROUS_PERF_LOG"], "1");
    assert_eq!(vars["FERROUS_DIAG_TEST_TOKEN"], "<redacted>");
    assert!(vars.get("FERROUS_DIAG_TEST_NOT_ALLOWED").is_none());
    assert_eq!(env["os"]["arch"], std::env::consts::ARCH);
    assert!(env["exe"].is_string() && env["working_directory"].is_string());
    // Names outside FERROUS_* cannot be allow-listed.
    let cfg = json!({"output_dir": d.join("out2"), "env_allow": ["PATH"]});
    assert_eq!(write(&cfg).unwrap_err(), FERROUS_DIAGNOSTICS_E_INVALID);
}

#[test]
fn app_state_is_redacted_and_included() {
    let d = tmp("state");
    let cfg = json!({
        "output_dir": d.join("out"),
        "app_state": {"monitors": [{"name": "DP-1"}], "obs": {"token": "tok_0123456789abcdef"}},
        "log_path": d.join("s.log"),
    });
    fs::write(d.join("s.log"), "x tok_0123456789abcdef y\n").unwrap();
    let m = members(&write(&cfg).unwrap());
    let all: String = m
        .values()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect();
    assert!(!all.contains("tok_0123456789abcdef"));
    let st: Value = serde_json::from_slice(&m["state.redacted.json"]).unwrap();
    assert_eq!(st["obs"]["token"], "<redacted>");
    assert_eq!(st["monitors"][0]["name"], "DP-1");
}

#[test]
fn colliding_log_names_get_distinct_members() {
    let d = tmp("names");
    fs::create_dir_all(d.join("a")).unwrap();
    fs::create_dir_all(d.join("b")).unwrap();
    fs::write(d.join("a/app.log"), "from a\n").unwrap();
    fs::write(d.join("b/app.log"), "from b\n").unwrap();
    let cfg = json!({"output_dir": d.join("out"), "log_path": d.join("a/app.log"), "extra_log_paths": [d.join("b/app.log")]});
    let m = members(&write(&cfg).unwrap());
    assert!(
        m["logs/app.log.tail.txt"].ends_with(b"from a\n")
            && m["logs/app.log-2.tail.txt"].ends_with(b"from b\n")
    );
}

#[test]
fn nothing_but_files_is_touched_and_the_output_folder_is_created() {
    let d = tmp("mkdir");
    let cfg = json!({"output_dir": d.join("a/b/c")});
    let p = write(&cfg).unwrap();
    assert!(
        p.starts_with(d.join("a/b/c").canonicalize().unwrap_or(d.join("a/b/c")))
            || p.starts_with(d.join("a/b/c"))
    );
    assert!(p.is_file());
}

#[test]
fn parallel_threads_each_get_their_own_error_and_bundle() {
    let d = tmp("threads");
    let hs: Vec<_> = (0..4)
        .map(|i| {
            let dir = d.join(format!("t{i}"));
            std::thread::spawn(move || {
                let mut out: *mut c_char = std::ptr::null_mut();
                let bad = CString::new(format!("{{\"max_log_bytes\": {i}}}")).unwrap();
                assert_eq!(
                    unsafe { ferrous_diag_write_bundle(bad.as_ptr(), &mut out) },
                    FERROUS_DIAGNOSTICS_E_INVALID
                );
                assert!(last_error().contains("max_log_bytes"));
                write(&json!({"output_dir": dir})).unwrap();
                assert!(last_error().contains("max_log_bytes"));
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
}
