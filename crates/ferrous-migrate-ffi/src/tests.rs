use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ferrous_core::{SceneCollection, Settings};
use serde_json::Value;

use crate::*;

// ---- fixtures --------------------------------------------------------------------------------

const SETTINGS_REALISTIC: &str = include_str!("../tests/fixtures/settings_realistic.json");
const SETTINGS_MISSING: &str = include_str!("../tests/fixtures/settings_missing_keys.json");
const SETTINGS_WRONG: &str = include_str!("../tests/fixtures/settings_unknown_wrong.json");
const SETTINGS_NEWER: &str = include_str!("../tests/fixtures/settings_newer.json");
const SETTINGS_CORRUPT: &str = include_str!("../tests/fixtures/settings_corrupt.json");
const COLLECTION_NESTED: &str = include_str!("../tests/fixtures/collection_nested.json");
const COLLECTION_SIMPLE: &str = include_str!("../tests/fixtures/collection_simple.json");
const COLLECTION_CORRUPT: &str = include_str!("../tests/fixtures/collection_corrupt.json");
const LAYOUT_TABS: &str = include_str!("../tests/fixtures/layout_tabs_floating.ron");
const LAYOUT_HEAP: &str = include_str!("../tests/fixtures/layout_legacy_heap.ron");
const LAYOUT_GARBAGE: &str = include_str!("../tests/fixtures/layout_garbage.ron");

/// Every secret the fixtures contain. None may appear in a plan or a report.
const SECRETS: [&str; 6] = [
    "LEGACY-STREAM-KEY-7f3a9c",
    "LEGACY-DEST-KEY-b81d",
    "LEGACY-REMOTE-PW-q9",
    "LEGACY-PIN-4471",
    "LEGACY-LINK-PIN-88",
    "LEGACY-MISSING-KEY-1",
];

static ENV: Mutex<()> = Mutex::new(());

fn tmp(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!(
        "ferrous-migrate-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn put(dir: &Path, rel: &str, text: &str) -> PathBuf {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    p
}

/// A config folder as the egui shell leaves it.
fn legacy_dir() -> PathBuf {
    let d = tmp("legacy");
    put(
        &d,
        "active.json",
        r#"{"profile":"Default","collection":"Default"}"#,
    );
    put(&d, "profiles/Default.json", SETTINGS_REALISTIC);
    put(&d, "profiles/Broken.json", SETTINGS_CORRUPT);
    put(&d, "collections/Default.json", COLLECTION_NESTED);
    d
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|x| x.as_str().unwrap_or("").to_string())
        .collect()
}

fn settings_of(text: &str) -> settings::Converted {
    settings::convert(text).unwrap_or_else(|r| panic!("{}", r.message))
}

