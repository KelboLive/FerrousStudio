//! Behaviour through the C ABI and the preset/cleanup/validation logic.
//!
//! Tests that go through the ABI share one config folder (`FERROUS_CONFIG_DIR`), set once, and
//! take `LOCK` so they never interleave.

use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once};

use ferrous_config_ffi::*;
use serde_json::{json, Value};

static LOCK: Mutex<()> = Mutex::new(());
static INIT: Once = Once::new();

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ferrous-config-ffi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn env_dir() -> PathBuf {
    std::env::temp_dir().join(format!("ferrous-config-ffi-abi-{}", std::process::id()))
}

/// Takes the lock and starts from an empty config folder.
fn fresh() -> MutexGuard<'static, ()> {
    let g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    INIT.call_once(|| std::env::set_var("FERROUS_CONFIG_DIR", env_dir()));
    let _ = std::fs::remove_dir_all(env_dir());
    std::fs::create_dir_all(env_dir()).unwrap();
    g
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

unsafe fn take(p: *mut c_char) -> String {
    assert!(!p.is_null());
    let s = CStr::from_ptr(p).to_str().unwrap().to_string();
    ferrous_config_string_free(p);
    s
}

fn call_out(f: impl FnOnce(*mut *mut c_char) -> i32) -> (i32, Option<String>) {
    let mut out: *mut c_char = std::ptr::null_mut();
    let code = f(&mut out);
    (code, (!out.is_null()).then(|| unsafe { take(out) }))
}

