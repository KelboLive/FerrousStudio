//! Through the exported C ABI: arguments, the schema, validation, chain operations and rows.

use std::ffi::{c_char, CStr, CString};

use ferrous_core::filters::{AudioFilters, VideoFilters};
use ferrous_filters_ffi::*;
use serde_json::{json, Value};

fn last_error() -> String {
    let p = ferrous_filters_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(out: *mut c_char) -> String {
    assert!(!out.is_null());
    let s = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_filters_string_free(out) };
    s
}

fn schema() -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_filters_schema_json(&mut out) },
        FERROUS_FILTERS_OK
    );
    serde_json::from_str(&take(out)).unwrap()
}

fn validate(kind: &str, chain: &str) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let code =
        unsafe { ferrous_filters_validate_json(c(kind).as_ptr(), c(chain).as_ptr(), &mut out) };
    if code == FERROUS_FILTERS_OK {
        Ok(serde_json::from_str(&take(out)).unwrap())
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn add(kind: &str, chain: &str, filter: &str) -> Result<String, i32> {
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_filters_add(
            c(kind).as_ptr(),
            c(chain).as_ptr(),
            c(filter).as_ptr(),
            &mut out,
        )
    };
    if code == FERROUS_FILTERS_OK {
        Ok(take(out))
    } else {
        assert!(out.is_null(), "out must be null on failure");
        Err(code)
    }
}