fn snapshot(dir: &Path) -> Vec<(String, u64, Vec<u8>)> {
    fn walk(d: &Path, out: &mut Vec<(String, u64, Vec<u8>)>, base: &Path) {
        let mut v: Vec<_> = std::fs::read_dir(d).unwrap().flatten().collect();
        v.sort_by_key(|e| e.file_name());
        for e in v {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out, base);
            } else {
                let m = std::fs::metadata(&p).unwrap();
                let t = m
                    .modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos() as u64;
                out.push((
                    p.strip_prefix(base).unwrap().to_string_lossy().into_owned(),
                    t,
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out, dir);
    out
}

// ---- discovery -------------------------------------------------------------------------------

#[test]
fn discovery_distinguishes_missing_from_invalid() {
    let d = legacy_dir();
    let v = plan::discover(&d);
    assert_eq!(v["schema"], "ferrous.migrate.discovery/1");
    assert_eq!(v["config_dir_exists"], true);
    assert_eq!(v["active"]["profile"], "Default");
    assert_eq!(v["active"]["parse"], "ok");

    let by = |name: &str| {
        v["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(by("Default")["parse"], "ok");
    assert_eq!(by("Default")["active"], true);
    assert_eq!(by("Default")["layout"], "ok");
    assert!(by("Default")["size"].as_u64().unwrap() > 1000);
    assert!(by("Default")["modified"].as_str().unwrap().ends_with('Z'));
    assert_eq!(by("Broken")["parse"], "invalid");
    assert!(by("Broken")["detail"]
        .as_str()
        .unwrap()
        .contains("not valid JSON"));
    assert_eq!(by("Broken")["layout"], "invalid");
    assert_eq!(v["collections"][0]["parse"], "ok");
    assert_eq!(v["layouts"].as_array().unwrap().len(), 2);
}

#[test]
fn discovery_of_nothing_is_a_normal_result() {
    let d = tmp("empty");
    let v = plan::discover(&d);
    assert_eq!(v["settings"], serde_json::json!([]));
    assert_eq!(v["collections"], serde_json::json!([]));
    assert_eq!(v["active"]["parse"], "missing");
    // A folder that does not exist is also fine, and stays absent.
    let gone = d.join("nope");
    let v = plan::discover(&gone);
    assert_eq!(v["config_dir_exists"], false);
    assert!(!gone.exists(), "discovery must not create the folder");
}

#[test]
fn discovery_sees_the_pre_profile_files_and_a_missing_layout() {
    let d = tmp("pre");
    put(&d, "settings.json", SETTINGS_MISSING);
    put(&d, "scenes.json", COLLECTION_SIMPLE);
    let v = plan::discover(&d);
    assert_eq!(v["settings"][0]["role"], "preprofile");
    assert_eq!(v["settings"][0]["layout"], "missing");
    assert_eq!(v["collections"][0]["role"], "preprofile");
    // And nothing was renamed into profiles/ (Library::open would have done so).
    assert!(d.join("settings.json").is_file() && !d.join("profiles").exists());
}

#[test]
fn rfc3339_is_right() {
    assert_eq!(io::rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(io::rfc3339(951_827_696), "2000-02-29T12:34:56Z");
    assert_eq!(io::rfc3339(1_796_347_572), "2026-12-04T01:26:12Z");
}

// ---- settings --------------------------------------------------------------------------------

#[test]
fn realistic_settings_convert_and_reserialise_stably() {
    let c = settings_of(SETTINGS_REALISTIC);
    // Secrets and user values survive into the data to apply.
    assert_eq!(c.settings.stream.key, "LEGACY-STREAM-KEY-7f3a9c");
    assert_eq!(c.settings.destinations[0].key, "LEGACY-DEST-KEY-b81d");
    assert_eq!(c.settings.remote.password, "LEGACY-REMOTE-PW-q9");
    assert_eq!(c.settings.links[0].pin, "LEGACY-PIN-4471");
    assert_eq!(c.settings.hotkeys.len(), 3);
    assert_eq!(c.settings.stream.encoder.bitrate_kbps, 6500);
    // The report lists what was dropped, by path.
    assert_eq!(c.unknown, ["obs_compat_mode", "video.legacy_scaler"]);
    assert_eq!(
        c.converted,
        [(
            "ui.reduce_motion".to_string(),
            "folded into ui.motion (Animations: Off)".to_string()
        )]
    );
    assert!(
        c.adjusted.contains(&"ui.theme".to_string()),
        "{:?}",
        c.adjusted
    );
    assert_eq!(c.settings.ui.theme, "glass");
    assert_eq!(c.settings.ui.motion, 0);
    assert!(c.invalid.is_empty());
    // The JSON deserialises into Settings and re-serialises byte for byte.
    let v = serde_json::to_value(&c.settings).unwrap();
    let back: Settings = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(back, c.settings);
    assert_eq!(serde_json::to_value(&back).unwrap(), v);
}

#[test]
fn missing_keys_take_current_defaults() {
    let c = settings_of(SETTINGS_MISSING);
    assert_eq!(c.settings.video.fps, 30);
    assert_eq!(c.settings.stream.key, "LEGACY-MISSING-KEY-1");
    let d = Settings::default();
    assert_eq!(c.settings.video.base_width, d.video.base_width);
    assert_eq!(c.settings.stream.server, d.stream.server);
    assert_eq!(c.settings.ui.theme, d.ui.theme);
    assert!(c.unknown.is_empty());
    // Absent objects are listed once, not per child; present objects list their missing children.
    for p in [
        "audio",
        "record",
        "ui",
        "remote",
        "video.base_width",
        "stream.server",
    ] {
        assert!(
            c.defaulted.contains(&p.to_string()),
            "{p} in {:?}",
            c.defaulted
        );
    }
    assert!(!c.defaulted.iter().any(|p| p.starts_with("audio.")));
}

#[test]
fn unknown_keys_and_wrong_types_are_reported_by_path() {
    let c = settings_of(SETTINGS_WRONG);
    assert_eq!(c.unknown, ["future_feature", "video.mystery"]);
    // Wrong type or missing required field: dropped to the default, reported with the file's index.
    assert_eq!(
        c.invalid,
        [
            "hotkeys[0]",
            "stream.service",
            "ui.simple_mode",
            "video.fps"
        ]
    );
    assert_eq!(c.settings.video.fps, Settings::default().video.fps);
    assert_eq!(c.settings.video.base_width, 1280);
    assert_eq!(
        c.settings.stream.service,
        Settings::default().stream.service
    );
    assert_eq!(c.settings.stream.key, "LEGACY-WRONGTYPE-KEY-2");
    assert_eq!(c.settings.hotkeys.len(), 1);
    assert_eq!(c.settings.hotkeys[0].keys, "F2");
    // The old theme id is migrated the way the egui shell does.
    assert_eq!(c.settings.ui.theme, "glass");
    // Nothing echoes a value.
    let r = c.report().to_string();
    assert!(!r.contains("sixty") && !r.contains("LEGACY"));
}

#[test]
fn a_newer_version_is_refused_not_guessed() {
    let e = settings::convert(SETTINGS_NEWER).err().unwrap();
    assert_eq!(e.code, FERROUS_MIGRATE_E_VERSION);
    assert!(e.message.contains("newer Ferrous") && e.message.contains("revision 3"));
    assert!(!e.message.contains("LEGACY"));
}

/// The settings schema marker survives the round-trip: a document at this build's version comes out
/// at the same version, with no session note (`Settings::migration`) anywhere in the output.
///
/// This used to write `"schema_version": 1` and assert 1 everywhere. The marker is now 3 (the output
/// mode arrived with v2), so a v1 document is no longer "already current": that case moved to
/// `a_v1_profile_gets_the_output_mode_the_rule_derives`, and this test uses this build's version.
#[test]
fn the_settings_schema_version_survives_the_round_trip() {
    let current = ferrous_core::settings::SCHEMA_VERSION;
    let text =
        format!(r#"{{"schema_version":{current},"video":{{"gpu_preview":false,"fps":30}}}}"#);
    let c = settings_of(&text);
    assert_eq!(c.schema_version, current);
    assert!(c.migrated.is_empty(), "nothing to migrate at this version");
    let out = serde_json::to_value(&c.settings).unwrap();
    assert_eq!(out["schema_version"], current);
    assert!(
        out.get("migration").is_none(),
        "the session note is never carried"
    );
    // And the report says the same thing.
    let report = c.report();
    assert_eq!(report["schema_version"], current);
    assert_eq!(report["current_schema_version"], serde_json::json!(current));
}

/// A profile from before the marker is brought to this build's version by the **same** step the egui
/// shell runs: the converted settings are byte-identical to what `Settings::load_or_default` makes of
/// the same file, and the moved values are listed for the consent dialog.
///
/// v2 added `output`; the old assertion listed only `video.gpu_preview` and `ui.preview_max_fps`,
/// which was right while the marker was 1. The fixture has no vertical canvas, so the migration's
/// rule derives `Landscape` (see `a_v1_profile_gets_the_output_mode_the_rule_derives` for `Both`).
#[test]
fn a_v0_profile_is_migrated_the_same_way_the_core_does() {
    let c = settings_of(SETTINGS_REALISTIC);
    assert_eq!(c.schema_version, 0, "the fixture predates the marker");
    let paths: Vec<&str> = c.migrated.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "video.gpu_preview",
            "ui.preview_max_fps",
            "output",
            "video.gpu_priority"
        ]
    );

    // The egui shell's own load of the same bytes.
    let dir = tmp("parity");
    let path = put(&dir, "Default.json", SETTINGS_REALISTIC);
    let core = Settings::load_or_default(&path);
    assert_eq!(
        serde_json::to_value(&c.settings).unwrap(),
        serde_json::to_value(&core).unwrap(),
        "the Qt import applies exactly the profile the egui shell would run with"
    );
    assert!(c.settings.video.gpu_preview);
    assert_eq!(c.settings.ui.preview_max_fps, 30);
    assert_eq!(
        c.settings.output,
        ferrous_core::OutputMode::Landscape,
        "no vertical canvas and no companion file: a landscape primary"
    );
    assert_eq!(
        c.settings.schema_version,
        ferrous_core::settings::SCHEMA_VERSION
    );

    // A second conversion of the converted output reports nothing and changes nothing.
    let again = settings_of(&serde_json::to_string(&c.settings).unwrap());
    assert!(again.migrated.is_empty() && again.adjusted.is_empty());
    assert_eq!(again.schema_version, c.settings.schema_version);
    assert_eq!(
        serde_json::to_value(&again.settings).unwrap(),
        serde_json::to_value(&c.settings).unwrap()
    );
}

/// v1 -> v2: the output mode is derived from what the old profile actually did (the rule, not the
/// field names). A vertical canvas **and** `record.vertical_too` meant "one landscape file and a
/// vertical twin", which is `Both`; everything else was a landscape primary. The marker round-trips
/// and a v2 document is untouched.
#[test]
fn a_v1_profile_gets_the_output_mode_the_rule_derives() {
    // Vertical canvas + a companion file: Both.
    let c = settings_of(
        r#"{"schema_version":1,"video":{"vertical":[1080,1920]},"record":{"vertical_too":true}}"#,
    );
    assert_eq!(c.schema_version, 1);
    assert_eq!(c.settings.output, ferrous_core::OutputMode::Both);
    assert_eq!(c.migrated.len(), 1, "{:?}", c.migrated);
    assert_eq!(c.migrated[0].0, "output");
    assert!(
        c.migrated[0]
            .1
            .contains("landscape primary and its vertical companion")
            && c.migrated[0].1.contains("now both"),
        "{}",
        c.migrated[0].1
    );
    assert_eq!(serde_json::to_value(&c.settings).unwrap()["output"], "both");

    // A vertical canvas alone (a vertical destination or an unused companion): still landscape.
    let c = settings_of(r#"{"schema_version":1,"video":{"vertical":[1080,1920]}}"#);
    assert_eq!(c.settings.output, ferrous_core::OutputMode::Landscape);
    assert_eq!(c.migrated.len(), 1);
    assert_eq!(c.migrated[0].0, "output");
    assert!(
        c.migrated[0].1.contains("landscape primary"),
        "{}",
        c.migrated[0].1
    );

    // Neither: landscape.
    let c = settings_of(r#"{"schema_version":1,"video":{"fps":60}}"#);
    assert_eq!(c.settings.output, ferrous_core::OutputMode::Landscape);
    assert_eq!(
        c.settings.schema_version,
        ferrous_core::settings::SCHEMA_VERSION
    );

    // A v2 document moves to the current marker: its mode is kept and no value is reported.
    let current = ferrous_core::settings::SCHEMA_VERSION;
    let c =
        settings_of(r#"{"schema_version":2,"output":"vertical","video":{"vertical":[1080,1920]}}"#);
    assert_eq!(c.schema_version, 2, "the version the file was written at");
    assert_eq!(c.settings.schema_version, current);
    assert_eq!(c.settings.output, ferrous_core::OutputMode::Vertical);
    assert!(c.migrated.is_empty(), "{:?}", c.migrated);
    assert_eq!(
        serde_json::to_value(&c.settings).unwrap()["schema_version"],
        current
    );
    assert_eq!(
        serde_json::to_value(&c.settings).unwrap()["output"],
        "vertical"
    );
}

/// A profile from a newer settings schema is refused, not reinterpreted: this converter drops the
/// fields it does not know, which is the loss `Settings::load_or_default` refuses to risk.
#[test]
fn a_newer_settings_schema_is_refused() {
    let e = settings::convert(r#"{"schema_version":99,"video":{"fps":30}}"#)
        .err()
        .unwrap();
    assert_eq!(e.code, FERROUS_MIGRATE_E_VERSION);
    assert!(e.message.contains("settings schema 99"), "{}", e.message);
}

#[test]
fn corrupt_and_non_object_settings_are_refused() {
    let e = settings::convert(SETTINGS_CORRUPT).err().unwrap();
    assert_eq!(e.code, FERROUS_MIGRATE_E_CORRUPT);
    assert_eq!(
        settings::convert("[1,2]").err().unwrap().code,
        FERROUS_MIGRATE_E_CORRUPT
    );
    assert_eq!(
        settings::convert("").err().unwrap().code,
        FERROUS_MIGRATE_E_CORRUPT
    );
}

#[test]
fn conversions_are_idempotent_and_reach_a_fixed_point() {
    let a = plan::convert_settings(
        Some(put(&tmp("idem"), "s.json", SETTINGS_REALISTIC)),
        &tmp("cfg"),
    );
    let dir = tmp("idem2");
    let p = put(&dir, "s.json", SETTINGS_REALISTIC);
    let first = plan::convert_settings(Some(p.clone()), &dir)
        .ok()
        .unwrap()
        .to_string();
    let second = plan::convert_settings(Some(p), &dir)
        .ok()
        .unwrap()
        .to_string();
    assert_eq!(first, second, "same input, same bytes");
    drop(a);
    // Feeding the output back changes nothing and reports nothing.
    let out: Value = serde_json::from_str(&first).unwrap();
    let again = settings_of(&out["settings"].to_string());
    assert_eq!(
        serde_json::to_value(&again.settings).unwrap(),
        out["settings"]
    );
    assert!(again.unknown.is_empty() && again.defaulted.is_empty() && again.invalid.is_empty());
    assert!(again.adjusted.is_empty() && again.converted.is_empty());
}

// ---- collection ------------------------------------------------------------------------------

#[test]
fn collection_preserves_ids_and_flags_every_skipped_source() {
    let c = collection::convert(COLLECTION_NESTED).ok().unwrap();
    let ids: Vec<u64> = c
        .collection
        .scenes
        .iter()
        .flat_map(|s| s.items.iter().map(|i| i.id))
        .collect();
    assert_eq!(ids, [1, 2, 3, 6, 9, 7], "ids kept, in file order");

    let skipped: Vec<(u64, &str, &str)> = c
        .skipped
        .iter()
        .map(|s| (s.id.unwrap(), s.kind.as_str(), s.scene.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [
            (4, "hologram", "Game"),
            (5, "clone", "Game"),
            (8, "display_capture", "Game")
        ]
    );
    assert!(c.skipped[0]
        .reason
        .contains("\"hologram\" is not supported"));
    assert!(c.skipped[1].reason.contains("clones source 4"));
    assert!(c.skipped[2].reason.contains("malformed"));
    // Their original positions are reported, not the shifted ones.
    assert_eq!(
        c.skipped.iter().map(|s| s.item_index).collect::<Vec<_>>(),
        [3, 4, 6]
    );

    assert_eq!(c.unknown, ["scenes[0].items[0].legacy_flag"]);
    assert!(c.next_id_repaired);
    assert_eq!(c.collection.current, 1, "out-of-range live scene clamped");
    assert!(c.warnings.iter().any(|w| w.contains("Nowhere")));
    // The nested scene source is kept, with its target.
    assert!(matches!(
        &c.collection.scenes[0].items[1].source,
        ferrous_core::SourceConfig::Scene { name } if name == "Overlay"
    ));
    // Ids stay unique and the counter is past them.
    let v = serde_json::to_value(&c.collection).unwrap();
    assert!(v["next_id"].as_u64().unwrap() > 9);
    // Round trip.
    let back: SceneCollection = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&back).unwrap(), v);
    assert_eq!(c.counts(), (2, 6, 0, 0));
}

#[test]
fn collection_conversion_is_idempotent_and_clean_on_its_own_output() {
    let dir = tmp("col");
    let p = put(&dir, "c.json", COLLECTION_NESTED);
    let a = plan::convert_collection(Some(p.clone()), &dir)
        .ok()
        .unwrap()
        .to_string();
    let b = plan::convert_collection(Some(p), &dir)
        .ok()
        .unwrap()
        .to_string();
    assert_eq!(a, b);
    let out: Value = serde_json::from_str(&a).unwrap();
    let again = collection::convert(&out["collection"].to_string())
        .ok()
        .unwrap();
    assert!(again.skipped.is_empty() && again.unknown.is_empty() && again.defaulted.is_empty());
    assert_eq!(
        serde_json::to_value(&again.collection).unwrap(),
        out["collection"]
    );
    // A simple collection passes through untouched.
    let s = collection::convert(COLLECTION_SIMPLE).ok().unwrap();
    assert!(s.skipped.is_empty() && s.warnings.is_empty());
}

#[test]
fn collection_cycles_and_duplicates_warn_and_corrupt_is_refused() {
    let text = r#"{"scenes":[
      {"name":"A","items":[{"id":1,"name":"b","source":{"kind":"scene","name":"B"},"visible":true,"transform":{"x":0,"y":0,"scale_x":1,"scale_y":1,"crop":[0,0,0,0],"opacity":1}}]},
      {"name":"B","items":[{"id":1,"name":"a","source":{"kind":"scene","name":"A"},"visible":true,"transform":{"x":0,"y":0,"scale_x":1,"scale_y":1,"crop":[0,0,0,0],"opacity":1}}]}]}"#;
    let c = collection::convert(text).ok().unwrap();
    assert!(c.warnings.iter().any(|w| w.contains("shows itself")));
    assert!(c
        .warnings
        .iter()
        .any(|w| w.contains("source id 1 is used by 2")));
    assert_eq!(
        collection::convert(COLLECTION_CORRUPT).err().unwrap().code,
        FERROUS_MIGRATE_E_CORRUPT
    );
    assert_eq!(
        collection::convert(r#"{"scenes":5}"#).err().unwrap().code,
        FERROUS_MIGRATE_E_CORRUPT
    );
    // No usable scene: one empty scene, flagged.
    let e = collection::convert(r#"{"scenes":[{"oops":1}]}"#)
        .ok()
        .unwrap();
    assert_eq!(e.collection.scenes.len(), 1);
    assert!(e.warnings.iter().any(|w| w.contains("no usable scene")));
}

// ---- layout ----------------------------------------------------------------------------------

fn ctx() -> layout::Ctx {
    layout::Ctx {
        simple_mode: false,
        layout_rev: 2,
        custom_docks: None,
        dock_flags: Default::default(),
    }
}

fn dock<'a>(plan: &'a Value, id: &str) -> &'a Value {
    plan["docks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .unwrap()
}

#[test]
fn layout_with_tabs_and_a_floating_dock() {
    let p = layout::from_ron(LAYOUT_TABS, &ctx(), "ron");
    assert_eq!(p["schema"], "ferrous.layout.plan/1");
    assert_eq!(p["state"], "ok");
    assert_eq!(p["defaults_used"], false);
    assert_eq!(p["warnings"], serde_json::json!([]));
    let main = &p["main"];
    assert_eq!(main["type"], "split");
    assert_eq!(main["dir"], "horizontal");
    let shares: Vec<f64> = main["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["share"].as_f64().unwrap())
        .collect();
    assert_eq!(shares, [0.19, 0.5994, 0.2106]);
    assert!((shares.iter().sum::<f64>() - 1.0).abs() < 1e-9);
    assert_eq!(
        main["children"][0]["node"]["tabs"],
        serde_json::json!(["scenes", "sources"])
    );
    // The controls group has three tabs and the second is active.
    assert_eq!(
        main["children"][2]["node"]["tabs"],
        serde_json::json!(["controls", "mixer", "stats"])
    );
    assert_eq!(main["children"][2]["node"]["active"], 1);
    assert_eq!(dock(&p, "mixer")["active"], true);
    assert_eq!(dock(&p, "controls")["active"], false);
    assert_eq!(dock(&p, "stats")["tab_index"], 2);
    // Floating window with a rectangle and two docks (a custom one included).
    let f = &p["floating"][0];
    assert_eq!(
        f["rect"],
        serde_json::json!({ "x": 300.0, "y": 200.0, "w": 640.0, "h": 380.0 })
    );
    assert_eq!(
        f["tree"]["tabs"],
        serde_json::json!(["soundboard", "custom-3"])
    );
    assert_eq!(dock(&p, "soundboard")["state"], "floating");
    assert_eq!(dock(&p, "custom-3")["state"], "floating");
    // Everything not in the tree is closed.
    for id in ["vertical", "properties", "tiktok", "performance"] {
        assert_eq!(dock(&p, id)["state"], "closed", "{id}");
    }
    assert_eq!(dock(&p, "preview")["qml"], "PreviewDock");
    assert_eq!(p["simple_mode"], false);
    assert!(p["limits"].as_array().unwrap().len() >= 4);
}

#[test]
fn layout_in_the_old_binary_heap_format_loads() {
    let p = layout::from_ron(LAYOUT_HEAP, &ctx(), "ron");
    assert_eq!(p["state"], "ok");
    let m = &p["main"];
    assert_eq!(m["dir"], "horizontal");
    assert_eq!(m["children"][0]["share"], 0.25);
    assert_eq!(
        m["children"][0]["node"]["tabs"],
        serde_json::json!(["scenes"])
    );
    let right = &m["children"][1]["node"];
    assert_eq!(right["dir"], "vertical");
    assert_eq!(right["children"][0]["share"], 0.7);
    assert_eq!(
        right["children"][0]["node"]["tabs"],
        serde_json::json!(["preview"])
    );
    assert_eq!(
        right["children"][1]["node"]["tabs"],
        serde_json::json!(["mixer"])
    );
}

#[test]
fn an_unparseable_layout_returns_documented_defaults_with_a_warning() {
    for bad in [
        LAYOUT_GARBAGE,
        "",
        "not ron at all",
        "(surfaces:[])",
        "(x:1)",
    ] {
        let p = layout::from_ron(bad, &ctx(), "ron");
        assert_eq!(p["state"], "invalid", "{bad:?}");
        assert_eq!(p["defaults_used"], true);
        assert!(
            p["warnings"][0]
                .as_str()
                .unwrap()
                .contains("default arrangement"),
            "{bad:?}"
        );
        assert_eq!(dock(&p, "preview")["state"], "docked");
        assert_eq!(dock(&p, "controls")["state"], "docked");
        assert_eq!(dock(&p, "properties")["state"], "closed");
        assert_eq!(p["main"]["children"][0]["share"], 0.19);
    }
}

#[test]
fn unknown_docks_are_dropped_with_a_warning_and_custom_docks_are_checked() {
    let text = LAYOUT_TABS.replace("Scenes,Sources", "Scenes,Chat");
    let c = layout::Ctx {
        custom_docks: Some(vec![]),
        ..ctx()
    };
    let p = layout::from_ron(&text, &c, "ron");
    let w = strings(&p["warnings"]);
    assert!(
        w.iter().any(|x| x.contains("\"Chat\" is not known")),
        "{w:?}"
    );
    assert!(w.iter().any(|x| x.contains("custom dock 3")), "{w:?}");
    assert_eq!(dock(&p, "sources")["state"], "closed");
    assert_eq!(
        p["floating"][0]["tree"]["tabs"],
        serde_json::json!(["soundboard"])
    );
}

#[test]
fn layout_revisions_and_the_preview_guarantee_are_applied() {
    // Revision 0: Properties is closed (it was moved to the right-click menu).
    let text = LAYOUT_TABS.replace("Sources]", "Sources,Properties]");
    let old = layout::Ctx {
        layout_rev: 0,
        simple_mode: true,
        ..ctx()
    };
    let p = layout::from_ron(&text, &old, "ron");
    assert_eq!(dock(&p, "properties")["state"], "closed");
    assert_eq!(
        p["simple_mode"], false,
        "revision 2 turns Simple mode off for an arranged layout"
    );
    assert_eq!(p["applied_migrations"].as_array().unwrap().len(), 2);
    let kept = layout::from_ron(&text, &ctx(), "ron");
    assert_eq!(dock(&kept, "properties")["state"], "docked");
    // No canvas at all: the preview comes back, as `ensure_preview` does.
    let no_canvas = LAYOUT_TABS
        .replace("[Preview]", "[Scenes]")
        .replace("Scenes,Sources", "Mixer,Sources");
    let p = layout::from_ron(&no_canvas, &ctx(), "ron");
    assert_eq!(dock(&p, "preview")["state"], "docked");
    assert!(strings(&p["applied_migrations"])
        .iter()
        .any(|n| n.contains("no canvas")));
}

#[test]
fn a_profile_without_a_layout_uses_the_preset_and_the_old_dock_flags() {
    let mut s = Settings::default();
    s.ui.simple_mode = true;
    s.ui.docks
        .insert("mixer".into(), ferrous_core::DockState::Hidden);
    s.ui.docks
        .insert("sources".into(), ferrous_core::DockState::Floating);
    s.ui.docks
        .insert("stats".into(), ferrous_core::DockState::Docked);
    let p = layout::for_settings(&s, 2);
    assert_eq!(p["state"], "missing");
    assert_eq!(p["defaults_used"], true);
    assert_eq!(dock(&p, "mixer")["state"], "closed");
    assert_eq!(dock(&p, "sources")["state"], "floating");
    assert_eq!(dock(&p, "stats")["state"], "docked");
    assert_eq!(p["floating"][0]["rect"]["x"], 200.0);
    // Simple preset: Controls over Mixer at 40/60 (Mixer is hidden here, so only Controls).
    let mut plain_settings = Settings::default();
    plain_settings.ui.simple_mode = false;
    let plain = layout::for_settings(&plain_settings, 2);
    assert_eq!(
        plain["main"]["children"][2]["node"]["children"][0]["share"],
        0.3
    );
    s.ui.docks.clear();
    let simple = layout::for_settings(&s, 2);
    assert_eq!(
        simple["main"]["children"][2]["node"]["children"][0]["share"],
        0.4
    );
    assert_eq!(simple["simple_mode"], true);
}

#[test]
fn a_whole_profile_layout_includes_parked_and_named_layouts() {
    let c = settings_of(SETTINGS_REALISTIC);
    let p = layout::for_settings(&c.settings, c.layout_rev);
    assert_eq!(p["source"], "ui.layout");
    assert_eq!(p["saved"][0]["name"], "Streaming");
    assert_eq!(p["saved"][0]["plan"]["state"], "ok");
    assert_eq!(dock(&p, "custom-3")["state"], "floating");
    assert_eq!(p["lock_layout"], false);
    // Deterministic.
    assert_eq!(
        p.to_string(),
        layout::for_settings(&c.settings, c.layout_rev).to_string()
    );
}

// ---- ron reader ------------------------------------------------------------------------------

#[test]
fn the_ron_reader_is_lenient_and_bounded() {
    use ron::Rv;
    let v = ron::parse("#![enable(implicit_some)]\n// c\n/* d */ Name(a: 1, b: [Some((x: -1.5e1)), None], c: \"s\\n\")").unwrap();
    assert_eq!(v.field("a").unwrap().as_usize(), Some(1));
    let b = v.field("b").unwrap().seq().unwrap();
    assert_eq!(
        b[0].some()
            .unwrap()
            .unwrap_newtype()
            .field("x")
            .unwrap()
            .as_f64(),
        Some(-15.0)
    );
    assert!(matches!(&b[1], Rv::Unit(n) if n == "None"));
    assert!(ron::parse("(1, 2) trailing").is_err());
    assert!(ron::parse(&"(".repeat(200)).is_err());
    assert!(ron::parse("(a: 1").is_err());
    assert!(ron::parse("\"open").is_err());
    assert_eq!(ron::parse("(0)").unwrap().as_usize(), Some(0));
    assert_eq!(
        ron::parse("{1: 2}").unwrap(),
        Rv::Map(vec![(Rv::Num(1.0), Rv::Num(2.0))])
    );
}

// ---- plan ------------------------------------------------------------------------------------

#[test]
fn the_plan_has_the_dialog_fields_and_no_secret_values() {
    let d = legacy_dir();
    let p = plan::plan(None, None, &d);
    let text = p.to_string();
    for s in SECRETS {
        assert!(!text.contains(s), "plan leaks {s}");
    }
    assert_eq!(p["schema"], "ferrous.migrate.plan/1");
    assert_eq!(p["writes_anything"], false);
    assert_eq!(p["requires_consent"], true);
    assert_eq!(p["can_apply"], true);
    assert_eq!(p["settings"]["state"], "ok");
    assert_eq!(p["settings"]["legacy_version"]["layout_rev"], 2);
    assert_eq!(p["settings"]["legacy_version"]["current_layout_rev"], 2);
    assert_eq!(
        strings(&p["settings"]["will_drop"]),
        ["obs_compat_mode", "video.legacy_scaler"]
    );
    assert_eq!(p["counts"]["scenes"], 2);
    assert_eq!(p["counts"]["sources"], 6);
    assert_eq!(p["counts"]["destinations"], 1);
    assert_eq!(p["counts"]["hotkeys"], 3);
    assert_eq!(p["counts"]["links"], 1);
    assert_eq!(p["counts"]["video_filters"], 0);
    assert_eq!(
        p["collection"]["skipped_sources"].as_array().unwrap().len(),
        3
    );
    assert_eq!(p["collection"]["skipped_sources"][0]["kind"], "hologram");
    // Secrets are named by path and marked redacted, never shown.
    let secrets = p["secrets"].as_array().unwrap();
    let get = |path: &str| secrets.iter().find(|s| s["path"] == path).unwrap()["value"].clone();
    assert_eq!(get("stream.key"), "redacted");
    assert_eq!(get("destinations[0].key"), "redacted");
    assert_eq!(get("remote.password"), "redacted");
    assert_eq!(get("links[0].pin"), "redacted");
    assert_eq!(get("scenes[0].items[3].source.pin"), "redacted");
    // Docks that map, and the ones closed.
    let l = &p["layout"];
    assert_eq!(l["state"], "ok");
    assert!(l["docks_mapped"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["id"] == "scenes"));
    assert_eq!(l["docks_default_place"], serde_json::json!([]));
    assert!(strings(&l["docks_closed"]).contains(&"vertical".to_string()));
    assert_eq!(l["floating_windows"], 1);
    assert!(!l["cannot_carry_over"].as_array().unwrap().is_empty());
    assert!(!p["warnings"].as_array().unwrap().is_empty());
    // Same input, same plan.
    assert_eq!(text, plan::plan(None, None, &d).to_string());
}

#[test]
fn the_plan_blocks_on_a_newer_version_a_corrupt_file_and_reports_nothing_to_migrate() {
    let d = tmp("newer");
    put(&d, "profiles/Default.json", SETTINGS_NEWER);
    let p = plan::plan(None, None, &d);
    assert_eq!(p["can_apply"], false);
    assert_eq!(p["blocking"][0]["code"], "newer_version");
    assert!(!p.to_string().contains("LEGACY"));

    let d = tmp("corrupt");
    put(&d, "profiles/Default.json", SETTINGS_CORRUPT);
    put(&d, "collections/Default.json", COLLECTION_CORRUPT);
    let p = plan::plan(None, None, &d);
    assert_eq!(p["can_apply"], false);
    assert_eq!(p["blocking"].as_array().unwrap().len(), 2);
    assert_eq!(p["settings"]["state"], "invalid");

    let d = tmp("nothing");
    let p = plan::plan(None, None, &d);
    assert_eq!(p["nothing_to_migrate"], true);
    assert_eq!(p["can_apply"], false);
    assert_eq!(p["settings"]["state"], "missing");
    assert_eq!(p["collection"]["state"], "missing");
}

#[test]
fn the_plan_takes_explicit_paths_and_changes_with_the_files() {
    let d = tmp("explicit");
    let s = put(&d, "elsewhere/s.json", SETTINGS_MISSING);
    let c = put(&d, "elsewhere/c.json", COLLECTION_SIMPLE);
    let p = plan::plan(Some(s.clone()), Some(c.clone()), &d);
    assert_eq!(p["counts"]["scenes"], 1);
    assert_eq!(p["layout"]["state"], "missing");
    assert_eq!(p["layout"]["docks_mapped"], serde_json::json!([]));
    assert!(p["layout"]["docks_default_place"].as_array().unwrap().len() >= 4);
    let id1 = p["plan_id"].clone();
    std::fs::write(&c, COLLECTION_NESTED).unwrap();
    assert_ne!(id1, plan::plan(Some(s), Some(c), &d)["plan_id"]);
}

// ---- reading, bounds, no-write ---------------------------------------------------------------

#[test]
fn reads_are_bounded_and_utf8_only() {
    let d = tmp("bounds");
    let big = d.join("big.json");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(io::MAX_FILE_BYTES + 1).unwrap();
    match io::read_bounded(&big) {
        Err(io::ReadFail::Failed(code, m)) => {
            assert_eq!(code, FERROUS_MIGRATE_E_TOO_LARGE);
            assert!(m.contains("limit"));
        }
        _ => panic!("expected too large"),
    }
    let at_limit = d.join("limit.json");
    let f = std::fs::File::create(&at_limit).unwrap();
    f.set_len(io::MAX_FILE_BYTES).unwrap();
    // At the limit it is read (and is then not UTF-8 JSON: NULs are valid UTF-8, so it loads).
    assert!(io::read_bounded(&at_limit).is_ok());

    let bad = d.join("bad.json");
    std::fs::write(&bad, [0xffu8, 0xfe, b'{', b'}']).unwrap();
    assert!(matches!(
        io::read_bounded(&bad),
        Err(io::ReadFail::Failed(c, _)) if c == FERROUS_MIGRATE_E_CORRUPT
    ));
    let bom = d.join("bom.json");
    std::fs::write(&bom, b"\xEF\xBB\xBF{\"video\":{\"fps\":45}}").unwrap();
    let l = io::read_bounded(&bom).unwrap();
    assert!(l.text.starts_with('{'));
    assert_eq!(settings_of(&l.text).settings.video.fps, 45);
    assert!(matches!(
        io::read_bounded(&d.join("none.json")),
        Err(io::ReadFail::Missing)
    ));
    assert!(matches!(
        io::read_bounded(&d),
        Err(io::ReadFail::Failed(c, _)) if c == FERROUS_MIGRATE_E_INVALID
    ));
    assert_eq!(io::fingerprint(b"abc"), io::fingerprint(b"abc"));
    assert_ne!(io::fingerprint(b"abc"), io::fingerprint(b"abd"));
}

#[test]
fn nothing_is_ever_written() {
    let d = legacy_dir();
    put(&d, "settings.json", SETTINGS_MISSING);
    let before = snapshot(&d);
    let _ = plan::discover(&d);
    let _ = plan::plan(None, None, &d);
    let _ = plan::convert_settings(None, &d);
    let _ = plan::convert_collection(None, &d);
    let _ = plan::convert_layout(None, &d);
    let _ = plan::convert_settings(Some(d.join("profiles/Broken.json")), &d);
    let _ = plan::convert_layout(Some(d.join("profiles/Default.json")), &d);
    assert_eq!(
        snapshot(&d),
        before,
        "no file created, changed, renamed or removed"
    );
    // Pre-profile files stay where they are (Library::open would have moved them).
    assert!(d.join("settings.json").is_file());
    assert!(!d.join("profiles/Default.json.bad").exists());
}

// ---- the C ABI -------------------------------------------------------------------------------

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(out: *mut c_char) -> Value {
    assert!(!out.is_null());
    let v = serde_json::from_str(unsafe { CStr::from_ptr(out) }.to_str().unwrap()).unwrap();
    unsafe { ferrous_migrate_string_free(out) };
    v
}

fn last_error() -> String {
    let p = ferrous_migrate_last_error();
    assert!(!p.is_null());
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

#[test]
fn preamble() {
    assert_eq!(ferrous_migrate_abi_version(), 0x10000);
    let v = unsafe { CStr::from_ptr(ferrous_migrate_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-migrate-ffi "));
    unsafe { ferrous_migrate_string_free(std::ptr::null_mut()) };
}

#[test]
fn abi_end_to_end_against_a_config_folder() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let d = legacy_dir();
    std::env::set_var("FERROUS_CONFIG_DIR", &d);
    let before = snapshot(&d);
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(ferrous_migrate_discover_json(&mut out), 0);
        let v = take(out);
        assert_eq!(v["config_dir_exists"], true);
        assert_eq!(v["env_override"], true);

        assert_eq!(
            ferrous_migrate_plan_json(std::ptr::null(), c("").as_ptr(), &mut out),
            0
        );
        let p = take(out);
        assert_eq!(p["can_apply"], true);
        for s in SECRETS {
            assert!(!p.to_string().contains(s));
        }

        assert_eq!(ferrous_migrate_settings_json(std::ptr::null(), &mut out), 0);
        let s = take(out);
        assert_eq!(s["settings"]["stream"]["key"], "LEGACY-STREAM-KEY-7f3a9c");
        assert_eq!(s["schema"], "ferrous.migrate.settings/1");
        assert_eq!(s["legacy"]["known_layout_rev"], 2);
        // The bytes are identical on a second call.
        assert_eq!(ferrous_migrate_settings_json(c("").as_ptr(), &mut out), 0);
        let again = take(out);
        assert_eq!(s.to_string(), again.to_string());

        assert_eq!(
            ferrous_migrate_collection_json(std::ptr::null(), &mut out),
            0
        );
        assert_eq!(
            take(out)["report"]["skipped_sources"]
                .as_array()
                .unwrap()
                .len(),
            3
        );

        assert_eq!(ferrous_migrate_layout_json(std::ptr::null(), &mut out), 0);
        assert_eq!(take(out)["schema"], "ferrous.layout.plan/1");
        let ron_path = put(&d, "elsewhere/l.ron", LAYOUT_HEAP);
        let rp = c(ron_path.to_str().unwrap());
        assert_eq!(ferrous_migrate_layout_json(rp.as_ptr(), &mut out), 0);
        assert_eq!(take(out)["source"], "ron");
    }
    // Only the file this test wrote was added.
    let mut after = snapshot(&d);
    after.retain(|(p, _, _)| p.replace("\\", "/") != "elsewhere/l.ron");
    assert_eq!(after, before);
    std::env::remove_var("FERROUS_CONFIG_DIR");
}

#[test]
fn abi_errors_have_codes_and_messages_and_null_out_the_result() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let d = tmp("errs");
    put(&d, "profiles/Newer.json", SETTINGS_NEWER);
    put(&d, "profiles/Corrupt.json", SETTINGS_CORRUPT);
    std::env::set_var("FERROUS_CONFIG_DIR", &d);
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        // Null output pointers.
        assert_eq!(ferrous_migrate_discover_json(std::ptr::null_mut()), -1);
        assert_eq!(
            ferrous_migrate_plan_json(std::ptr::null(), std::ptr::null(), std::ptr::null_mut()),
            -1
        );
        assert_eq!(
            ferrous_migrate_settings_json(std::ptr::null(), std::ptr::null_mut()),
            -1
        );
        assert_eq!(
            ferrous_migrate_collection_json(std::ptr::null(), std::ptr::null_mut()),
            -1
        );
        assert_eq!(
            ferrous_migrate_layout_json(std::ptr::null(), std::ptr::null_mut()),
            -1
        );
        // Nothing to migrate: the active files are absent.
        assert_eq!(
            ferrous_migrate_settings_json(std::ptr::null(), &mut out),
            FERROUS_MIGRATE_E_NOT_FOUND
        );
        assert!(out.is_null());
        assert!(last_error().contains("does not exist"));
        assert_eq!(
            ferrous_migrate_collection_json(std::ptr::null(), &mut out),
            FERROUS_MIGRATE_E_NOT_FOUND
        );
        assert_eq!(
            ferrous_migrate_layout_json(std::ptr::null(), &mut out),
            FERROUS_MIGRATE_E_NOT_FOUND
        );
        // Discovery and the plan are fine with an empty folder.
        assert_eq!(ferrous_migrate_discover_json(&mut out), 0);
        take(out);
        assert_eq!(
            ferrous_migrate_plan_json(std::ptr::null(), std::ptr::null(), &mut out),
            0
        );
        assert_eq!(take(out)["nothing_to_migrate"], true);

        let newer = c(d.join("profiles/Newer.json").to_str().unwrap());
        assert_eq!(
            ferrous_migrate_settings_json(newer.as_ptr(), &mut out),
            FERROUS_MIGRATE_E_VERSION
        );
        assert!(out.is_null());
        assert!(last_error().contains("newer Ferrous"));
        let m = last_error();
        assert_eq!(
            ferrous_migrate_layout_json(newer.as_ptr(), &mut out),
            FERROUS_MIGRATE_E_VERSION
        );

        let corrupt = c(d.join("profiles/Corrupt.json").to_str().unwrap());
        assert_eq!(
            ferrous_migrate_settings_json(corrupt.as_ptr(), &mut out),
            FERROUS_MIGRATE_E_CORRUPT
        );
        // A success does not clear the message.
        assert_eq!(ferrous_migrate_discover_json(&mut out), 0);
        take(out);
        assert!(!last_error().is_empty() && last_error() != m);

        // A folder is not a file; a non-UTF-8 path is invalid.
        let dir = c(d.to_str().unwrap());
        assert_eq!(
            ferrous_migrate_settings_json(dir.as_ptr(), &mut out),
            FERROUS_MIGRATE_E_INVALID
        );
        let bad = [0xffu8, 0xfe, 0];
        assert_eq!(
            ferrous_migrate_settings_json(bad.as_ptr().cast(), &mut out),
            FERROUS_MIGRATE_E_INVALID
        );
        assert!(out.is_null());
    }
    std::env::remove_var("FERROUS_CONFIG_DIR");
}

#[test]
fn a_missing_config_folder_is_not_created_by_any_call() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let d = tmp("absent").join("never");
    std::env::set_var("FERROUS_CONFIG_DIR", &d);
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(ferrous_migrate_discover_json(&mut out), 0);
        assert_eq!(take(out)["config_dir_exists"], false);
        assert_eq!(
            ferrous_migrate_plan_json(std::ptr::null(), std::ptr::null(), &mut out),
            0
        );
        take(out);
        assert_ne!(ferrous_migrate_settings_json(std::ptr::null(), &mut out), 0);
    }
    assert!(!d.exists());
    std::env::remove_var("FERROUS_CONFIG_DIR");
}

#[test]
fn the_repair_pass_reports_original_indices_and_gives_up_on_a_hopeless_document() {
    // Two bad array elements: the second is reported at its position in the file.
    let text = r#"{"hotkeys":[{"keys":"F1"},{"keys":"F2","action":"save_replay"},{"keys":"F3"}]}"#;
    let c = settings_of(text);
    assert_eq!(c.invalid, ["hotkeys[0]", "hotkeys[2]"]);
    assert_eq!(c.settings.hotkeys.len(), 1);
    // More bad values than the budget: refused, not half-converted.
    let many: Vec<String> = (0..450).map(|i| format!("{{\"keys\":\"F{i}\"}}")).collect();
    let text = format!("{{\"hotkeys\":[{}]}}", many.join(","));
    assert_eq!(
        settings::convert(&text).err().unwrap().code,
        FERROUS_MIGRATE_E_CORRUPT
    );
}

#[test]
fn stray_nul_in_output_does_not_panic() {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { strings::write_string(&mut out, "a\0b") }, 0);
    assert_eq!(unsafe { CStr::from_ptr(out) }.to_str().unwrap(), "ab");
    unsafe { ferrous_migrate_string_free(out) };
}
