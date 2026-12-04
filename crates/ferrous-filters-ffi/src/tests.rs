//! Unit tests: the table against `ferrous-core` in both directions, validation, chain operations,
//! row summaries and the preset store (with explicit folders).

use std::collections::BTreeSet;
use std::path::PathBuf;

use ferrous_core::filters::{AudioFilter, AudioFilters, Filter, VideoFilter, VideoFilters};
use serde_json::{json, Map, Value};

use crate::chain::{self, typed_check};
use crate::error::*;
use crate::presets;
use crate::schema::schema_for;
use crate::table::{Kind, Media, PKind, Param, Status, Table, PLANNED};
use crate::validate::{check_paths, validate_chain, Report, MAX_FILTERS};

fn t() -> &'static Table {
    Table::get()
}

// ---------------------------------------------------------------------- core parity (both ways)

const VIDEO_VARIANTS: usize = 6;
const AUDIO_VARIANTS: usize = 7;

/// Exhaustive on purpose: adding a variant to `VideoFilter` stops this compiling until the table,
/// the instance list below and this match are updated.
fn video_index(f: &VideoFilter) -> usize {
    match f {
        VideoFilter::ChromaKey { .. } => 0,
        VideoFilter::ColorCorrection { .. } => 1,
        VideoFilter::Scroll { .. } => 2,
        VideoFilter::Lut { .. } => 3,
        VideoFilter::BackgroundRemoval { .. } => 4,
        VideoFilter::Plugin { .. } => 5,
    }
}

fn audio_index(f: &AudioFilter) -> usize {
    match f {
        AudioFilter::Gain { .. } => 0,
        AudioFilter::NoiseSuppression => 1,
        AudioFilter::NoiseGate { .. } => 2,
        AudioFilter::Compressor { .. } => 3,
        AudioFilter::Limiter { .. } => 4,
        AudioFilter::Plugin { .. } => 5,
        AudioFilter::Vst3 { .. } => 6,
    }
}

fn core_video() -> Vec<VideoFilter> {
    let mut v = VideoFilter::defaults();
    v.push(VideoFilter::Plugin {
        plugin: String::new(),
        settings: String::new(),
    });
    v
}

fn core_audio() -> Vec<AudioFilter> {
    let mut v = AudioFilter::defaults();
    v.push(AudioFilter::Plugin {
        plugin: String::new(),
        settings: String::new(),
    });
    v.push(AudioFilter::Vst3 {
        path: String::new(),
        cid: String::new(),
        name: String::new(),
        state: String::new(),
    });
    v
}

/// (media, serialized default instance with its `kind` tag) for every core variant.
fn core_instances() -> Vec<(Media, Map<String, Value>)> {
    let mut out = Vec::new();
    for f in core_video() {
        let Value::Object(o) = serde_json::to_value(Filter::new(f)).unwrap() else {
            panic!("a filter serializes to an object")
        };
        out.push((Media::Video, o));
    }
    for f in core_audio() {
        let Value::Object(o) = serde_json::to_value(Filter::new(f)).unwrap() else {
            panic!("a filter serializes to an object")
        };
        out.push((Media::Audio, o));
    }
    out
}