fn remove(kind: &str, chain: &str, i: u32) -> Result<String, i32> {
    let mut out = std::ptr::null_mut();
    let code = unsafe { ferrous_filters_remove(c(kind).as_ptr(), c(chain).as_ptr(), i, &mut out) };
    if code == FERROUS_FILTERS_OK {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn mv(kind: &str, chain: &str, from: u32, to: u32) -> Result<String, i32> {
    let mut out = std::ptr::null_mut();
    let code =
        unsafe { ferrous_filters_move(c(kind).as_ptr(), c(chain).as_ptr(), from, to, &mut out) };
    if code == FERROUS_FILTERS_OK {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn set_enabled(kind: &str, chain: &str, i: u32, on: bool) -> Result<String, i32> {
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_filters_set_enabled(c(kind).as_ptr(), c(chain).as_ptr(), i, on, &mut out)
    };
    if code == FERROUS_FILTERS_OK {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn patch(kind: &str, chain: &str, i: u32, p: &str) -> Result<String, i32> {
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_filters_patch(
            c(kind).as_ptr(),
            c(chain).as_ptr(),
            i,
            c(p).as_ptr(),
            &mut out,
        )
    };
    if code == FERROUS_FILTERS_OK {
        Ok(take(out))
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

fn describe(kind: &str, chain: &str) -> Result<Value, i32> {
    let mut out = std::ptr::null_mut();
    let code =
        unsafe { ferrous_filters_describe_json(c(kind).as_ptr(), c(chain).as_ptr(), &mut out) };
    if code == FERROUS_FILTERS_OK {
        Ok(serde_json::from_str(&take(out)).unwrap())
    } else {
        assert!(out.is_null());
        Err(code)
    }
}

#[test]
fn identity_and_string_free() {
    assert_eq!(ferrous_filters_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_filters_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-filters-ffi "), "{v}");
    assert_eq!(
        ferrous_filters_version_string(),
        ferrous_filters_version_string()
    );
    unsafe { ferrous_filters_string_free(std::ptr::null_mut()) };
}

#[test]
fn null_empty_and_bad_arguments_on_every_function() {
    let ok = c("[]");
    let f = c(r#"{"kind":"scroll"}"#);
    let video = c("video");
    let mut out: *mut c_char = std::ptr::null_mut();
    let np = std::ptr::null();
    let bad_utf8 = [b'[', 0xff, 0xfe, 0u8];
    let bad = bad_utf8.as_ptr().cast::<c_char>();
    let empty = c("");
    // Each closure calls one function with the given (kind, text) pair standing in for its strings.
    type Call<'a> = Box<dyn Fn(*const c_char, *const c_char, *mut *mut c_char) -> i32 + 'a>;
    let calls: Vec<(&str, Call)> = vec![
        (
            "validate",
            Box::new(|k, t, o| unsafe { ferrous_filters_validate_json(k, t, o) }),
        ),
        (
            "check_paths",
            Box::new(|k, t, o| unsafe { ferrous_filters_check_paths_json(k, t, o) }),
        ),
        (
            "add",
            Box::new(|k, t, o| unsafe { ferrous_filters_add(k, t, f.as_ptr(), o) }),
        ),
        (
            "remove",
            Box::new(|k, t, o| unsafe { ferrous_filters_remove(k, t, 0, o) }),
        ),
        (
            "move",
            Box::new(|k, t, o| unsafe { ferrous_filters_move(k, t, 0, 0, o) }),
        ),
        (
            "set_enabled",
            Box::new(|k, t, o| unsafe { ferrous_filters_set_enabled(k, t, 0, true, o) }),
        ),
        (
            "patch",
            Box::new(|k, t, o| unsafe { ferrous_filters_patch(k, t, 0, ok.as_ptr(), o) }),
        ),
        (
            "describe",
            Box::new(|k, t, o| unsafe { ferrous_filters_describe_json(k, t, o) }),
        ),
    ];
    for (name, call) in &calls {
        for (k, t) in [
            (np, ok.as_ptr()),
            (video.as_ptr(), np),
            (empty.as_ptr(), ok.as_ptr()),
            (video.as_ptr(), empty.as_ptr()),
            (bad, ok.as_ptr()),
            (video.as_ptr(), bad),
        ] {
            assert_eq!(call(k, t, &mut out), FERROUS_FILTERS_E_INVALID, "{name}");
            assert!(out.is_null(), "{name}");
        }
        for kind in ["Video", "VIDEO", "both", " video", "video ", "vid"] {
            assert_eq!(
                call(c(kind).as_ptr(), ok.as_ptr(), &mut out),
                FERROUS_FILTERS_E_INVALID,
                "{name} {kind:?}"
            );
        }
        assert_eq!(
            call(video.as_ptr(), ok.as_ptr(), std::ptr::null_mut()),
            FERROUS_FILTERS_E_INVALID,
            "{name} null out"
        );
    }
    assert_eq!(
        unsafe { ferrous_filters_schema_json(std::ptr::null_mut()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_presets_json(std::ptr::null_mut()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_load(c("a").as_ptr(), std::ptr::null_mut()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_load(np, &mut out) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_save(np, video.as_ptr(), ok.as_ptr()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_save(c("a").as_ptr(), np, ok.as_ptr()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_save(c("a").as_ptr(), c("both").as_ptr(), ok.as_ptr()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_save(c("a").as_ptr(), video.as_ptr(), np) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_delete(np) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_delete(empty.as_ptr()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_import(np, &mut out) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_import(c("x").as_ptr(), std::ptr::null_mut()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_export(np, c("a").as_ptr()) },
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        unsafe { ferrous_filters_preset_export(c("x").as_ptr(), np) },
        FERROUS_FILTERS_E_INVALID
    );
    assert!(out.is_null());
}

#[test]
fn last_error_is_thread_local_and_survives_success() {
    assert_eq!(remove("video", "[]", 0), Err(FERROUS_FILTERS_E_RANGE));
    let before = last_error();
    assert!(before.contains("outside the chain"), "{before}");
    validate("video", "[]").unwrap();
    assert_eq!(last_error(), before);
    std::thread::spawn(|| {
        assert_eq!(last_error(), "", "a new thread starts with no error");
        assert_eq!(
            add("video", "[]", r#"{"kind":"nope"}"#),
            Err(FERROUS_FILTERS_E_INVALID)
        );
        assert!(last_error().contains("nope"));
    })
    .join()
    .unwrap();
    assert_eq!(last_error(), before);
}

#[test]
fn schema_drives_a_full_round_trip_for_every_kind() {
    let s = schema();
    assert_eq!(s["schema"], "ferrous.filters.schema/1");
    assert_eq!(s["planned"], json!([]));
    for media in ["video", "audio"] {
        let mut chain = "[]".to_string();
        let mut bg_added = false;
        for k in s["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| k["media"] == media)
        {
            // The shell builds a filter from the schema defaults, like the Add menu would.
            let mut f = serde_json::Map::new();
            f.insert("kind".into(), k["id"].clone());
            for p in k["params"].as_array().unwrap() {
                f.insert(p["id"].as_str().unwrap().into(), p["default"].clone());
            }
            chain = add(media, &chain, &Value::Object(f).to_string())
                .unwrap_or_else(|c| panic!("{media} {}: {c} {}", k["id"], last_error()));
            bg_added |= k["id"] == "background_removal";
        }
        assert_eq!(bg_added, media == "video");
        let rows = describe(media, &chain).unwrap();
        assert_eq!(
            rows["rows"].as_array().unwrap().len(),
            if media == "video" { 6 } else { 7 }
        );
        // Only the not-yet-chosen settings are reported.
        let rep = validate(media, &chain).unwrap();
        assert!(
            rep["errors"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["code"] == "empty"),
            "{rep}"
        );
        // The chain is what the engine reads.
        let parsed: Value = serde_json::from_str(&chain).unwrap();
        if media == "video" {
            serde_json::from_value::<VideoFilters>(parsed).unwrap();
        } else {
            serde_json::from_value::<AudioFilters>(parsed).unwrap();
        }
    }
}

#[test]
fn validate_reports_and_returns_zero_for_bad_chains() {
    let rep = validate("video", "[]").unwrap();
    assert_eq!(
        (
            rep["ok"].clone(),
            rep["errors"].clone(),
            rep["warnings"].clone()
        ),
        (json!(true), json!([]), json!([]))
    );
    let rep = validate("video", "not json").unwrap();
    assert_eq!(rep["ok"], false);
    assert_eq!(rep["errors"][0]["code"], "json");
    let rep = validate("video", r#"{"a":1}"#).unwrap();
    assert_eq!(rep["errors"][0]["code"], "shape");
    let rep = validate("video", r#"[{"kind":"chroma_key","enabled":true,"key_rgb":[0,255,0],"similarity":0,"smoothness":80,"spill":100}]"#).unwrap();
    assert_eq!(rep["ok"], false);
    assert_eq!(
        rep["errors"][0],
        json!({"path":"[0].similarity","code":"range","message":"Similarity must be from 1 to 1000"})
    );
    let rep = validate(
        "video",
        r#"[{"kind":"lut","enabled":true,"path":"","amount":1}]"#,
    )
    .unwrap();
    assert_eq!(
        (rep["ok"].clone(), rep["errors"][0]["code"].clone()),
        (json!(false), json!("empty"))
    );
    // Two background removals.
    let two = r#"[{"kind":"background_removal","enabled":true},{"kind":"background_removal","enabled":false}]"#;
    let rep = validate("video", two).unwrap();
    assert_eq!(rep["errors"][0]["code"], "duplicate");
    assert_eq!(rep["errors"][0]["path"], "[1]");
    // The same text is not a valid audio chain.
    assert_eq!(
        validate("audio", two).unwrap()["errors"][0]["code"],
        "unknown_kind"
    );
    // Over the chain size bound: the call fails (not a report).
    let huge = format!("[{}]", " ".repeat(1024 * 1024 + 1));
    assert_eq!(validate("video", &huge), Err(FERROUS_FILTERS_E_TOO_LARGE));
    // Warnings come through.
    let gate = r#"[{"kind":"noise_gate","enabled":true,"open_db":-40,"close_db":-30,"attack_ms":5,"hold_ms":5,"release_ms":5}]"#;
    let rep = validate("audio", gate).unwrap();
    assert_eq!(
        (rep["ok"].clone(), rep["warnings"][0]["code"].clone()),
        (json!(true), json!("order"))
    );
}

#[test]
fn check_paths_looks_at_the_disk_and_validate_does_not() {
    let dir = std::env::temp_dir().join(format!("ffilt_abi_paths_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let real = dir.join("a.cube");
    std::fs::write(&real, "x").unwrap();
    let chain = json!([
        {"kind":"lut","enabled":true,"path":real.to_string_lossy(),"amount":1},
        {"kind":"lut","enabled":true,"path":dir.join("gone.cube").to_string_lossy(),"amount":1},
    ])
    .to_string();
    assert_eq!(validate("video", &chain).unwrap()["ok"], true);
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe {
            ferrous_filters_check_paths_json(c("video").as_ptr(), c(&chain).as_ptr(), &mut out)
        },
        FERROUS_FILTERS_OK
    );
    let rep: Value = serde_json::from_str(&take(out)).unwrap();
    assert_eq!(rep["ok"], false);
    assert_eq!(rep["errors"][0]["code"], "missing_file");
    assert_eq!(rep["errors"][0]["path"], "[1].path");
}

#[test]
fn chain_operations_through_the_abi() {
    let a = add("audio", "[]", r#"{"kind":"gain","db":1}"#).unwrap();
    let b = add("audio", &a, r#"{"kind":"limiter"}"#).unwrap();
    let c3 = add("audio", &b, r#"{"kind":"noise_suppression"}"#).unwrap();
    let ids = |chain: &str| -> Vec<String> {
        serde_json::from_str::<Vec<Value>>(chain)
            .unwrap()
            .iter()
            .map(|f| f["kind"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(ids(&c3), ["gain", "limiter", "noise_suppression"]);
    assert_eq!(
        ids(&mv("audio", &c3, 2, 0).unwrap()),
        ["noise_suppression", "gain", "limiter"]
    );
    assert_eq!(
        ids(&mv("audio", &c3, 1, 1).unwrap()),
        ["gain", "limiter", "noise_suppression"]
    );
    assert_eq!(
        ids(&remove("audio", &c3, 1).unwrap()),
        ["gain", "noise_suppression"]
    );
    let off = set_enabled("audio", &c3, 0, false).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(&off).unwrap()[0]["enabled"],
        false
    );
    let p = patch("audio", &c3, 0, r#"{"db":-12.5}"#).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(&p).unwrap()[0]["db"],
        json!(-12.5)
    );
    // Failures: codes and untouched out pointers.
    assert_eq!(remove("audio", &c3, 3), Err(FERROUS_FILTERS_E_RANGE));
    assert_eq!(remove("audio", &c3, u32::MAX), Err(FERROUS_FILTERS_E_RANGE));
    assert_eq!(mv("audio", &c3, 0, 3), Err(FERROUS_FILTERS_E_RANGE));
    assert_eq!(mv("audio", &c3, 3, 0), Err(FERROUS_FILTERS_E_RANGE));
    assert_eq!(
        set_enabled("audio", &c3, 9, true),
        Err(FERROUS_FILTERS_E_RANGE)
    );
    assert_eq!(patch("audio", &c3, 9, "{}"), Err(FERROUS_FILTERS_E_RANGE));
    assert_eq!(
        patch("audio", &c3, 0, r#"{"db":99}"#),
        Err(FERROUS_FILTERS_E_INVALID)
    );
    assert!(last_error().contains("Gain"), "{}", last_error());
    assert_eq!(
        patch("audio", &c3, 0, r#"{"nope":1}"#),
        Err(FERROUS_FILTERS_E_INVALID)
    );
    assert_eq!(
        patch("audio", &c3, 0, r#"{"kind":"limiter"}"#),
        Err(FERROUS_FILTERS_E_INVALID)
    );
    assert_eq!(
        add("audio", &c3, r#"{"kind":"scroll"}"#),
        Err(FERROUS_FILTERS_E_INVALID)
    );
    // The input chain is never modified in place (Rust strings are values, but check the text).
    assert_eq!(ids(&c3), ["gain", "limiter", "noise_suppression"]);
}

#[test]
fn describe_through_the_abi() {
    let chain = add("video", "[]", r#"{"kind":"chroma_key"}"#).unwrap();
    let rows = describe("video", &chain).unwrap();
    assert_eq!(
        rows["rows"][0]["summary"],
        "Chroma Key \u{b7} similarity 400"
    );
    assert_eq!(rows["rows"][0]["id"], "chroma_key");
    assert_eq!(rows["rows"][0]["enabled"], true);
    assert_eq!(describe("video", "{}"), Err(FERROUS_FILTERS_E_INVALID));
    assert_eq!(describe("video", "[]").unwrap()["rows"], json!([]));
}

#[test]
fn many_threads_share_nothing_but_the_table() {
    let hs: Vec<_> = (0..8)
        .map(|i| {
            std::thread::spawn(move || {
                let mut chain = "[]".to_string();
                for j in 0..20 {
                    chain = add(
                        "video",
                        &chain,
                        &format!(r#"{{"kind":"scroll","speed_x":{}}}"#, i * 10 + j),
                    )
                    .unwrap();
                }
                assert_eq!(
                    serde_json::from_str::<Vec<Value>>(&chain).unwrap().len(),
                    20
                );
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
}