fn last_error() -> String {
    let p = ferrous_config_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn defaults() -> Value {
    serde_json::to_value(ferrous_core::Settings::default()).unwrap()
}

fn validate(patch: &Value) -> Value {
    let s = c(&patch.to_string());
    let (code, out) = call_out(|o| unsafe { ferrous_config_validate_json(s.as_ptr(), o) });
    assert_eq!(code, 0);
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn errors_at(report: &Value, path: &str) -> Vec<String> {
    report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["path"] == path)
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

// ----------------------------------------------------------------------------------- preamble

#[test]
fn abi_version_and_version_string() {
    assert_eq!(ferrous_config_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_config_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.contains("ferrous-config-ffi"));
}

#[test]
fn string_free_accepts_null() {
    unsafe { ferrous_config_string_free(std::ptr::null_mut()) };
}

#[test]
fn success_does_not_clear_last_error() {
    let _g = fresh();
    assert_eq!(
        unsafe { ferrous_config_preset_delete(std::ptr::null()) },
        FERROUS_CONFIG_E_INVALID
    );
    let before = last_error();
    assert!(!before.is_empty());
    let (code, _) = call_out(|o| unsafe { ferrous_config_presets_json(o) });
    assert_eq!(code, 0);
    assert_eq!(last_error(), before);
}

#[test]
fn null_and_empty_arguments_are_rejected_everywhere() {
    let _g = fresh();
    let empty = c("");
    let ok = c("{}");
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_config_schema_json(std::ptr::null_mut()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_validate_json(std::ptr::null(), &mut out),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_validate_json(empty.as_ptr(), &mut out),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_validate_json(ok.as_ptr(), std::ptr::null_mut()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_presets_json(std::ptr::null_mut()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_save(std::ptr::null(), ok.as_ptr()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_save(ok.as_ptr(), std::ptr::null()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_save(empty.as_ptr(), ok.as_ptr()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_load(empty.as_ptr(), &mut out),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_delete(empty.as_ptr()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_import(std::ptr::null(), &mut out),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_preset_export(empty.as_ptr(), ok.as_ptr()),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_redact_json(std::ptr::null(), &mut out),
            FERROUS_CONFIG_E_INVALID
        );
        assert_eq!(
            ferrous_config_cleanup_json(false, std::ptr::null_mut()),
            FERROUS_CONFIG_E_INVALID
        );
    }
    assert!(out.is_null(), "no output on failure");
}

#[test]
fn invalid_utf8_is_rejected() {
    let bad = CString::new(vec![0xff, 0xfe, b'x']).unwrap();
    let mut out: *mut c_char = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_config_validate_json(bad.as_ptr(), &mut out) },
        FERROUS_CONFIG_E_INVALID
    );
    assert!(out.is_null());
}

#[test]
fn schema_json_parses_and_is_stable() {
    let (code, out) = call_out(|o| unsafe { ferrous_config_schema_json(o) });
    assert_eq!(code, 0);
    let a = out.unwrap();
    let v: Value = serde_json::from_str(&a).unwrap();
    assert_eq!(v["schema"], "ferrous.config.schema/1");
    let (_, b) = call_out(|o| unsafe { ferrous_config_schema_json(o) });
    assert_eq!(a, b.unwrap(), "same bytes every call");
}

// ---------------------------------------------------------------------------------- validator

#[test]
fn defaults_validate_with_no_errors() {
    let r = validate(&defaults());
    assert_eq!(r["ok"], true, "{r}");
}

#[test]
fn empty_patch_is_ok() {
    assert_eq!(validate(&json!({}))["ok"], true);
}

#[test]
fn non_object_documents_are_rejected() {
    for text in ["[]", "3", "\"x\"", "null", "{", ""] {
        if text.is_empty() {
            continue;
        }
        let s = c(text);
        let (code, out) = call_out(|o| unsafe { ferrous_config_validate_json(s.as_ptr(), o) });
        assert_eq!(code, 0, "{text}");
        let r: Value = serde_json::from_str(&out.unwrap()).unwrap();
        assert_eq!(r["ok"], false, "{text}");
    }
}

#[test]
fn type_errors_name_the_path() {
    let r = validate(&json!({"video": {"base_width": "wide"}}));
    assert_eq!(r["ok"], false);
    assert_eq!(errors_at(&r, "video.base_width"), ["type"]);
    let r = validate(&json!({"video": {"fps": "fast"}}));
    assert_eq!(errors_at(&r, "video.fps"), ["not_an_option"]);
    let r = validate(&json!({"stream": {"key": 5}}));
    assert_eq!(errors_at(&r, "stream.key"), ["type"]);
    let r = validate(&json!({"audio": {"input_device": true}}));
    assert!(!errors_at(&r, "audio.input_device").is_empty(), "{r}");
}

#[test]
fn range_errors_name_the_path() {
    let r = validate(&json!({"video": {"base_width": 99999}}));
    assert_eq!(errors_at(&r, "video.base_width"), ["out_of_range"]);
    let r = validate(&json!({"remote": {"port": 80}}));
    assert_eq!(errors_at(&r, "remote.port"), ["out_of_range"]);
    let r = validate(&json!({"replay": {"seconds": 1}}));
    assert_eq!(errors_at(&r, "replay.seconds"), ["out_of_range"]);
    let r = validate(&json!({"video": {"fps": 7.5}}));
    assert!(!errors_at(&r, "video.fps").is_empty());
}

#[test]
fn enum_errors_name_the_path() {
    let r = validate(&json!({"stream": {"encoder": {"rate_control": "turbo"}}}));
    assert_eq!(
        errors_at(&r, "stream.encoder.rate_control"),
        ["not_an_option"],
        "{r}"
    );
    let r = validate(&json!({"cpu_mode": "sometimes"}));
    assert_eq!(errors_at(&r, "cpu_mode"), ["not_an_option"]);
}

#[test]
fn unknown_fields_are_errors() {
    let r = validate(&json!({"video": {"warp_drive": 1}}));
    assert_eq!(errors_at(&r, "video.warp_drive"), ["unknown_field"]);
    let r = validate(&json!({"nonsense": 1}));
    assert_eq!(errors_at(&r, "nonsense"), ["unknown_field"]);
    // Registering the settings fields this build added must not turn the validator into "anything
    // goes": a near-miss of a real field and a made-up one under `ui` are still refused.
    let r = validate(&json!({"ui": {"not_a_real_setting": true}}));
    assert_eq!(
        errors_at(&r, "ui.not_a_real_setting"),
        ["unknown_field"],
        "{r}"
    );
    let r = validate(&json!({"ui": {"eric_animate": true}}));
    assert_eq!(errors_at(&r, "ui.eric_animate"), ["unknown_field"], "{r}");
    // The output mode is a real top-level field now, so a near-miss of its name is still refused.
    let r = validate(&json!({"outpt": "vertical"}));
    assert_eq!(errors_at(&r, "outpt"), ["unknown_field"], "{r}");
}

/// The output mode is a real setting with three named choices (not a raw enum dump).
#[test]
fn the_output_mode_validates_across_its_three_choices() {
    for mode in ["landscape", "vertical", "both"] {
        let r = validate(&json!({"output": mode}));
        assert_eq!(r["ok"], true, "{mode}: {r}");
    }
    let r = validate(&json!({"output": "portrait"}));
    assert_eq!(errors_at(&r, "output"), ["not_an_option"], "{r}");
}

/// A vertical primary output with no vertical canvas is a *warning* with the engine's own sentence,
/// so the user sees it before Start refuses; a profile that has the canvas is quiet.
#[test]
fn a_vertical_output_without_the_vertical_canvas_warns_with_the_engines_sentence() {
    let r = validate(&json!({"output": "vertical"}));
    let warnings = r["warnings"].as_array().unwrap();
    let w = warnings
        .iter()
        .find(|w| w["path"] == "output")
        .unwrap_or_else(|| panic!("no output warning: {r}"));
    assert_eq!(w["code"], "vertical_canvas_off");
    assert!(
        w["message"]
            .as_str()
            .unwrap()
            .contains("turn on the vertical canvas in Settings > Video"),
        "{w}"
    );
    assert_eq!(r["ok"], true, "a warning is not an error: {r}");

    // With the vertical canvas on, the same mode is clean.
    let r = validate(&json!({"output": "vertical", "video": {"vertical": [1080, 1920]}}));
    assert!(
        r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["path"] != "output"),
        "{r}"
    );
    // The other modes never warn about it.
    for mode in ["landscape", "both"] {
        let r = validate(&json!({"output": mode}));
        assert!(
            r["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .all(|w| w["path"] != "output"),
            "{mode}: {r}"
        );
    }
}

/// A profile's settings schema marker: this build's version and older ones validate (the core
/// migrates an older one on its next load); a newer one is refused with the version named, instead
/// of silently dropping the fields this build does not know.
#[test]
fn the_settings_schema_version_is_accepted_old_and_refused_new() {
    let current = ferrous_core::settings::SCHEMA_VERSION;
    // This build's own defaults carry the current marker and validate.
    let mut doc = defaults();
    assert_eq!(doc["schema_version"], current);
    assert_eq!(validate(&doc)["ok"], true);

    // A profile from before the marker (or an older one): accepted, nothing to say.
    doc["schema_version"] = json!(0);
    assert_eq!(validate(&doc)["ok"], true, "{}", validate(&doc));
    doc["schema_version"] = json!(current);
    assert_eq!(validate(&doc)["ok"], true);

    // A profile from a newer build: an explicit error naming both versions.
    doc["schema_version"] = json!(current + 1);
    let r = validate(&doc);
    assert_eq!(r["ok"], false);
    assert_eq!(errors_at(&r, "schema_version"), ["newer_version"], "{r}");
    let message = r["errors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == "schema_version")
        .unwrap()["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        message.contains(&format!("schema {}", current + 1))
            && message.contains(&format!("writes {current}")),
        "{message}"
    );

    // A marker of the wrong type is the typed model's error, not an unknown field.
    doc["schema_version"] = json!("one");
    let r = validate(&doc);
    assert_eq!(r["ok"], false);
    assert!(
        !errors_at(&r, "schema_version").contains(&"unknown_field".to_string()),
        "{r}"
    );
}

#[test]
fn cross_field_fps_must_be_in_the_allowed_set() {
    let r = validate(&json!({"video": {"fps": 59}}));
    assert_eq!(errors_at(&r, "video.fps"), ["not_an_option"], "{r}");
    for fps in [24, 25, 30, 48, 50, 60, 120, 144] {
        assert_eq!(
            validate(&json!({"video": {"fps": fps}}))["ok"],
            true,
            "{fps}"
        );
    }
}

#[test]
fn cross_field_dimensions_must_be_even() {
    let r = validate(&json!({"video": {"base_width": 1921}}));
    assert_eq!(errors_at(&r, "video.base_width"), ["odd_dimension"], "{r}");
    let r = validate(&json!({"video": {"output_height": 1081}}));
    assert_eq!(errors_at(&r, "video.output_height"), ["odd_dimension"]);
}

#[test]
fn cross_field_audio_track_within_the_track_count() {
    let r = validate(&json!({"stream": {"audio_track": 6}}));
    assert!(!errors_at(&r, "stream.audio_track").is_empty(), "{r}");
    assert_eq!(validate(&json!({"stream": {"audio_track": 5}}))["ok"], true);
}

#[test]
fn cross_field_record_audio_tracks_mask() {
    let r = validate(&json!({"record": {"audio_tracks": 0}}));
    assert!(!errors_at(&r, "record.audio_tracks").is_empty(), "{r}");
    let r = validate(&json!({"record": {"audio_tracks": 64}}));
    assert!(!errors_at(&r, "record.audio_tracks").is_empty());
    assert_eq!(
        validate(&json!({"record": {"audio_tracks": 63}}))["ok"],
        true
    );
}

#[test]
fn derived_sizes_larger_than_the_canvas() {
    let r = validate(&json!({"record": {"output_size": [3840, 2160]}}));
    assert_eq!(
        errors_at(&r, "record.output_size"),
        ["larger_than_canvas"],
        "{r}"
    );
    let r = validate(&json!({"links": [{"name": "a", "width": 3840, "height": 2160}]}));
    assert_eq!(
        errors_at(&r, "links[0].width"),
        ["larger_than_canvas"],
        "{r}"
    );
    let r = validate(
        &json!({"destinations": [{"name":"x","output_width": 3840, "output_height": 2160}]}),
    );
    assert_eq!(
        errors_at(&r, "destinations[0].output_width"),
        ["larger_than_canvas"],
        "{r}"
    );
}

#[test]
fn stream_key_is_a_warning_until_streaming_is_about_to_start() {
    let mut s = defaults();
    s["stream"]["server"] = json!("rtmp://live.example.com/app");
    s["stream"]["key"] = json!("");
    let r = validate(&s);
    assert_eq!(r["ok"], true, "{r}");
    assert!(r["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["path"] == "stream.key"));
    s["$context"] = json!({"streaming": true});
    let r = validate(&s);
    assert_eq!(r["ok"], false);
    assert_eq!(errors_at(&r, "stream.key"), ["key_required"]);
    s["stream"]["key"] = json!("live_abc");
    assert_eq!(validate(&s)["ok"], true);
}

#[test]
fn record_folder_is_required_when_recording_and_never_statted() {
    let mut s = defaults();
    s["record"]["folder"] = json!("");
    assert_eq!(validate(&s)["ok"], true);
    s["$context"] = json!({"recording": true});
    let r = validate(&s);
    assert_eq!(errors_at(&r, "record.folder"), ["folder_required"], "{r}");
    // A folder that does not exist is fine: no file system access.
    s["record"]["folder"] = json!("Z:\\definitely\\not\\here\\x");
    assert_eq!(validate(&s)["ok"], true);
}

#[test]
fn record_encoder_is_ignored_when_same_as_stream() {
    let mut s = defaults();
    s["record"]["same_as_stream"] = json!(true);
    s["record"]["encoder"]["bitrate_kbps"] = json!(1234);
    let r = validate(&s);
    assert!(
        r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "ignored_when_same_as_stream"),
        "{r}"
    );
}

#[test]
fn remote_network_access_needs_a_password() {
    let r = validate(&json!({"remote": {"enabled": true, "allow_network": true, "password": ""}}));
    assert_eq!(
        errors_at(&r, "remote.password"),
        ["password_required"],
        "{r}"
    );
}

#[test]
fn hotkeys_need_distinct_well_formed_combinations() {
    let h = |k: &str| json!({"keys": k, "action": "toggle_recording"});
    assert!(!errors_at(&validate(&json!({"hotkeys": [h("")]})), "hotkeys[0].keys").is_empty());
    assert!(!errors_at(
        &validate(&json!({"hotkeys": [h("Ctrl++R")]})),
        "hotkeys[0].keys"
    )
    .is_empty());
    let r = validate(&json!({"hotkeys": [h("Ctrl+R"), h("ctrl+r")]}));
    assert_eq!(errors_at(&r, "hotkeys[1].keys"), ["duplicate_keys"], "{r}");
}

#[test]
fn server_must_be_a_url() {
    let r = validate(&json!({"stream": {"server": "live.example.com"}}));
    assert_eq!(errors_at(&r, "stream.server"), ["server_scheme"], "{r}");
}

#[test]
fn validator_does_not_modify_or_create_anything() {
    let _g = fresh();
    let before: Vec<_> = std::fs::read_dir(env_dir()).unwrap().collect();
    let _ = validate(&defaults());
    assert_eq!(std::fs::read_dir(env_dir()).unwrap().count(), before.len());
}

// ------------------------------------------------------------------------------------ presets

fn save(name: &str, settings: &Value) -> i32 {
    let (n, s) = (c(name), c(&settings.to_string()));
    unsafe { ferrous_config_preset_save(n.as_ptr(), s.as_ptr()) }
}

fn list() -> Value {
    let (code, out) = call_out(|o| unsafe { ferrous_config_presets_json(o) });
    assert_eq!(code, 0);
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn names() -> Vec<String> {
    list()["presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn presets_crud_round_trip() {
    let _g = fresh();
    assert!(names().is_empty());
    let mut s = defaults();
    s["video"]["fps"] = json!(30);
    assert_eq!(save("Low latency", &s), 0, "{}", last_error());
    assert_eq!(save("Archive", &defaults()), 0);
    assert_eq!(names(), ["Low latency", "Archive"]);
    let n = c("low latency");
    let (code, out) = call_out(|o| unsafe { ferrous_config_preset_load(n.as_ptr(), o) });
    assert_eq!(code, 0, "case-insensitive lookup");
    let loaded: Value = serde_json::from_str(&out.unwrap()).unwrap();
    assert_eq!(loaded["video"]["fps"], 30);
    let d = c("ARCHIVE");
    assert_eq!(unsafe { ferrous_config_preset_delete(d.as_ptr()) }, 0);
    assert_eq!(names(), ["Low latency"]);
    assert_eq!(
        unsafe { ferrous_config_preset_delete(d.as_ptr()) },
        FERROUS_CONFIG_E_NOT_FOUND
    );
    let (code, _) = call_out(|o| unsafe { ferrous_config_preset_load(d.as_ptr(), o) });
    assert_eq!(code, FERROUS_CONFIG_E_NOT_FOUND);
}

#[test]
fn presets_listing_reports_the_store_path() {
    let _g = fresh();
    let p = list()["path"].as_str().unwrap().to_string();
    assert!(
        Path::new(&p).starts_with(env_dir()) && p.ends_with("settings-presets.json"),
        "{p}"
    );
    assert_eq!(list()["schema"], "ferrous.presets/1");
}

#[test]
fn preset_names_ignore_case_for_duplicates() {
    let _g = fresh();
    assert_eq!(save("Stream", &defaults()), 0);
    assert_eq!(save("STREAM", &defaults()), FERROUS_CONFIG_E_EXISTS);
    assert_eq!(save("  stream ", &defaults()), FERROUS_CONFIG_E_EXISTS);
    assert_eq!(names().len(), 1);
}

#[test]
fn preset_names_reject_traversal_and_junk() {
    let _g = fresh();
    for bad in [
        "../x",
        "a/b",
        "a\\b",
        "..",
        "a..b",
        "C:evil",
        "tab\there",
        "new\nline",
        "   ",
    ] {
        assert_eq!(save(bad, &defaults()), FERROUS_CONFIG_E_INVALID, "{bad:?}");
    }
    assert_eq!(save(&"x".repeat(65), &defaults()), FERROUS_CONFIG_E_INVALID);
    assert_eq!(save(&"x".repeat(64), &defaults()), 0);
    assert!(names().len() == 1);
}

#[test]
fn presets_never_store_secrets() {
    let _g = fresh();
    let mut s = defaults();
    s["stream"]["key"] = json!("live_SECRET");
    s["remote"]["password"] = json!("hunter2");
    assert_eq!(save("keys", &s), 0, "{}", last_error());
    let raw = std::fs::read_to_string(env_dir().join("settings-presets.json")).unwrap();
    assert!(!raw.contains("live_SECRET") && !raw.contains("hunter2"));
    let n = c("keys");
    let (_, out) = call_out(|o| unsafe { ferrous_config_preset_load(n.as_ptr(), o) });
    let loaded: Value = serde_json::from_str(&out.unwrap()).unwrap();
    assert_eq!(loaded["stream"]["key"], "");
}

#[test]
fn invalid_settings_are_not_saved() {
    let _g = fresh();
    let mut s = defaults();
    s["video"]["fps"] = json!(59);
    assert_eq!(save("bad", &s), FERROUS_CONFIG_E_INVALID);
    assert!(names().is_empty());
    assert!(
        !env_dir().join("settings-presets.json").exists(),
        "nothing written"
    );
}

#[test]
fn oversized_preset_is_rejected() {
    let _g = fresh();
    let mut s = defaults();
    s["stream"]["server"] = json!(format!("rtmp://{}", "a".repeat(300_000)));
    assert!(matches!(
        save("big", &s),
        FERROUS_CONFIG_E_TOO_LARGE | FERROUS_CONFIG_E_INVALID
    ));
    assert!(names().is_empty());
}

#[test]
fn live_settings_file_is_never_touched() {
    let _g = fresh();
    let live = env_dir().join("settings.json");
    std::fs::write(&live, "{\"keep\":\"me\"}").unwrap();
    assert_eq!(save("a", &defaults()), 0);
    let n = c("a");
    let _ = call_out(|o| unsafe { ferrous_config_preset_load(n.as_ptr(), o) });
    assert_eq!(unsafe { ferrous_config_preset_delete(n.as_ptr()) }, 0);
    assert_eq!(std::fs::read_to_string(&live).unwrap(), "{\"keep\":\"me\"}");
}

#[test]
fn corrupt_store_is_reported_and_left_alone() {
    let _g = fresh();
    let store = env_dir().join("settings-presets.json");
    std::fs::write(&store, "{ this is not json").unwrap();
    let (code, _) = call_out(|o| unsafe { ferrous_config_presets_json(o) });
    assert_eq!(code, FERROUS_CONFIG_E_CORRUPT);
    assert!(last_error().contains("not valid JSON"));
    assert_eq!(save("x", &defaults()), FERROUS_CONFIG_E_CORRUPT);
    let n = c("x");
    assert_eq!(
        unsafe { ferrous_config_preset_delete(n.as_ptr()) },
        FERROUS_CONFIG_E_CORRUPT
    );
    assert_eq!(
        std::fs::read_to_string(&store).unwrap(),
        "{ this is not json",
        "untouched"
    );
    assert!(!env_dir().join("settings-presets.json.tmp").exists());
}

#[test]
fn unknown_store_version_is_reported_and_left_alone() {
    let _g = fresh();
    let store = env_dir().join("settings-presets.json");
    let body = "{\"schema\":\"ferrous.presets/2\",\"presets\":[]}";
    std::fs::write(&store, body).unwrap();
    let (code, _) = call_out(|o| unsafe { ferrous_config_presets_json(o) });
    assert_eq!(code, FERROUS_CONFIG_E_VERSION);
    assert_eq!(save("x", &defaults()), FERROUS_CONFIG_E_VERSION);
    assert_eq!(std::fs::read_to_string(&store).unwrap(), body);
}

#[test]
fn oversized_store_is_reported_and_left_alone() {
    let _g = fresh();
    let store = env_dir().join("settings-presets.json");
    std::fs::write(&store, vec![b' '; 5 * 1024 * 1024]).unwrap();
    let (code, _) = call_out(|o| unsafe { ferrous_config_presets_json(o) });
    assert_eq!(code, FERROUS_CONFIG_E_TOO_LARGE);
    assert_eq!(std::fs::metadata(&store).unwrap().len(), 5 * 1024 * 1024);
}

#[test]
fn write_is_atomic_and_leaves_no_partial_file() {
    let _g = fresh();
    for i in 0..5 {
        assert_eq!(save(&format!("p{i}"), &defaults()), 0);
        let mut entries: Vec<String> = std::fs::read_dir(env_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            ["settings-presets.json"],
            "no .tmp left after a save"
        );
        let raw = std::fs::read_to_string(env_dir().join("settings-presets.json")).unwrap();
        let v: Value = serde_json::from_str(&raw).expect("the store is always complete JSON");
        assert_eq!(v["presets"].as_array().unwrap().len(), i + 1);
    }
}

#[test]
fn export_then_import_round_trips_between_installs() {
    let _g = fresh();
    let mut s = defaults();
    s["video"]["fps"] = json!(50);
    assert_eq!(save("Shared", &s), 0);
    let file = scratch("export").join("shared.json");
    let (p, n) = (c(file.to_str().unwrap()), c("shared"));
    assert_eq!(
        unsafe { ferrous_config_preset_export(p.as_ptr(), n.as_ptr()) },
        0,
        "{}",
        last_error()
    );
    let exported: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(exported["schema"], "ferrous.presets/1");
    // Delete locally, then import it back.
    assert_eq!(unsafe { ferrous_config_preset_delete(n.as_ptr()) }, 0);
    let (code, out) = call_out(|o| unsafe { ferrous_config_preset_import(p.as_ptr(), o) });
    assert_eq!(code, 0, "{}", last_error());
    assert_eq!(
        serde_json::from_str::<Value>(&out.unwrap()).unwrap(),
        json!(["Shared"])
    );
    let (_, out) = call_out(|o| unsafe { ferrous_config_preset_load(n.as_ptr(), o) });
    assert_eq!(
        serde_json::from_str::<Value>(&out.unwrap()).unwrap()["video"]["fps"],
        50
    );
}

#[test]
fn import_into_a_name_clash_changes_nothing() {
    let _g = fresh();
    assert_eq!(save("Shared", &defaults()), 0);
    let file = scratch("clash").join("s.json");
    let (p, n) = (c(file.to_str().unwrap()), c("Shared"));
    assert_eq!(
        unsafe { ferrous_config_preset_export(p.as_ptr(), n.as_ptr()) },
        0
    );
    let before = std::fs::read(env_dir().join("settings-presets.json")).unwrap();
    let (code, out) = call_out(|o| unsafe { ferrous_config_preset_import(p.as_ptr(), o) });
    assert_eq!(code, FERROUS_CONFIG_E_EXISTS);
    assert!(out.is_none());
    assert_eq!(
        std::fs::read(env_dir().join("settings-presets.json")).unwrap(),
        before
    );
}

#[test]
fn import_version_mismatch_and_garbage() {
    let _g = fresh();
    let dir = scratch("imp");
    let cases = [
        (
            "v2.json",
            "{\"schema\":\"ferrous.presets/2\",\"presets\":[]}",
            FERROUS_CONFIG_E_VERSION,
        ),
        ("junk.json", "not json at all", FERROUS_CONFIG_E_INVALID),
        (
            "other.json",
            "{\"schema\":\"something.else/1\"}",
            FERROUS_CONFIG_E_INVALID,
        ),
        (
            "empty.json",
            "{\"schema\":\"ferrous.presets/1\",\"presets\":[]}",
            FERROUS_CONFIG_E_INVALID,
        ),
        (
            "evil.json",
            "{\"schema\":\"ferrous.presets/1\",\"presets\":[{\"name\":\"../x\",\"settings\":{}}]}",
            FERROUS_CONFIG_E_INVALID,
        ),
    ];
    for (file, body, want) in cases {
        let path = dir.join(file);
        std::fs::write(&path, body).unwrap();
        let p = c(path.to_str().unwrap());
        let (code, _) = call_out(|o| unsafe { ferrous_config_preset_import(p.as_ptr(), o) });
        assert_eq!(code, want, "{file}: {}", last_error());
    }
    assert!(names().is_empty());
    let missing = c(dir.join("nope.json").to_str().unwrap());
    let (code, _) = call_out(|o| unsafe { ferrous_config_preset_import(missing.as_ptr(), o) });
    assert_eq!(code, FERROUS_CONFIG_E_NOT_FOUND);
}

#[test]
fn oversized_import_is_refused() {
    let _g = fresh();
    let path = scratch("big").join("big.json");
    std::fs::write(&path, vec![b' '; 2 * 1024 * 1024]).unwrap();
    let p = c(path.to_str().unwrap());
    let (code, _) = call_out(|o| unsafe { ferrous_config_preset_import(p.as_ptr(), o) });
    assert_eq!(code, FERROUS_CONFIG_E_TOO_LARGE);
}

#[test]
fn cannot_export_over_the_store() {
    let _g = fresh();
    assert_eq!(save("a", &defaults()), 0);
    let (p, n) = (
        c(env_dir().join("settings-presets.json").to_str().unwrap()),
        c("a"),
    );
    assert_eq!(
        unsafe { ferrous_config_preset_export(p.as_ptr(), n.as_ptr()) },
        FERROUS_CONFIG_E_INVALID
    );
}

#[test]
fn concurrent_saves_do_not_lose_presets() {
    let _g = fresh();
    let handles: Vec<_> = (0..8)
        .map(|i| std::thread::spawn(move || save(&format!("t{i}"), &defaults())))
        .collect();
    for h in handles {
        assert_eq!(h.join().unwrap(), 0);
    }
    assert_eq!(names().len(), 8);
}

// ----------------------------------------------------------------------------------- redaction

fn redact(v: &Value) -> Value {
    let s = c(&v.to_string());
    let (code, out) = call_out(|o| unsafe { ferrous_config_redact_json(s.as_ptr(), o) });
    assert_eq!(code, 0, "{}", last_error());
    serde_json::from_str(&out.unwrap()).unwrap()
}

#[test]
fn redaction_removes_the_stream_key_and_nothing_else() {
    let mut s = defaults();
    s["stream"]["key"] = json!("live_123456");
    s["remote"]["password"] = json!("hunter2");
    s["destinations"] =
        json!([{"name": "Kick", "server": "rtmp://u:p@x.example/app?k=1", "key": "kk"}]);
    s["links"] = json!([{"name": "PC2", "pin": "4321"}]);
    let r = redact(&s);
    let out = &r["settings"];
    assert_eq!(out["stream"]["key"], "<redacted>");
    assert_eq!(out["remote"]["password"], "<redacted>");
    assert_eq!(out["destinations"][0]["key"], "<redacted>");
    assert_eq!(out["links"][0]["pin"], "<redacted>");
    assert!(!out.to_string().contains("u:p@"), "URL userinfo removed");
    let redacted: Vec<&str> = r["redacted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for p in [
        "stream.key",
        "remote.password",
        "destinations[0].key",
        "links[0].pin",
        "destinations[0].server",
    ] {
        assert!(redacted.contains(&p), "{p} in {redacted:?}");
    }
    // Everything else is byte-identical after re-parse: put the secrets back and compare.
    let mut back = out.clone();
    back["stream"]["key"] = s["stream"]["key"].clone();
    back["remote"]["password"] = s["remote"]["password"].clone();
    back["destinations"][0]["key"] = s["destinations"][0]["key"].clone();
    back["destinations"][0]["server"] = s["destinations"][0]["server"].clone();
    back["links"][0]["pin"] = s["links"][0]["pin"].clone();
    assert_eq!(
        serde_json::to_string(&back).unwrap(),
        serde_json::to_string(&s).unwrap()
    );
}

#[test]
fn redaction_of_default_settings_changes_nothing_when_no_secret_is_set() {
    let s = defaults();
    let r = redact(&s);
    assert_eq!(r["settings"], s);
    assert_eq!(r["redacted"], json!([]));
}

#[test]
fn hotkey_keys_are_not_secrets() {
    let mut s = defaults();
    s["hotkeys"] = json!([{"keys": "Ctrl+Shift+R", "action": "toggle_recording"}]);
    let r = redact(&s);
    assert_eq!(r["settings"]["hotkeys"][0]["keys"], "Ctrl+Shift+R");
}

#[test]
fn redact_rejects_non_objects() {
    for t in ["[]", "3", "not json"] {
        let s = c(t);
        let mut out: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_config_redact_json(s.as_ptr(), &mut out) },
            FERROUS_CONFIG_E_INVALID,
            "{t}"
        );
        assert!(out.is_null());
    }
}

// -------------------------------------------------------------------------------------- cleanup

fn cleanup(include_temp: bool) -> Value {
    let (code, out) = call_out(|o| unsafe { ferrous_config_cleanup_json(include_temp, o) });
    assert_eq!(code, 0);
    serde_json::from_str(&out.unwrap()).unwrap()
}

fn category<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no {id}"))
}

#[test]
fn cleanup_lists_the_expected_categories() {
    let _g = fresh();
    let v = cleanup(false);
    let ids: Vec<&str> = v["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    for id in [
        "profiles",
        "settings",
        "collections",
        "presets",
        "logs",
        "caches",
        "accounts",
        "recordings",
        "screenshots",
        "sounds",
        "plugins",
    ] {
        assert!(ids.contains(&id), "{id} in {ids:?}");
    }
    assert!(!ids.contains(&"temp"));
    assert!(cleanup(true)["categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == "temp"));
    for c in v["categories"].as_array().unwrap() {
        for key in [
            "id",
            "label",
            "paths",
            "exists",
            "bytes",
            "deletable",
            "protected",
            "reason",
        ] {
            assert!(c.get(key).is_some(), "{} lacks {key}", c["id"]);
        }
    }
}

#[test]
fn recordings_and_output_paths_are_protected_and_never_deletable() {
    let _g = fresh();
    let rec = scratch("rec");
    std::fs::write(rec.join("take1.mkv"), b"video").unwrap();
    let mut live = defaults();
    live["record"]["folder"] = json!(rec.to_string_lossy());
    std::fs::write(env_dir().join("settings.json"), live.to_string()).unwrap();
    std::fs::create_dir_all(env_dir().join("profiles")).unwrap();
    let other = scratch("rec2");
    let mut p = defaults();
    p["record"]["folder"] = json!(other.to_string_lossy());
    std::fs::write(
        env_dir().join("profiles").join("Stream.json"),
        p.to_string(),
    )
    .unwrap();

    let v = cleanup(true);
    let recordings = category(&v, "recordings");
    assert_eq!(recordings["protected"], true);
    assert_eq!(recordings["deletable"], false);
    let paths: Vec<&str> = recordings["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert!(
        paths.contains(&rec.to_str().unwrap()) && paths.contains(&other.to_str().unwrap()),
        "{paths:?}"
    );
    for id in ["screenshots", "sounds", "plugins"] {
        let c = category(&v, id);
        assert_eq!(
            (c["protected"].as_bool(), c["deletable"].as_bool()),
            (Some(true), Some(false)),
            "{id}"
        );
    }
    // No deletable category may contain, equal or sit inside any protected path.
    let protected: Vec<PathBuf> = v["categories"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["protected"] == true)
        .flat_map(|c| {
            c["paths"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| PathBuf::from(p.as_str().unwrap()))
        })
        .collect();
    for c in v["categories"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["deletable"] == true)
    {
        for p in c["paths"].as_array().unwrap() {
            let p = PathBuf::from(p.as_str().unwrap());
            for q in &protected {
                assert!(
                    !p.starts_with(q) && !q.starts_with(&p),
                    "{} overlaps protected {}",
                    p.display(),
                    q.display()
                );
            }
        }
    }
    assert!(
        rec.join("take1.mkv").exists(),
        "the manifest deletes nothing"
    );
}

#[test]
fn a_recording_folder_inside_the_config_folder_demotes_what_contains_it() {
    let _g = fresh();
    let mut live = defaults();
    live["record"]["folder"] = json!(env_dir().join("profiles").join("clips").to_string_lossy());
    std::fs::write(env_dir().join("settings.json"), live.to_string()).unwrap();
    std::fs::create_dir_all(env_dir().join("profiles").join("clips")).unwrap();
    let v = cleanup(false);
    let profiles = category(&v, "profiles");
    assert_eq!(profiles["deletable"], false);
    assert!(profiles["reason"].as_str().unwrap().contains("protected"));
    assert_eq!(
        category(&v, "logs")["deletable"],
        true,
        "unrelated categories stay deletable"
    );
}

#[test]
fn cleanup_measures_deletable_categories_only() {
    let _g = fresh();
    std::fs::write(env_dir().join("ferrous-studio.log"), vec![0u8; 1000]).unwrap();
    std::fs::write(env_dir().join("crash-1.txt"), vec![0u8; 24]).unwrap();
    let v = cleanup(false);
    let logs = category(&v, "logs");
    assert_eq!(logs["exists"], true);
    assert_eq!(logs["bytes"], 1024);
    assert!(
        category(&v, "recordings")["bytes"].is_null(),
        "recordings are never measured"
    );
    assert_eq!(category(&v, "presets")["exists"], false);
}

#[test]
fn cleanup_is_read_only() {
    let _g = fresh();
    std::fs::write(env_dir().join("ferrous-studio.log"), "x").unwrap();
    let before: Vec<_> = std::fs::read_dir(env_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let _ = cleanup(true);
    let after: Vec<_> = std::fs::read_dir(env_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
    assert!(env_dir().join("ferrous-studio.log").exists());
}

// -------------------------------------------------------------------------------------- misc

#[test]
fn config_dir_matches_ferrous_core() {
    let _g = fresh();
    // The presets list reports the folder this crate resolves; it must be the one core uses.
    let listed = list()["path"].as_str().unwrap().to_string();
    let core = ferrous_core::paths::config_dir().join("settings-presets.json");
    assert_eq!(Path::new(&listed), core);
}

#[test]
fn json_output_sizes_stay_bounded() {
    let (_, schema) = call_out(|o| unsafe { ferrous_config_schema_json(o) });
    let n = schema.unwrap().len();
    assert!((10_000..400_000).contains(&n), "schema is {n} bytes");
}