#[test]
fn every_core_variant_is_listed_exactly_once_and_nothing_else() {
    let vi: BTreeSet<usize> = core_video().iter().map(video_index).collect();
    let ai: BTreeSet<usize> = core_audio().iter().map(audio_index).collect();
    assert_eq!(
        vi,
        (0..VIDEO_VARIANTS).collect(),
        "the video instance list misses a variant"
    );
    assert_eq!(
        ai,
        (0..AUDIO_VARIANTS).collect(),
        "the audio instance list misses a variant"
    );

    let schema = schema_for(t());
    let listed: Vec<(String, String)> = schema["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .chain(schema["planned"].as_array().unwrap())
        .map(|k| {
            (
                k["media"].as_str().unwrap().to_string(),
                k["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let unique: BTreeSet<_> = listed.iter().cloned().collect();
    assert_eq!(
        listed.len(),
        unique.len(),
        "a kind appears twice: {listed:?}"
    );

    // Core -> schema: every serde tag is in the schema.
    let mut core_tags = BTreeSet::new();
    for (media, obj) in core_instances() {
        let tag = obj["kind"].as_str().unwrap().to_string();
        assert!(
            unique.contains(&(media.name().to_string(), tag.clone())),
            "{} filter '{tag}' is in ferrous-core but not in the schema",
            media.name()
        );
        core_tags.insert((media.name().to_string(), tag));
    }
    // Schema -> core: every schema kind is a core variant.
    assert_eq!(
        unique, core_tags,
        "the schema lists a kind core does not have"
    );
    assert_eq!(listed.len(), VIDEO_VARIANTS + AUDIO_VARIANTS);
}

#[test]
fn labels_match_core() {
    for f in core_video() {
        let tag = serde_json::to_value(Filter::new(f.clone())).unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(t().find(Media::Video, &tag).unwrap().label, f.label());
    }
    for f in core_audio() {
        let tag = serde_json::to_value(Filter::new(f.clone())).unwrap()["kind"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(t().find(Media::Audio, &tag).unwrap().label, f.label());
    }
}

fn same_default(schema: &Value, core: &Value) -> bool {
    match (schema.as_f64(), core.as_f64()) {
        (Some(a), Some(b)) => a as f32 == b as f32,
        _ => schema == core,
    }
}

#[test]
fn every_field_of_a_default_instance_is_a_param_with_the_same_default_and_back() {
    for (media, obj) in core_instances() {
        let tag = obj["kind"].as_str().unwrap();
        let kind = t().find(media, tag).unwrap();
        let fields: BTreeSet<&str> = obj
            .keys()
            .map(String::as_str)
            .filter(|k| *k != "kind" && *k != "enabled")
            .collect();
        let params: BTreeSet<&str> = kind.params.iter().map(|p| p.id).collect();
        assert_eq!(
            fields,
            params,
            "{} {tag}: fields and params differ",
            media.name()
        );
        for p in &kind.params {
            assert!(
                same_default(&p.default, &obj[p.id]),
                "{} {tag}.{}: schema default {} vs core {}",
                media.name(),
                p.id,
                p.default,
                obj[p.id]
            );
        }
    }
    assert_eq!(
        crate::table::enabled_param().default,
        serde_json::to_value(Filter::new(VideoFilter::defaults().remove(0))).unwrap()["enabled"]
    );
}

fn required_only(kind: &Kind) -> Value {
    let mut o = Map::new();
    o.insert("kind".into(), json!(kind.id));
    o.insert("enabled".into(), json!(true));
    for p in kind.params.iter().filter(|p| p.required) {
        o.insert(p.id.into(), p.default.clone());
    }
    Value::Object(o)
}

fn deserializes(media: Media, filter: &Value) -> bool {
    typed_check(media, &json!([filter])).is_ok()
}

#[test]
fn required_flags_match_serde() {
    for k in &t().kinds {
        let base = required_only(k);
        assert!(
            deserializes(k.media, &base),
            "{} {}: required keys alone must parse",
            k.media.name(),
            k.id
        );
        for p in &k.params {
            let mut o = base.as_object().unwrap().clone();
            o.remove(p.id);
            let without = Value::Object(o);
            assert_eq!(
                deserializes(k.media, &without),
                !p.required,
                "{} {}.{}: required = {} disagrees with serde",
                k.media.name(),
                k.id,
                p.id,
                p.required
            );
        }
        // `enabled` is always required.
        let mut o = base.as_object().unwrap().clone();
        o.remove("enabled");
        assert!(!deserializes(k.media, &Value::Object(o)));
    }
}

fn full_default(k: &Kind) -> Value {
    let mut o = Map::new();
    o.insert("kind".into(), json!(k.id));
    o.insert("enabled".into(), json!(true));
    for p in &k.params {
        o.insert(p.id.into(), p.default.clone());
    }
    Value::Object(o)
}

fn errs(rep: &Report) -> Vec<(String, &'static str)> {
    rep.errors
        .iter()
        .map(|e| (e.path.clone(), e.code))
        .collect()
}

/// Like `errs`, without the "not chosen yet" issues.
fn hard(rep: &Report) -> Vec<(String, &'static str)> {
    rep.errors
        .iter()
        .filter(|e| !e.is_incomplete())
        .map(|e| (e.path.clone(), e.code))
        .collect()
}

#[test]
fn every_default_filter_validates_except_for_what_is_not_chosen_yet() {
    for media in [Media::Video, Media::Audio] {
        let all: Vec<Value> = t()
            .kinds
            .iter()
            .filter(|k| k.media == media)
            .map(full_default)
            .collect();
        // Two background removals would be refused; keep one.
        let chain = Value::Array(all);
        let rep = validate_chain(t(), media, &chain);
        assert!(
            rep.errors.iter().all(|e| e.is_incomplete()),
            "{}: {:?}",
            media.name(),
            errs(&rep)
        );
        typed_check(media, &chain).unwrap();
    }
}

#[test]
fn enum_options_round_trip_and_the_enum_check_works() {
    // No core filter has an enum parameter today; every one that appears must round-trip.
    for k in &t().kinds {
        for p in k.params.iter().filter(|p| p.kind == PKind::Enum) {
            assert!(!p.options.is_empty());
            for (_, v) in &p.options {
                let mut f = full_default(k);
                f[p.id] = v.clone();
                let chain = json!([f]);
                assert!(validate_chain(t(), k.media, &chain)
                    .errors
                    .iter()
                    .all(|e| e.is_incomplete()));
                typed_check(k.media, &chain).unwrap();
            }
        }
    }
    // The validator's own enum logic, on a synthetic kind.
    let mut table = Table::build(&[]);
    let mut p = Param {
        id: "mode",
        label: "Mode",
        help: "",
        kind: PKind::Enum,
        min: None,
        max: None,
        step: None,
        unit: None,
        default: json!("a"),
        options: vec![("A", json!("a")), ("B", json!("b"))],
        advanced: false,
        required: true,
        non_empty: false,
        max_len: None,
    };
    p.advanced = false;
    table.kinds.push(Kind {
        media: Media::Video,
        id: "fake",
        label: "Fake",
        category: "Test",
        help: "",
        summary: crate::table::Summary::Fixed(&["mode"]),
        params: vec![p],
        status: Status::Implemented,
    });
    let ok = json!([{"kind":"fake","enabled":true,"mode":"b"}]);
    assert!(validate_chain(&table, Media::Video, &ok).errors.is_empty());
    let bad = json!([{"kind":"fake","enabled":true,"mode":"c"}]);
    assert_eq!(
        errs(&validate_chain(&table, Media::Video, &bad)),
        [("[0].mode".to_string(), "enum")]
    );
    let s = schema_for(&table);
    let fake = s["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == "fake")
        .unwrap();
    assert_eq!(
        fake["params"][0]["options"][1],
        json!({"label":"B","value":"b"})
    );
}

#[test]
fn implemented_means_a_pass_exists_in_the_renderer_and_the_audio_chain() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let render = std::fs::read_to_string(root.join("ferrous-render/src/filters.rs"));
    let audio = std::fs::read_to_string(root.join("ferrous-audio/src/filters.rs"));
    let (Ok(render), Ok(audio)) = (render, audio) else {
        eprintln!("skipping: ferrous-render / ferrous-audio sources are not next to this crate");
        return;
    };
    fn camel(id: &str) -> String {
        id.split('_')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            })
            .collect()
    }
    let has = |media: Media, id: &str| match media {
        Media::Video => render.contains(&format!("VideoFilter::{}", camel(id))),
        Media::Audio => audio.contains(&format!("AudioFilter::{}", camel(id))),
    };
    for k in &t().kinds {
        assert_eq!(
            has(k.media, k.id),
            k.implemented(),
            "{} {}: implemented = {} but the renderer/audio chain {} it",
            k.media.name(),
            k.id,
            k.implemented(),
            if has(k.media, k.id) {
                "handles"
            } else {
                "does not handle"
            }
        );
    }
    for (media, id, _) in PLANNED {
        assert!(!has(*media, id), "{id} is planned but has a pass");
    }
}

// ------------------------------------------------------------------------------------- schema

#[test]
fn schema_shape_counts_and_planned() {
    let s = schema_for(t());
    assert_eq!(s["schema"], "ferrous.filters.schema/1");
    assert_eq!(
        s["planned"],
        json!([]),
        "PLANNED is empty: every core variant has a pass"
    );
    let kinds = s["kinds"].as_array().unwrap();
    assert_eq!(kinds.len(), 13);
    let counts: Vec<(String, usize)> = kinds
        .iter()
        .map(|k| {
            (
                format!(
                    "{}:{}",
                    k["media"].as_str().unwrap(),
                    k["id"].as_str().unwrap()
                ),
                k["params"].as_array().unwrap().len(),
            )
        })
        .collect();
    let expect = [
        ("video:chroma_key", 4),
        ("video:color_correction", 6),
        ("video:scroll", 2),
        ("video:lut", 2),
        ("video:background_removal", 4),
        ("video:plugin", 2),
        ("audio:gain", 1),
        ("audio:noise_suppression", 0),
        ("audio:noise_gate", 5),
        ("audio:compressor", 5),
        ("audio:limiter", 2),
        ("audio:plugin", 2),
        ("audio:vst3", 4),
    ];
    let got: Vec<(&str, usize)> = counts.iter().map(|(a, n)| (a.as_str(), *n)).collect();
    assert_eq!(got, expect);
    let allowed: BTreeSet<&str> = [
        "bool", "int", "float", "text", "path", "color", "enum", "rgb",
    ]
    .into();
    for k in kinds {
        assert_eq!(k["implemented"], true);
        for key in [
            "id",
            "label",
            "media",
            "category",
            "help",
            "implemented",
            "params",
        ] {
            assert!(k.get(key).is_some(), "{key}");
        }
        let mut ids = BTreeSet::new();
        for p in k["params"].as_array().unwrap() {
            for key in [
                "id", "label", "help", "kind", "min", "max", "step", "unit", "default", "options",
                "advanced",
            ] {
                assert!(p.get(key).is_some(), "{} lacks {key}", p["id"]);
            }
            assert!(allowed.contains(p["kind"].as_str().unwrap()));
            assert!(ids.insert(p["id"].as_str().unwrap()), "duplicate param id");
            if matches!(p["kind"].as_str().unwrap(), "int" | "float") {
                let (lo, hi, d) = (
                    p["min"].as_f64().unwrap(),
                    p["max"].as_f64().unwrap(),
                    p["default"].as_f64().unwrap(),
                );
                assert!(lo < hi && lo <= d && d <= hi, "{}: {lo} {d} {hi}", p["id"]);
                assert!(p["step"].as_f64().unwrap() > 0.0);
            }
        }
    }
    // Whole-number ranges print as integers.
    let chroma = kinds.iter().find(|k| k["id"] == "chroma_key").unwrap();
    assert_eq!(chroma["params"][1]["min"], json!(1));
    assert_eq!(chroma["params"][1]["max"], json!(1000));
    assert_eq!(chroma["params"][0]["default"], json!([0, 255, 0]));
    assert_eq!(s["common"][0]["id"], "enabled");
    assert_eq!(s["limits"]["background_removal_per_chain"], 1);
}

#[test]
fn a_planned_kind_leaves_kinds_and_is_refused_everywhere() {
    let table = Table::build(&[(Media::Video, "scroll", "no GPU pass yet")]);
    let s = schema_for(&table);
    assert!(s["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .all(|k| !(k["id"] == "scroll" && k["media"] == "video")));
    assert_eq!(s["planned"][0]["id"], "scroll");
    assert_eq!(s["planned"][0]["media"], "video");
    assert_eq!(s["planned"][0]["reason"], "no GPU pass yet");
    let chain = json!([{"kind":"scroll","enabled":true,"speed_x":1.0,"speed_y":0.0}]);
    let rep = validate_chain(&table, Media::Video, &chain);
    assert_eq!(errs(&rep), [("[0].kind".to_string(), "planned")]);
    assert!(rep.errors[0].message.contains("no GPU pass yet"));
    assert!(chain::add(&table, Media::Video, "[]", r#"{"kind":"scroll"}"#).is_err());
    // Audio "scroll" does not exist, and video "gain" neither.
    assert!(table.find(Media::Audio, "scroll").is_none());
}

// ------------------------------------------------------------------------------- validation

fn one(media: Media, f: Value) -> Report {
    validate_chain(t(), media, &json!([f]))
}

fn with(kind: &str, media: Media, key: &str, v: Value) -> Value {
    let mut f = full_default(t().find(media, kind).unwrap());
    f[key] = v;
    f
}

#[test]
fn ranges_types_and_the_edges() {
    for k in &t().kinds {
        for p in &k.params {
            let path = format!("[0].{}", p.id);
            match p.kind {
                PKind::Int | PKind::Float => {
                    let (lo, hi) = (p.min.unwrap(), p.max.unwrap());
                    let num = |x: f64| {
                        if p.kind == PKind::Int {
                            json!(x as u64)
                        } else {
                            json!(x)
                        }
                    };
                    for edge in [lo, hi, p.default.as_f64().unwrap()] {
                        let rep = one(k.media, with(k.id, k.media, p.id, num(edge)));
                        assert!(
                            rep.errors.iter().all(|e| e.is_incomplete()),
                            "{} {} {edge}: {:?}",
                            k.id,
                            p.id,
                            hard(&rep)
                        );
                        typed_check(k.media, &json!([with(k.id, k.media, p.id, num(edge))]))
                            .unwrap();
                    }
                    let above = if p.kind == PKind::Int {
                        json!(hi as u64 + 1)
                    } else {
                        json!(hi + 0.5)
                    };
                    let rep = one(k.media, with(k.id, k.media, p.id, above));
                    assert_eq!(
                        hard(&rep),
                        [(path.clone(), "range")],
                        "{} {} above",
                        k.id,
                        p.id
                    );
                    if lo >= 1.0 || p.kind == PKind::Float {
                        let below = if p.kind == PKind::Int {
                            json!(lo as u64 - 1)
                        } else {
                            json!(lo - 0.5)
                        };
                        let rep = one(k.media, with(k.id, k.media, p.id, below));
                        assert_eq!(
                            hard(&rep),
                            [(path.clone(), "range")],
                            "{} {} below",
                            k.id,
                            p.id
                        );
                    }
                    for wrong in [json!("12"), json!(true), json!(null), json!([1]), json!({})] {
                        let rep = one(k.media, with(k.id, k.media, p.id, wrong));
                        assert_eq!(hard(&rep), [(path.clone(), "type")], "{} {}", k.id, p.id);
                    }
                    if p.kind == PKind::Int {
                        // 400.0 and 400.5 are not whole numbers to serde either.
                        for frac in [json!(400.0), json!(12.5)] {
                            let rep = one(k.media, with(k.id, k.media, p.id, frac.clone()));
                            assert_eq!(rep.errors.len(), 1, "{} {} {frac}", k.id, p.id);
                        }
                        let rep = one(k.media, with(k.id, k.media, p.id, json!(-1)));
                        assert_eq!(hard(&rep), [(path, "range")]);
                    }
                }
                PKind::Text | PKind::Path => {
                    for wrong in [json!(1), json!(true), json!(null), json!(["a"])] {
                        let rep = one(k.media, with(k.id, k.media, p.id, wrong));
                        assert!(
                            rep.errors
                                .iter()
                                .any(|e| e.path == path && e.code == "type"),
                            "{} {}",
                            k.id,
                            p.id
                        );
                    }
                    let long = "x".repeat(p.max_len.unwrap() + 1);
                    let rep = one(k.media, with(k.id, k.media, p.id, json!(long)));
                    assert!(
                        rep.errors
                            .iter()
                            .any(|e| e.path == path && e.code == "too_long"),
                        "{} {}",
                        k.id,
                        p.id
                    );
                    let rep = one(k.media, with(k.id, k.media, p.id, json!("a\u{0}b")));
                    assert!(
                        rep.errors
                            .iter()
                            .any(|e| e.path == path && e.code == "invalid"),
                        "{} {}",
                        k.id,
                        p.id
                    );
                }
                PKind::Rgb => {
                    for (v, code) in [
                        (json!([0, 255]), "type"),
                        (json!([0, 255, 0, 0]), "type"),
                        (json!("#00ff00"), "type"),
                        (json!([0, 256, 0]), "range"),
                        (json!([0, -1, 0]), "type"),
                        (json!([0, 1.5, 0]), "type"),
                    ] {
                        let rep = one(k.media, with(k.id, k.media, p.id, v.clone()));
                        assert!(
                            rep.errors
                                .iter()
                                .any(|e| e.path.starts_with(&path) && e.code == code),
                            "{v}: {:?}",
                            hard(&rep)
                        );
                    }
                    for good in [json!([0, 0, 0]), json!([255, 255, 255])] {
                        let f = with(k.id, k.media, p.id, good);
                        assert!(one(k.media, f.clone()).errors.is_empty());
                        typed_check(k.media, &json!([f])).unwrap();
                    }
                }
                _ => {}
            }
        }
    }
}

#[test]
fn shape_kind_enabled_and_unknown_settings() {
    let v = Media::Video;
    let rep = |c: Value| validate_chain(t(), v, &c);
    assert_eq!(errs(&rep(json!({"a":1}))), [("".to_string(), "shape")]);
    assert_eq!(errs(&rep(json!("x"))), [("".to_string(), "shape")]);
    assert_eq!(errs(&rep(json!([1]))), [("[0]".to_string(), "shape")]);
    assert_eq!(
        errs(&rep(json!([{}]))),
        [("[0].kind".to_string(), "missing")]
    );
    assert_eq!(
        errs(&rep(json!([{"kind":5}]))),
        [("[0].kind".to_string(), "type")]
    );
    assert_eq!(
        errs(&rep(json!([{"kind":"nope","enabled":true}]))),
        [("[0].kind".to_string(), "unknown_kind")]
    );
    // A video chain refuses an audio kind and the other way round.
    assert_eq!(
        errs(&rep(json!([{"kind":"gain","enabled":true,"db":1.0}]))),
        [("[0].kind".to_string(), "unknown_kind")]
    );
    assert_eq!(
        errs(&validate_chain(
            t(),
            Media::Audio,
            &json!([{"kind":"scroll","enabled":true}])
        )),
        [("[0].kind".to_string(), "unknown_kind")]
    );
    let mut f = full_default(t().find(v, "scroll").unwrap());
    f.as_object_mut().unwrap().remove("enabled");
    assert_eq!(
        errs(&rep(json!([f.clone()]))),
        [("[0].enabled".to_string(), "missing")]
    );
    f["enabled"] = json!("yes");
    assert_eq!(
        errs(&rep(json!([f.clone()]))),
        [("[0].enabled".to_string(), "type")]
    );
    f["enabled"] = json!(true);
    f["speed_z"] = json!(1);
    assert_eq!(
        errs(&rep(json!([f]))),
        [("[0].speed_z".to_string(), "unknown_param")]
    );
    let mut f = full_default(t().find(v, "scroll").unwrap());
    f.as_object_mut().unwrap().remove("speed_y");
    assert_eq!(
        errs(&rep(json!([f]))),
        [("[0].speed_y".to_string(), "missing")]
    );
    // Optional settings may be absent.
    assert!(rep(json!([{"kind":"background_removal","enabled":false}]))
        .errors
        .is_empty());
    assert!(rep(json!([])).errors.is_empty());
    // Too many.
    let many: Vec<Value> = (0..=MAX_FILTERS)
        .map(|_| json!({"kind":"scroll","enabled":true,"speed_x":1,"speed_y":2}))
        .collect();
    assert_eq!(
        errs(&rep(Value::Array(many))),
        [("".to_string(), "too_many")]
    );
    let max: Vec<Value> = (0..MAX_FILTERS)
        .map(|_| json!({"kind":"scroll","enabled":true,"speed_x":1,"speed_y":2}))
        .collect();
    assert!(rep(Value::Array(max)).errors.is_empty());
}

#[test]
fn only_one_background_removal_per_chain() {
    let bg = |enabled: bool| json!({"kind":"background_removal","enabled":enabled});
    let scroll = json!({"kind":"scroll","enabled":true,"speed_x":1,"speed_y":0});
    let v = Media::Video;
    assert!(validate_chain(t(), v, &json!([bg(true)])).errors.is_empty());
    let rep = validate_chain(t(), v, &json!([bg(true), scroll.clone(), bg(true)]));
    assert_eq!(errs(&rep), [("[2]".to_string(), "duplicate")]);
    assert!(rep.errors[0].message.contains("[0]"));
    // A disabled one still counts: the rule is per chain.
    assert_eq!(
        errs(&validate_chain(t(), v, &json!([bg(false), bg(true)]))),
        [("[1]".to_string(), "duplicate")]
    );
    let three = validate_chain(t(), v, &json!([bg(true), bg(true), bg(true)]));
    assert_eq!(three.errors.len(), 2);
    // Audio has no such rule.
    let g = json!({"kind":"gain","enabled":true,"db":1});
    assert!(validate_chain(t(), Media::Audio, &json!([g.clone(), g]))
        .errors
        .is_empty());
}

#[test]
fn incomplete_filters_plugin_settings_vst3_cid_and_gate_warning() {
    let v = Media::Video;
    // LUT without a file: an error for validate (so Apply refuses), but `empty`, which ops tolerate.
    let rep = one(
        v,
        json!({"kind":"lut","enabled":true,"path":"","amount":1.0}),
    );
    assert_eq!(errs(&rep), [("[0].path".to_string(), "empty")]);
    let rep = one(
        v,
        json!({"kind":"lut","enabled":true,"path":"   ","amount":1.0}),
    );
    assert_eq!(errs(&rep), [("[0].path".to_string(), "empty")]);
    assert!(one(
        v,
        json!({"kind":"lut","enabled":true,"path":"C:\\luts\\a.cube","amount":1.0})
    )
    .errors
    .is_empty());
    let rep = one(v, json!({"kind":"plugin","enabled":true,"plugin":""}));
    assert_eq!(errs(&rep), [("[0].plugin".to_string(), "empty")]);
    for (settings, ok) in [
        ("", true),
        ("  ", true),
        ("{}", true),
        ("{\"a\":1}", true),
        ("[1]", false),
        ("nope", false),
        ("5", false),
    ] {
        let rep = one(
            v,
            json!({"kind":"plugin","enabled":true,"plugin":"p","settings":settings}),
        );
        assert_eq!(rep.errors.is_empty(), ok, "{settings:?}");
        if !ok {
            assert_eq!(errs(&rep), [("[0].settings".to_string(), "json")]);
        }
    }
    let vst =
        |cid: &str| json!({"kind":"vst3","enabled":true,"path":"C:\\a.vst3","cid":cid,"name":"n"});
    let a = Media::Audio;
    assert!(one(a, vst("0123456789ABCDEF0123456789abcdef"))
        .errors
        .is_empty());
    for bad in [
        "xyz",
        "0123",
        "0123456789ABCDEF0123456789abcdeg",
        "{0123456789ABCDEF0123456789abcdef}",
    ] {
        assert_eq!(
            errs(&one(a, vst(bad))),
            [("[0].cid".to_string(), "format")],
            "{bad}"
        );
    }
    // Gate: a warning, not an error.
    let rep = one(
        a,
        json!({"kind":"noise_gate","enabled":true,"open_db":-40,"close_db":-30,"attack_ms":5,"hold_ms":5,"release_ms":5}),
    );
    assert!(rep.errors.is_empty());
    assert_eq!(rep.warnings.len(), 1);
    assert_eq!(rep.warnings[0].code, "order");
}

#[test]
fn check_paths_is_the_only_call_that_looks_at_the_disk() {
    let dir = tmp("paths");
    let real = dir.join("a.cube");
    std::fs::write(&real, "x").unwrap();
    let chain = json!([
        {"kind":"lut","enabled":true,"path":real.to_string_lossy(),"amount":1},
        {"kind":"lut","enabled":true,"path":dir.join("gone.cube").to_string_lossy(),"amount":1},
        {"kind":"lut","enabled":true,"path":"","amount":1},
    ]);
    let issues = check_paths(t(), Media::Video, &chain);
    assert_eq!(issues.len(), 1);
    assert_eq!(
        (issues[0].path.as_str(), issues[0].code),
        ("[1].path", "missing_file")
    );
    // The ordinary validation never stats: the missing file passes it.
    let rep = validate_chain(t(), Media::Video, &chain);
    assert_eq!(errs(&rep), [("[2].path".to_string(), "empty")]);
}

// A tiny deterministic generator for the fuzz test.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn random_value(r: &mut Rng, p: Option<&Param>) -> Value {
    match r.below(14) {
        0..=2 => p.map_or(json!(1), |p| p.default.clone()),
        3 => json!(r.below(2000)),
        4 => json!(-(r.below(500) as i64)),
        5 => json!(r.below(100000) as f64 / 100.0 - 400.0),
        6 => json!(1e30),
        7 => json!("text"),
        8 => json!(""),
        9 => json!(true),
        10 => json!(null),
        11 => json!([r.below(300), r.below(300), r.below(300)]),
        12 => json!({"a": 1}),
        _ => json!(format!("{{\"k\": {}}}", r.below(9))),
    }
}

#[test]
fn a_chain_that_validates_always_deserializes_into_the_real_types() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let mut accepted = [0usize; 2];
    for round in 0..40_000 {
        let media = if round % 2 == 0 {
            Media::Video
        } else {
            Media::Audio
        };
        let kinds: Vec<&Kind> = t().kinds.iter().filter(|k| k.media == media).collect();
        let n = r.below(4);
        let mut chain = Vec::new();
        for _ in 0..n {
            let k = kinds[r.below(kinds.len())];
            let mut o = Map::new();
            if r.below(40) != 0 {
                o.insert("kind".into(), json!(k.id));
            }
            if r.below(10) != 0 {
                o.insert(
                    "enabled".into(),
                    if r.below(8) == 0 {
                        random_value(&mut r, None)
                    } else {
                        json!(r.below(2) == 0)
                    },
                );
            }
            for p in &k.params {
                match r.below(8) {
                    0 => {}
                    1 | 2 => {
                        o.insert(p.id.into(), random_value(&mut r, Some(p)));
                    }
                    _ => {
                        o.insert(p.id.into(), p.default.clone());
                    }
                }
            }
            if r.below(30) == 0 {
                o.insert("extra".into(), json!(1));
            }
            chain.push(Value::Object(o));
        }
        let chain = Value::Array(chain);
        let rep = validate_chain(t(), media, &chain);
        if rep.errors.is_empty() {
            accepted[(round % 2) as usize] += 1;
            let ok = typed_check(media, &chain);
            assert!(
                ok.is_ok(),
                "validated but does not deserialize: {chain} -> {:?}",
                ok.err()
            );
        }
    }
    assert!(
        accepted[0] > 500 && accepted[1] > 500,
        "the fuzz test must reach valid chains: {accepted:?}"
    );
}

// ---------------------------------------------------------------------------- chain operations

fn scroll(x: f64) -> String {
    format!(r#"{{"kind":"scroll","enabled":true,"speed_x":{x},"speed_y":0}}"#)
}

fn gain(db: f64) -> String {
    format!(r#"{{"kind":"gain","enabled":true,"db":{db}}}"#)
}

fn chain3() -> String {
    format!("[{},{},{}]", scroll(1.0), scroll(2.0), scroll(3.0))
}

fn xs(chain: &str) -> Vec<f64> {
    serde_json::from_str::<Vec<Value>>(chain)
        .unwrap()
        .iter()
        .map(|f| f["speed_x"].as_f64().unwrap())
        .collect()
}

fn code(r: Result<String, chain::Fail>) -> i32 {
    r.unwrap_err().0
}

#[test]
fn add_appends_fills_defaults_and_refuses_bad_input() {
    let v = Media::Video;
    let out = chain::add(t(), v, "[]", r#"{"kind":"scroll"}"#).unwrap();
    let f: Value = serde_json::from_str::<Vec<Value>>(&out).unwrap().remove(0);
    assert_eq!(
        (f["kind"].clone(), f["enabled"].clone()),
        (json!("scroll"), json!(true))
    );
    assert_eq!(
        (f["speed_x"].as_f64(), f["speed_y"].as_f64()),
        (Some(50.0), Some(0.0))
    );
    assert_eq!(f.as_object().unwrap().len(), 4);
    // Order: appended last.
    let out = chain::add(t(), v, &chain3(), &scroll(9.0)).unwrap();
    assert_eq!(xs(&out), [1.0, 2.0, 3.0, 9.0]);
    // Patch-like overrides in the new filter are honoured; enabled false is kept.
    let out = chain::add(
        t(),
        v,
        "[]",
        r#"{"kind":"chroma_key","enabled":false,"similarity":500}"#,
    )
    .unwrap();
    let f: Value = serde_json::from_str::<Vec<Value>>(&out).unwrap().remove(0);
    assert_eq!(
        (
            f["enabled"].clone(),
            f["similarity"].clone(),
            f["smoothness"].clone()
        ),
        (json!(false), json!(500), json!(80))
    );
    // Every kind can be added with just its name; the result deserializes.
    for k in t().kinds.iter().filter(|k| k.media == v) {
        let out = chain::add(t(), v, "[]", &format!(r#"{{"kind":"{}"}}"#, k.id)).unwrap();
        typed_check(v, &serde_json::from_str(&out).unwrap()).unwrap();
    }
    for k in t().kinds.iter().filter(|k| k.media == Media::Audio) {
        let out = chain::add(
            t(),
            Media::Audio,
            "[]",
            &format!(r#"{{"kind":"{}"}}"#, k.id),
        )
        .unwrap();
        typed_check(Media::Audio, &serde_json::from_str(&out).unwrap()).unwrap();
    }
    // Refusals (all E_INVALID, nothing returned).
    for bad in [
        r#"{"kind":"nope"}"#,
        r#"{"kind":"gain"}"#,
        r#"{"kind":"scroll","speed_x":9999}"#,
        r#"{"kind":"scroll","speed_x":"fast"}"#,
        r#"{"kind":"scroll","bogus":1}"#,
        r#"{"enabled":true}"#,
        r#"[1]"#,
        r#"nope"#,
    ] {
        assert_eq!(
            code(chain::add(t(), v, "[]", bad)),
            FERROUS_FILTERS_E_INVALID,
            "{bad}"
        );
    }
    assert_eq!(
        code(chain::add(t(), v, "{}", &scroll(1.0))),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        code(chain::add(t(), v, "nope", &scroll(1.0))),
        FERROUS_FILTERS_E_INVALID
    );
    // A second background removal is refused; the first is fine.
    let one = chain::add(t(), v, "[]", r#"{"kind":"background_removal"}"#).unwrap();
    assert_eq!(
        code(chain::add(t(), v, &one, r#"{"kind":"background_removal"}"#)),
        FERROUS_FILTERS_E_INVALID
    );
    // A full chain refuses one more.
    let full = Value::Array(
        (0..MAX_FILTERS)
            .map(|_| serde_json::from_str(&scroll(1.0)).unwrap())
            .collect(),
    )
    .to_string();
    assert_eq!(
        code(chain::add(t(), v, &full, &scroll(1.0))),
        FERROUS_FILTERS_E_INVALID
    );
    // An empty LUT is accepted (incomplete) but reported by validate.
    let lut = chain::add(t(), v, "[]", r#"{"kind":"lut"}"#).unwrap();
    assert!(lut.contains(r#""path":"""#));
    assert!(
        !validate_chain(t(), v, &serde_json::from_str(&lut).unwrap())
            .errors
            .is_empty()
    );
}

#[test]
fn remove_first_middle_last_and_out_of_bounds() {
    let v = Media::Video;
    assert_eq!(
        xs(&chain::remove(t(), v, &chain3(), 0).unwrap()),
        [2.0, 3.0]
    );
    assert_eq!(
        xs(&chain::remove(t(), v, &chain3(), 1).unwrap()),
        [1.0, 3.0]
    );
    assert_eq!(
        xs(&chain::remove(t(), v, &chain3(), 2).unwrap()),
        [1.0, 2.0]
    );
    assert_eq!(
        chain::remove(t(), v, &format!("[{}]", scroll(1.0)), 0).unwrap(),
        "[]"
    );
    for i in [3, 4, 1000, u32::MAX] {
        assert_eq!(
            code(chain::remove(t(), v, &chain3(), i)),
            FERROUS_FILTERS_E_RANGE,
            "{i}"
        );
    }
    assert_eq!(
        code(chain::remove(t(), v, "[]", 0)),
        FERROUS_FILTERS_E_RANGE
    );
    assert!(chain::remove(t(), v, &chain3(), 5)
        .unwrap_err()
        .1
        .contains("outside the chain"));
}

#[test]
fn move_first_last_adjacent_noop_and_out_of_bounds() {
    let v = Media::Video;
    let m = |f, to| chain::move_to(t(), v, &chain3(), f, to).map(|c| xs(&c));
    assert_eq!(m(0, 2).unwrap(), [2.0, 3.0, 1.0]);
    assert_eq!(m(2, 0).unwrap(), [3.0, 1.0, 2.0]);
    assert_eq!(m(0, 1).unwrap(), [2.0, 1.0, 3.0]);
    assert_eq!(m(1, 0).unwrap(), [2.0, 1.0, 3.0]);
    assert_eq!(m(1, 2).unwrap(), [1.0, 3.0, 2.0]);
    for i in 0..3 {
        assert_eq!(m(i, i).unwrap(), [1.0, 2.0, 3.0], "no-op {i}");
    }
    assert_eq!(
        serde_json::from_str::<Value>(&chain::move_to(t(), v, &chain3(), 1, 1).unwrap()).unwrap(),
        serde_json::from_str::<Value>(&chain3()).unwrap()
    );
    assert_eq!(m(3, 0).unwrap_err().0, FERROUS_FILTERS_E_RANGE);
    assert_eq!(m(0, 3).unwrap_err().0, FERROUS_FILTERS_E_RANGE);
    assert_eq!(m(u32::MAX, 0).unwrap_err().0, FERROUS_FILTERS_E_RANGE);
    assert_eq!(
        code(chain::move_to(t(), v, "[]", 0, 0)),
        FERROUS_FILTERS_E_RANGE
    );
    // A single filter can only "move" onto itself.
    let one = format!("[{}]", scroll(5.0));
    assert!(chain::move_to(t(), v, &one, 0, 0).is_ok());
    assert_eq!(
        code(chain::move_to(t(), v, &one, 0, 1)),
        FERROUS_FILTERS_E_RANGE
    );
}

#[test]
fn set_enabled_and_patch() {
    let v = Media::Video;
    let off = chain::set_enabled(t(), v, &chain3(), 1, false).unwrap();
    let f: Vec<Value> = serde_json::from_str(&off).unwrap();
    assert_eq!(
        [
            f[0]["enabled"].clone(),
            f[1]["enabled"].clone(),
            f[2]["enabled"].clone()
        ],
        [json!(true), json!(false), json!(true)]
    );
    let on = chain::set_enabled(t(), v, &off, 1, true).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&on).unwrap(),
        serde_json::from_str::<Value>(&chain3()).unwrap()
    );
    assert!(chain::set_enabled(t(), v, &chain3(), 2, false).is_ok());
    assert_eq!(
        code(chain::set_enabled(t(), v, &chain3(), 3, false)),
        FERROUS_FILTERS_E_RANGE
    );
    assert_eq!(
        code(chain::set_enabled(t(), v, "[]", 0, true)),
        FERROUS_FILTERS_E_RANGE
    );

    // Patch: shallow merge, other settings untouched.
    let p = chain::patch(t(), v, &chain3(), 1, r#"{"speed_y":-5.5}"#).unwrap();
    let f: Vec<Value> = serde_json::from_str(&p).unwrap();
    assert_eq!(
        (f[1]["speed_x"].as_f64(), f[1]["speed_y"].as_f64()),
        (Some(2.0), Some(-5.5))
    );
    assert_eq!(f[0], serde_json::from_str::<Value>(&scroll(1.0)).unwrap());
    // Enabled and the same kind may ride along.
    let p = chain::patch(
        t(),
        v,
        &chain3(),
        0,
        r#"{"kind":"scroll","enabled":false,"speed_x":7}"#,
    )
    .unwrap();
    let f: Vec<Value> = serde_json::from_str(&p).unwrap();
    assert_eq!(
        (f[0]["enabled"].clone(), f[0]["speed_x"].as_f64()),
        (json!(false), Some(7.0))
    );
    // Refusals.
    for (patch, why) in [
        (r#"{"speed_z":1}"#, "unknown setting"),
        (r#"{"kind":"chroma_key"}"#, "kind change"),
        (r#"{"speed_x":501}"#, "range"),
        (r#"{"speed_x":"a"}"#, "type"),
        (r#"[1]"#, "not an object"),
        (r#"nope"#, "not JSON"),
        (r#"{"enabled":"yes"}"#, "enabled type"),
    ] {
        assert_eq!(
            code(chain::patch(t(), v, &chain3(), 0, patch)),
            FERROUS_FILTERS_E_INVALID,
            "{why}"
        );
    }
    assert_eq!(
        code(chain::patch(t(), v, &chain3(), 3, "{}")),
        FERROUS_FILTERS_E_RANGE
    );
    assert!(chain::patch(t(), v, &chain3(), 0, "{}").is_ok());
    // Finishing an incomplete LUT with a path.
    let lut = chain::add(t(), v, "[]", r#"{"kind":"lut"}"#).unwrap();
    let done = chain::patch(t(), v, &lut, 0, r#"{"path":"C:\\luts\\film.cube"}"#).unwrap();
    assert!(
        validate_chain(t(), v, &serde_json::from_str(&done).unwrap())
            .errors
            .is_empty()
    );
    // A patch that makes a second background removal impossible cannot change the kind, and
    // enabling a duplicate that was already in the chain is not a way around the rule.
    let two_audio = format!("[{},{}]", gain(1.0), gain(2.0));
    assert!(chain::patch(t(), Media::Audio, &two_audio, 1, r#"{"db":3}"#).is_ok());
    // Plugin settings must be a JSON object.
    let pl = chain::add(t(), v, "[]", r#"{"kind":"plugin","plugin":"p"}"#).unwrap();
    assert!(chain::patch(t(), v, &pl, 0, r#"{"settings":"{\"a\":1}"}"#).is_ok());
    assert_eq!(
        code(chain::patch(t(), v, &pl, 0, r#"{"settings":"[1]"}"#)),
        FERROUS_FILTERS_E_INVALID
    );
}

#[test]
fn operations_tolerate_an_incomplete_filter_elsewhere_in_the_chain() {
    // The egui editor stores a LUT with no file; removing another filter must still work.
    let chain_text = format!(
        r#"[{},{{"kind":"lut","enabled":true,"path":"","amount":1}}]"#,
        scroll(1.0)
    );
    let v = Media::Video;
    assert!(chain::remove(t(), v, &chain_text, 0).is_ok());
    assert!(chain::move_to(t(), v, &chain_text, 0, 1).is_ok());
    assert!(chain::set_enabled(t(), v, &chain_text, 0, false).is_ok());
    // But a real error elsewhere is not tolerated.
    let broken = format!(
        r#"[{},{{"kind":"scroll","enabled":true,"speed_x":9999,"speed_y":0}}]"#,
        scroll(1.0)
    );
    assert_eq!(
        code(chain::remove(t(), v, &broken, 0)),
        FERROUS_FILTERS_E_INVALID
    );
}

#[test]
fn operations_never_leave_a_chain_the_real_types_refuse() {
    // Run a random sequence of operations; every Ok result must deserialize.
    let mut r = Rng(0xDEAD_BEEF_1234_5678);
    for media in [Media::Video, Media::Audio] {
        let kinds: Vec<&Kind> = t().kinds.iter().filter(|k| k.media == media).collect();
        let mut chain = "[]".to_string();
        let mut oks = 0;
        for _ in 0..3000 {
            let k = kinds[r.below(kinds.len())];
            let idx = r.below(6) as u32;
            let res = match r.below(5) {
                0 => chain::add(t(), media, &chain, &format!(r#"{{"kind":"{}"}}"#, k.id)),
                1 => chain::remove(t(), media, &chain, idx),
                2 => chain::move_to(t(), media, &chain, idx, r.below(6) as u32),
                3 => chain::set_enabled(t(), media, &chain, idx, r.below(2) == 0),
                _ => {
                    let p = &k
                        .params
                        .get(r.below(k.params.len().max(1)))
                        .map(|p| (p.id, random_value(&mut r, Some(p))));
                    match p {
                        Some((id, v)) => {
                            chain::patch(t(), media, &chain, idx, &json!({ *id: v }).to_string())
                        }
                        None => continue,
                    }
                }
            };
            if let Ok(next) = res {
                oks += 1;
                typed_check(media, &serde_json::from_str(&next).unwrap()).unwrap();
                if serde_json::from_str::<Vec<Value>>(&next).unwrap().len() <= 10 {
                    chain = next;
                } else {
                    chain = "[]".into();
                }
            }
        }
        assert!(oks > 500, "{oks}");
    }
}

// --------------------------------------------------------------------------------------- rows

fn rows(media: Media, c: &str) -> Vec<Value> {
    let v = chain::describe(t(), media, c).unwrap();
    assert_eq!(v["schema"], "ferrous.filters.rows/1");
    v["rows"].as_array().unwrap().clone()
}

fn summary_of(media: Media, f: &str) -> String {
    rows(media, &format!("[{f}]"))[0]["summary"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn describe_summaries() {
    let v = Media::Video;
    let a = Media::Audio;
    let add = |m: Media, text: &str| chain::add(t(), m, "[]", text).unwrap();
    let first = |m: Media, text: &str| {
        let c = add(m, text);
        summary_of(
            m,
            &serde_json::from_str::<Vec<Value>>(&c).unwrap()[0].to_string(),
        )
    };
    assert_eq!(
        first(v, r#"{"kind":"chroma_key"}"#),
        "Chroma Key · similarity 400"
    );
    assert_eq!(
        first(v, r#"{"kind":"chroma_key","similarity":650}"#),
        "Chroma Key · similarity 650"
    );
    assert_eq!(
        first(v, r#"{"kind":"color_correction"}"#),
        "Color Correction · no changes"
    );
    assert_eq!(
        first(
            v,
            r#"{"kind":"color_correction","brightness":0.1,"saturation":0.5}"#
        ),
        "Color Correction · brightness 0.1, saturation 0.5"
    );
    assert_eq!(
        first(
            v,
            r#"{"kind":"color_correction","gamma":1,"contrast":2,"brightness":0.25,"hue_shift":30,"opacity":0.5}"#
        ),
        "Color Correction · gamma 1, contrast 2, brightness 0.25"
    );
    assert_eq!(
        first(v, r#"{"kind":"color_correction","hue_shift":30}"#),
        "Color Correction · hue shift 30°"
    );
    assert_eq!(
        first(v, r#"{"kind":"scroll"}"#),
        "Scroll · horizontal 50 px/s, vertical 0 px/s"
    );
    assert_eq!(
        first(v, r#"{"kind":"lut"}"#),
        "Apply LUT · no file chosen, amount 1"
    );
    assert_eq!(
        first(
            v,
            r#"{"kind":"lut","path":"C:\\luts\\film.cube","amount":0.5}"#
        ),
        "Apply LUT · film.cube, amount 0.5"
    );
    assert_eq!(
        first(v, r#"{"kind":"lut","path":"/home/a/b.cube"}"#),
        "Apply LUT · b.cube, amount 1"
    );
    assert_eq!(
        first(v, r#"{"kind":"background_removal"}"#),
        "Background Removal · threshold 0.5"
    );
    assert_eq!(
        first(v, r#"{"kind":"plugin","plugin":"my.plugin"}"#),
        "Plugin Filter · my.plugin"
    );
    assert_eq!(first(v, r#"{"kind":"plugin"}"#), "Plugin Filter · not set");
    assert_eq!(first(a, r#"{"kind":"gain","db":3}"#), "Gain · 3 dB");
    assert_eq!(first(a, r#"{"kind":"gain","db":-2.5}"#), "Gain · -2.5 dB");
    assert_eq!(
        first(a, r#"{"kind":"noise_suppression"}"#),
        "Noise Suppression"
    );
    assert_eq!(
        first(a, r#"{"kind":"noise_gate"}"#),
        "Noise Gate · close threshold -32 dB, open threshold -26 dB"
    );
    assert_eq!(
        first(a, r#"{"kind":"compressor"}"#),
        "Compressor · ratio 10:1, threshold -18 dB"
    );
    assert_eq!(
        first(a, r#"{"kind":"limiter"}"#),
        "Limiter · threshold -6 dB"
    );
    assert_eq!(
        first(a, r#"{"kind":"vst3","name":"Pro-Q 3"}"#),
        "VST3 Plugin · Pro-Q 3"
    );
    assert_eq!(first(a, r#"{"kind":"vst3"}"#), "VST3 Plugin");
    let long = "n".repeat(60);
    assert_eq!(
        first(a, &format!(r#"{{"kind":"vst3","name":"{long}"}}"#)),
        format!("VST3 Plugin · {}…", "n".repeat(39))
    );
}

#[test]
fn describe_rows_carry_index_id_enabled_and_problems() {
    let c = format!(
        r#"[{},{{"kind":"lut","enabled":false,"path":"","amount":1}},{{"kind":"scroll","enabled":true,"speed_x":9999,"speed_y":0}},{{"kind":"nope","enabled":true}},5]"#,
        scroll(1.0)
    );
    let r = rows(Media::Video, &c);
    assert_eq!(r.len(), 5);
    assert_eq!(
        (
            r[0]["index"].clone(),
            r[0]["id"].clone(),
            r[0]["label"].clone()
        ),
        (json!(0), json!("scroll"), json!("Scroll"))
    );
    assert_eq!(
        (
            r[0]["enabled"].clone(),
            r[0]["incomplete"].clone(),
            r[0]["valid"].clone()
        ),
        (json!(true), json!(false), json!(true))
    );
    assert_eq!(
        (
            r[1]["enabled"].clone(),
            r[1]["incomplete"].clone(),
            r[1]["valid"].clone()
        ),
        (json!(false), json!(true), json!(true))
    );
    assert_eq!(r[2]["valid"], false);
    assert!(r[2]["error"].as_str().unwrap().contains("Horizontal"));
    assert_eq!(
        (r[3]["label"].clone(), r[3]["valid"].clone()),
        (json!("Unknown filter"), json!(false))
    );
    assert_eq!(r[3]["summary"], "Unknown filter · nope");
    assert_eq!(r[4]["valid"], false);
    assert_eq!(
        chain::describe(t(), Media::Video, "[]").unwrap()["rows"],
        json!([])
    );
    assert_eq!(
        chain::describe(t(), Media::Video, "{}").unwrap_err().0,
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        chain::describe(t(), Media::Video, "x").unwrap_err().0,
        FERROUS_FILTERS_E_INVALID
    );
    let many = Value::Array((0..=MAX_FILTERS).map(|_| json!({})).collect()).to_string();
    assert_eq!(
        chain::describe(t(), Media::Video, &many).unwrap_err().0,
        FERROUS_FILTERS_E_TOO_LARGE
    );
}

// -------------------------------------------------------------------------------------- presets

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ffilt_unit_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn pc(r: Result<impl std::fmt::Debug, chain::Fail>) -> i32 {
    r.unwrap_err().0
}

fn save(dir: &std::path::Path, name: &str, media: Media, c: &str) -> Result<(), chain::Fail> {
    presets::save(t(), dir, name, media, c)
}

#[test]
fn preset_crud_duplicates_and_kinds() {
    let d = tmp("crud");
    assert_eq!(presets::list(t(), &d).unwrap()["presets"], json!([]));
    assert!(
        !d.join("filter-presets.json").exists(),
        "listing does not create the store"
    );
    save(&d, "Streamer", Media::Video, &chain3()).unwrap();
    save(&d, "Voice", Media::Audio, &format!("[{}]", gain(2.0))).unwrap();
    let l = presets::list(t(), &d).unwrap();
    assert_eq!(l["schema"], "ferrous.filter-presets/1");
    assert!(l["path"].as_str().unwrap().ends_with("filter-presets.json"));
    let names: Vec<&str> = l["presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Streamer", "Voice"]);
    assert_eq!(
        (
            l["presets"][0]["kind"].clone(),
            l["presets"][0]["count"].clone()
        ),
        (json!("video"), json!(3))
    );
    assert_eq!(l["presets"][1]["kind"], "audio");
    assert!(l["presets"][0]["bytes"].as_u64().unwrap() > 50);
    // Load (any case, surrounding spaces) returns the chain and its kind.
    let p = presets::load(t(), &d, "  streamer ").unwrap();
    assert_eq!(
        (p["name"].clone(), p["kind"].clone()),
        (json!("Streamer"), json!("video"))
    );
    assert_eq!(xs(&p["filters"].to_string()), [1.0, 2.0, 3.0]);
    // Duplicates ignore case and span both kinds.
    for dup in ["streamer", "STREAMER", " Streamer "] {
        assert_eq!(
            pc(save(&d, dup, Media::Video, "[]")),
            FERROUS_FILTERS_E_EXISTS,
            "{dup}"
        );
    }
    assert_eq!(
        pc(save(&d, "voice", Media::Video, "[]")),
        FERROUS_FILTERS_E_EXISTS
    );
    assert_eq!(
        pc(presets::load(t(), &d, "nope")),
        FERROUS_FILTERS_E_NOT_FOUND
    );
    presets::delete(t(), &d, "STREAMER").unwrap();
    assert_eq!(
        pc(presets::delete(t(), &d, "Streamer")),
        FERROUS_FILTERS_E_NOT_FOUND
    );
    assert_eq!(
        presets::list(t(), &d).unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Empty chains are fine; the store never leaves a .tmp, and is not the settings presets file.
    save(&d, "Empty", Media::Video, "[]").unwrap();
    assert!(!d.join("filter-presets.json.tmp").exists());
    assert!(!d.join("settings-presets.json").exists());
}

#[test]
fn preset_names_are_traversal_safe() {
    let d = tmp("names");
    for bad in [
        "",
        "   ",
        "../x",
        "..",
        "a..b",
        "a/b",
        "a\\b",
        "C:evil",
        "x:y",
        "a\u{0}b",
        "a\nb",
        "\t",
        "CON",
        "con",
        "NUL.txt",
        "com1",
        "LPT9",
        &"n".repeat(65),
    ] {
        assert_eq!(
            pc(save(&d, bad, Media::Video, "[]")),
            FERROUS_FILTERS_E_INVALID,
            "{bad:?}"
        );
        assert_eq!(
            pc(presets::load(t(), &d, bad)),
            FERROUS_FILTERS_E_INVALID,
            "{bad:?}"
        );
        assert_eq!(
            pc(presets::delete(t(), &d, bad)),
            FERROUS_FILTERS_E_INVALID,
            "{bad:?}"
        );
    }
    for good in [
        "Streamer 2",
        "Måns' mic",
        "a.b",
        &"n".repeat(64),
        "com10",
        "console",
    ] {
        save(&d, good, Media::Video, "[]").unwrap();
    }
    // Nothing but the store was written, and nothing outside the folder.
    let files: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["filter-presets.json"]);
}

#[test]
fn preset_chains_are_validated_and_bounded() {
    let d = tmp("bounds");
    assert_eq!(
        pc(save(
            &d,
            "bad",
            Media::Video,
            r#"[{"kind":"scroll","enabled":true,"speed_x":9999,"speed_y":0}]"#
        )),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        pc(save(
            &d,
            "bad",
            Media::Video,
            r#"[{"kind":"gain","enabled":true,"db":1}]"#
        )),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        pc(save(&d, "bad", Media::Video, "{}")),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        pc(save(&d, "bad", Media::Video, "nope")),
        FERROUS_FILTERS_E_INVALID
    );
    // An unfinished LUT is a legitimate thing to keep in a preset.
    save(
        &d,
        "wip",
        Media::Video,
        r#"[{"kind":"lut","enabled":true,"path":"","amount":1}]"#,
    )
    .unwrap();
    // More than 256 KiB in one chain.
    let big = "A".repeat(200_000);
    let vst =
        format!(r#"{{"kind":"vst3","enabled":true,"path":"","cid":"","name":"","state":"{big}"}}"#);
    assert_eq!(
        pc(save(&d, "huge", Media::Audio, &format!("[{vst},{vst}]"))),
        FERROUS_FILTERS_E_TOO_LARGE
    );
    save(&d, "ok-big", Media::Audio, &format!("[{vst}]")).unwrap();
    // 200 presets, then no more.
    let d2 = tmp("cap");
    for i in 0..200 {
        save(&d2, &format!("p{i}"), Media::Video, "[]").unwrap();
    }
    assert_eq!(
        pc(save(&d2, "one-too-many", Media::Video, "[]")),
        FERROUS_FILTERS_E_TOO_LARGE
    );
    assert_eq!(
        presets::list(t(), &d2).unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        200
    );
    presets::delete(t(), &d2, "p7").unwrap();
    save(&d2, "now-it-fits", Media::Video, "[]").unwrap();
}

#[test]
fn a_damaged_store_is_reported_and_never_touched() {
    let cases: [(&str, i32); 9] = [
        ("not json at all", FERROUS_FILTERS_E_CORRUPT),
        ("[1,2]", FERROUS_FILTERS_E_CORRUPT),
        (r#"{"presets":[]}"#, FERROUS_FILTERS_E_CORRUPT),
        (
            r#"{"schema":"ferrous.presets/1","presets":[]}"#,
            FERROUS_FILTERS_E_CORRUPT,
        ),
        (
            r#"{"schema":"ferrous.filter-presets/2","presets":[]}"#,
            FERROUS_FILTERS_E_VERSION,
        ),
        (
            r#"{"schema":"ferrous.filter-presets/1"}"#,
            FERROUS_FILTERS_E_CORRUPT,
        ),
        (
            r#"{"schema":"ferrous.filter-presets/1","presets":[{"name":"a","kind":"video","filters":[]},{"name":"A","kind":"video","filters":[]}]}"#,
            FERROUS_FILTERS_E_CORRUPT,
        ),
        (
            r#"{"schema":"ferrous.filter-presets/1","presets":[{"name":"a","kind":"video","filters":[{"kind":"scroll","enabled":true,"speed_x":99999,"speed_y":0}]}]}"#,
            FERROUS_FILTERS_E_CORRUPT,
        ),
        (
            r#"{"schema":"ferrous.filter-presets/1","presets":[{"name":"../a","kind":"video","filters":[]}]}"#,
            FERROUS_FILTERS_E_CORRUPT,
        ),
    ];
    for (i, (text, want)) in cases.iter().enumerate() {
        let d = tmp(&format!("corrupt{i}"));
        std::fs::write(d.join("filter-presets.json"), text).unwrap();
        assert_eq!(pc(presets::list(t(), &d)), *want, "list {text}");
        assert_eq!(pc(presets::load(t(), &d, "a")), *want, "load {text}");
        assert_eq!(
            pc(save(&d, "new", Media::Video, "[]")),
            *want,
            "save {text}"
        );
        assert_eq!(pc(presets::delete(t(), &d, "a")), *want, "delete {text}");
        assert_eq!(
            std::fs::read_to_string(d.join("filter-presets.json")).unwrap(),
            *text,
            "the store was touched"
        );
        assert!(!d.join("filter-presets.json.tmp").exists());
    }
    // Too many presets in the file; a file that is not UTF-8; one over the size bound.
    let d = tmp("corrupt-many");
    let many: Vec<Value> = (0..201)
        .map(|i| json!({"name": format!("p{i}"), "kind":"video", "filters":[]}))
        .collect();
    std::fs::write(
        d.join("filter-presets.json"),
        json!({"schema":"ferrous.filter-presets/1","presets":many}).to_string(),
    )
    .unwrap();
    assert_eq!(pc(presets::list(t(), &d)), FERROUS_FILTERS_E_TOO_LARGE);
    let d = tmp("corrupt-utf8");
    std::fs::write(d.join("filter-presets.json"), [0xff, 0xfe, 0x00]).unwrap();
    assert_eq!(pc(presets::list(t(), &d)), FERROUS_FILTERS_E_CORRUPT);
    let d = tmp("corrupt-big");
    std::fs::write(
        d.join("filter-presets.json"),
        vec![b' '; 16 * 1024 * 1024 + 1],
    )
    .unwrap();
    assert_eq!(pc(presets::list(t(), &d)), FERROUS_FILTERS_E_TOO_LARGE);
    // The store path being a folder is an invalid store, not a crash.
    let d = tmp("corrupt-dir");
    std::fs::create_dir_all(d.join("filter-presets.json")).unwrap();
    assert_eq!(pc(presets::list(t(), &d)), FERROUS_FILTERS_E_INVALID);
}

#[test]
fn export_and_import_round_trip_and_refuse_bad_files() {
    let a = tmp("exp-a");
    let b = tmp("exp-b");
    save(&a, "Streamer", Media::Video, &chain3()).unwrap();
    save(&a, "Voice", Media::Audio, &format!("[{}]", gain(1.5))).unwrap();
    let file = a.join("streamer.json");
    presets::export(t(), &a, &file, "streamer").unwrap();
    assert!(!a.join("streamer.json.tmp").exists());
    let env: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(env["schema"], "ferrous.filter-presets/1");
    assert_eq!(env["presets"].as_array().unwrap().len(), 1);
    assert_eq!(presets::import(t(), &b, &file).unwrap(), ["Streamer"]);
    assert_eq!(
        xs(&presets::load(t(), &b, "Streamer").unwrap()["filters"].to_string()),
        [1.0, 2.0, 3.0]
    );
    // Importing again clashes: nothing changes.
    assert_eq!(
        pc(presets::import(t(), &b, &file)),
        FERROUS_FILTERS_E_EXISTS
    );
    assert_eq!(
        presets::list(t(), &b).unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // A multi-preset file is all or nothing.
    let multi = a.join("multi.json");
    let store: Value =
        serde_json::from_str(&std::fs::read_to_string(a.join("filter-presets.json")).unwrap())
            .unwrap();
    std::fs::write(&multi, store.to_string()).unwrap();
    assert_eq!(
        pc(presets::import(t(), &b, &multi)),
        FERROUS_FILTERS_E_EXISTS,
        "Streamer clashes, so Voice is not imported either"
    );
    assert_eq!(
        presets::list(t(), &b).unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let c = tmp("exp-c");
    assert_eq!(
        presets::import(t(), &c, &multi).unwrap(),
        ["Streamer", "Voice"]
    );
    // Refusals.
    assert_eq!(
        pc(presets::export(t(), &a, &a.join("x.json"), "nope")),
        FERROUS_FILTERS_E_NOT_FOUND
    );
    assert_eq!(
        pc(presets::export(
            t(),
            &a,
            std::path::Path::new(""),
            "Streamer"
        )),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        pc(presets::export(
            t(),
            &a,
            &a.join("filter-presets.json"),
            "Streamer"
        )),
        FERROUS_FILTERS_E_INVALID
    );
    assert_eq!(
        pc(presets::export(
            t(),
            &a,
            &a.join("no/such/dir/x.json"),
            "Streamer"
        )),
        FERROUS_FILTERS_E_IO
    );
    assert_eq!(
        pc(presets::import(t(), &b, &a.join("missing.json"))),
        FERROUS_FILTERS_E_NOT_FOUND
    );
    // Version mismatch, a settings-presets file, junk, empty, over 1 MiB.
    let bad = |name: &str, text: &str| {
        let p = a.join(name);
        std::fs::write(&p, text).unwrap();
        p
    };
    let v2 = bad(
        "v2.json",
        r#"{"schema":"ferrous.filter-presets/2","presets":[]}"#,
    );
    assert_eq!(pc(presets::import(t(), &b, &v2)), FERROUS_FILTERS_E_VERSION);
    let settings = bad(
        "settings.json",
        r#"{"schema":"ferrous.presets/1","presets":[{"name":"x","settings":{}}]}"#,
    );
    assert_eq!(
        pc(presets::import(t(), &b, &settings)),
        FERROUS_FILTERS_E_INVALID
    );
    let junk = bad("junk.json", "}{");
    assert_eq!(
        pc(presets::import(t(), &b, &junk)),
        FERROUS_FILTERS_E_INVALID
    );
    let empty = bad(
        "empty.json",
        r#"{"schema":"ferrous.filter-presets/1","presets":[]}"#,
    );
    assert_eq!(
        pc(presets::import(t(), &b, &empty)),
        FERROUS_FILTERS_E_INVALID
    );
    let invalid = bad(
        "invalid.json",
        r#"{"schema":"ferrous.filter-presets/1","presets":[{"name":"z","kind":"video","filters":[{"kind":"gain","enabled":true,"db":1}]}]}"#,
    );
    assert_eq!(
        pc(presets::import(t(), &b, &invalid)),
        FERROUS_FILTERS_E_INVALID
    );
    let huge = bad("huge.json", &" ".repeat(1024 * 1024 + 1));
    assert_eq!(
        pc(presets::import(t(), &b, &huge)),
        FERROUS_FILTERS_E_TOO_LARGE
    );
    let tricky = bad(
        "tricky.json",
        r#"{"schema":"ferrous.filter-presets/1","presets":[{"name":"../../evil","kind":"video","filters":[]}]}"#,
    );
    assert_eq!(
        pc(presets::import(t(), &b, &tricky)),
        FERROUS_FILTERS_E_INVALID
    );
    // The cap applies to imports too.
    let d = tmp("imp-cap");
    for i in 0..199 {
        save(&d, &format!("p{i}"), Media::Video, "[]").unwrap();
    }
    assert_eq!(
        pc(presets::import(t(), &d, &multi)),
        FERROUS_FILTERS_E_TOO_LARGE
    );
    assert_eq!(
        presets::list(t(), &d).unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        199
    );
}

#[test]
fn concurrent_saves_do_not_lose_presets() {
    let d = tmp("threads");
    let hs: Vec<_> = (0..8)
        .map(|i| {
            let d = d.clone();
            std::thread::spawn(move || {
                for j in 0..5 {
                    save(&d, &format!("t{i}-{j}"), Media::Video, "[]").unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(
        presets::list(t(), &d).unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        40
    );
}

#[test]
fn typed_check_round_trip_of_a_realistic_chain() {
    let c = json!([
        {"kind":"background_removal","enabled":true},
        {"kind":"chroma_key","enabled":true,"key_rgb":[0,0,255],"similarity":300,"smoothness":50,"spill":90},
        {"kind":"color_correction","enabled":false,"gamma":0.1,"contrast":0.2,"brightness":0.0,"saturation":1.0,"hue_shift":-20.0,"opacity":0.9},
        {"kind":"lut","enabled":true,"path":"C:\\luts\\a.cube","amount":0.75},
        {"kind":"scroll","enabled":true,"speed_x":-10.0,"speed_y":4.0},
        {"kind":"plugin","enabled":true,"plugin":"x","settings":"{\"a\":1}"}
    ]);
    assert!(validate_chain(t(), Media::Video, &c).errors.is_empty());
    let typed: VideoFilters = serde_json::from_value(c).unwrap();
    assert_eq!(typed.len(), 6);
    let a = json!([
        {"kind":"noise_suppression","enabled":true},
        {"kind":"noise_gate","enabled":true,"open_db":-26,"close_db":-32,"attack_ms":25,"hold_ms":200,"release_ms":150},
        {"kind":"compressor","enabled":true,"ratio":4,"threshold_db":-20,"attack_ms":6,"release_ms":60,"makeup_db":3},
        {"kind":"limiter","enabled":true,"threshold_db":-6,"release_ms":60},
        {"kind":"gain","enabled":true,"db":2.5},
        {"kind":"vst3","enabled":true,"path":"C:\\p.vst3","cid":"0123456789abcdef0123456789ABCDEF","name":"X","state":"AAEC"}
    ]);
    assert!(validate_chain(t(), Media::Audio, &a).errors.is_empty());
    let typed: AudioFilters = serde_json::from_value(a).unwrap();
    assert_eq!(typed.len(), 6);
}
