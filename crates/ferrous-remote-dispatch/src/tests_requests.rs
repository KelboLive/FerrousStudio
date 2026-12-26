//! The requests added after the egui parity set: transforms, transitions, per-input audio,
//! filters and hotkeys. Each has a valid call, a missing or wrong field (300), an unknown source
//! (600), a host refusal (205) where it acts, and the unchanged 204 for an unknown type.
//!
//! Unverified outside this crate's own test run: they use a fake host, not the Qt bridge.

use std::cell::RefCell;

use ferrous_core::{SourceConfig, Transform, Transition, TransitionDirection, TransitionKind};
use ferrous_remote::{status, Reply};
use serde_json::{json, Value};

use crate::events::Tracker;
use crate::host::*;
use crate::{dispatch, JsonHost, REQUESTS};

fn color() -> SourceConfig {
    serde_json::from_value(json!({"kind":"color","bgra":[0,0,0,255],"width":10,"height":10}))
        .unwrap()
}

struct Fake {
    scenes: RefCell<Vec<Scene>>,
    transition: RefCell<Option<Transition>>,
    audio: Vec<AudioInput>,
    outputs: Outputs,
    studio: Studio,
    fail: RefCell<Option<HostError>>,
    log: RefCell<Vec<String>>,
}

fn chain_value() -> Vec<Value> {
    vec![
        json!({"enabled": true, "kind": "gain", "db": 3.0}),
        json!({"enabled": false, "kind": "gain", "db": -6.0}),
    ]
}

impl Fake {
    fn new() -> Self {
        let mut cam = Item::new(1, "Cam", true, color());
        cam.transform = Some(Transform {
            x: 10.0,
            y: 20.5,
            scale_x: 0.5,
            scale_y: 0.25,
            crop: [1, 2, 3, 4],
            rotation: 15.0,
            ..Transform::default()
        });
        cam.source_size = Some([200, 100]);
        cam.audio_volume = Some(0.5);
        cam.audio_muted = Some(true);
        cam.audio_tracks = Some(0b000101);
        cam.video_filters = vec![json!({
            "enabled": true, "kind": "chroma_key",
            "key_rgb": [0, 255, 0], "similarity": 400, "smoothness": 80, "spill": 100
        })];
        cam.audio_filters = chain_value();
        // No detail at all: an item whose host reports nothing extra.
        let bare = Item::new(2, "Bare", true, color());
        Self {
            scenes: RefCell::new(vec![Scene {
                name: "Main".into(),
                items: vec![cam, bare],
            }]),
            transition: RefCell::new(Some(Transition {
                kind: TransitionKind::Fade,
                duration_ms: 300,
            })),
            audio: vec![AudioInput {
                id: "desktop".into(),
                name: "Desktop Audio".into(),
                muted: false,
                volume: 1.0,
            }],
            outputs: Outputs::default(),
            studio: Studio::default(),
            fail: RefCell::new(None),
            log: RefCell::new(Vec::new()),
        }
    }

    fn refusing() -> Self {
        let f = Self::new();
        *f.fail.borrow_mut() = Some(HostError::new("the engine refused"));
        f
    }

    fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    fn act(&self, entry: String) -> HostResult {
        self.log.borrow_mut().push(entry);
        match self.fail.borrow().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn item_mut<R>(&self, id: u64, f: impl FnOnce(&mut Item) -> R) -> Option<R> {
        self.scenes
            .borrow_mut()
            .iter_mut()
            .flat_map(|s| s.items.iter_mut())
            .find(|i| i.id == id)
            .map(f)
    }
}

impl Host for Fake {
    fn stats(&self) -> Stats {
        Stats::default()
    }
    fn scenes(&self) -> Vec<Scene> {
        self.scenes.borrow().clone()
    }
    fn program_scene(&self) -> Option<String> {
        Some("Main".into())
    }
    fn studio(&self) -> Studio {
        self.studio.clone()
    }
    fn audio_inputs(&self) -> Vec<AudioInput> {
        self.audio.clone()
    }
    fn outputs(&self) -> Outputs {
        self.outputs.clone()
    }
    fn set_program_scene(&self, _: &str) -> HostResult {
        Ok(())
    }
    fn set_studio_mode(&self, _: bool) -> HostResult {
        Ok(())
    }
    fn set_preview_scene(&self, _: &str) -> HostResult {
        Ok(())
    }
    fn transition(&self) -> HostResult {
        self.act("transition".into())
    }
    fn set_scene_item_enabled(&self, _: &str, _: u64, _: bool) -> HostResult {
        Ok(())
    }
    fn set_input_source(&self, _: &str, _: &SourceConfig) -> HostResult {
        Ok(())
    }
    fn set_input_muted(&self, _: &str, _: bool) -> HostResult {
        Ok(())
    }
    fn set_input_volume(&self, _: &str, _: f64) -> HostResult {
        Ok(())
    }
    fn set_recording(&self, on: bool) -> HostResult {
        self.act(format!("set_recording({on})"))
    }
    fn set_streaming(&self, on: bool) -> HostResult {
        self.act(format!("set_streaming({on})"))
    }
    fn set_replay_buffer(&self, on: bool) -> HostResult {
        self.act(format!("set_replay_buffer({on})"))
    }
    fn save_replay(&self) -> HostResult {
        self.act("save_replay".into())
    }
    fn broadcast_custom_event(&self, _: &Value) -> HostResult {
        Ok(())
    }
    fn current_transition(&self) -> Option<Transition> {
        self.transition.borrow().clone()
    }
    fn set_scene_item_transform(&self, scene: &str, id: u64, patch: &Value) -> HostResult {
        self.act(format!("transform({scene},{id},{patch})"))?;
        Ok(())
    }
    fn set_item_audio(&self, scene: &str, id: u64, patch: &Value) -> HostResult {
        self.act(format!("audio({scene},{id},{patch})"))?;
        self.item_mut(id, |i| {
            if let Some(v) = patch.get("audio_volume").and_then(Value::as_f64) {
                i.audio_volume = Some(v);
            }
            if let Some(m) = patch.get("audio_muted").and_then(Value::as_bool) {
                i.audio_muted = Some(m);
            }
            if let Some(t) = patch.get("audio_tracks").and_then(Value::as_u64) {
                i.audio_tracks = Some(t as u32);
            }
        });
        Ok(())
    }
    fn set_item_filters(
        &self,
        scene: &str,
        id: u64,
        chain: FilterChain,
        filters: &[Value],
    ) -> HostResult {
        self.act(format!(
            "filters({scene},{id},{},{})",
            chain.as_str(),
            filters.len()
        ))?;
        self.item_mut(id, |i| match chain {
            FilterChain::Video => i.video_filters = filters.to_vec(),
            FilterChain::Audio => i.audio_filters = filters.to_vec(),
        });
        Ok(())
    }
    fn set_transition(&self, t: &Transition) -> HostResult {
        self.act(format!(
            "set_transition({},{})",
            t.kind.label(),
            t.duration_ms
        ))?;
        *self.transition.borrow_mut() = Some(t.clone());
        Ok(())
    }
    fn stop_all_sounds(&self) -> HostResult {
        self.act("stop_all_sounds".into())
    }
}

fn req(h: &dyn Host, rt: &str, d: Value) -> Reply {
    dispatch(rt, &d, h)
}

fn ok(h: &dyn Host, rt: &str, d: Value) -> Value {
    req(h, rt, d).unwrap_or_else(|e| panic!("{rt}: expected success, got {e:?}"))
}

fn code(h: &dyn Host, rt: &str, d: Value) -> u16 {
    match req(h, rt, d) {
        Err((c, _)) => c,
        Ok(v) => panic!("{rt}: expected an error, got {v}"),
    }
}

// ---- the table ----------------------------------------------------------------------------------

#[test]
fn the_new_requests_are_listed_after_the_original_36_and_all_handled() {
    assert_eq!(&REQUESTS[..2], ["GetVersion", "GetStats"]);
    assert_eq!(REQUESTS[35], "BroadcastCustomEvent");
    for rt in &REQUESTS[36..] {
        let c = req(&Fake::new(), rt, json!({})).err().map(|e| e.0);
        assert_ne!(
            c,
            Some(status::UNKNOWN_REQUEST_TYPE),
            "{rt} is listed but not handled"
        );
    }
    // The 204 for a type that is not listed is unchanged, with its exact text.
    for rt in [
        "TriggerHotkeyByKeySequence",
        "GetSceneItemSource",
        "GetVirtualCamStatus",
    ] {
        let (c, m) = req(&Fake::new(), rt, json!({})).unwrap_err();
        assert_eq!(c, status::UNKNOWN_REQUEST_TYPE);
        assert_eq!(m, format!("{rt} isn't supported by Ferrous Studio"));
    }
    let v = ok(&Fake::new(), "GetVersion", json!({}));
    assert_eq!(v["availableRequests"].as_array().unwrap().len(), 49);
}

/// The list `GetVersion` reports is also written down for clients in `docs/archive/qt/REMOTE-PROTOCOL.md`
/// §2.5, "exactly this list, in this order". This is the test that fails when the two drift.
#[test]
fn the_documented_request_list_is_the_dispatch_table_in_order() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/archive/qt/REMOTE-PROTOCOL.md");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let section = text
        .split("### 2.5")
        .nth(1)
        .expect("docs/archive/qt/REMOTE-PROTOCOL.md should have a section 2.5");
    let block = section
        .split("```")
        .nth(1)
        .expect("section 2.5 should hold the list in a fenced block");
    let documented: Vec<&str> = block
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|name| !name.is_empty())
        .collect();
    assert_eq!(documented, REQUESTS, "the doc's list and REQUESTS disagree");
}

/// The six names `TriggerHotkeyByName` accepts are the *parameterless* `HotkeyAction`s, not a
/// second hand-written catalogue: if the catalog gains one, this fails until it is either offered
/// or deliberately excluded here (with a reason).
#[test]
fn the_hotkey_list_is_exactly_the_parameterless_catalog_actions() {
    let mut parameterless = Vec::new();
    for action in ferrous_core::HotkeyAction::all() {
        let value = serde_json::to_value(&action).unwrap();
        let object = value.as_object().unwrap();
        // A parameterless action serialises as just `{"action": "..."}`.
        if object.len() == 1 {
            parameterless.push(object["action"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(parameterless, crate::extra::HOTKEYS);
}

// ---- transforms ---------------------------------------------------------------------------------

#[test]
fn get_scene_item_transform_uses_obs_field_names_and_only_facts() {
    let t = ok(
        &Fake::new(),
        "GetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 1}),
    );
    let t = &t["sceneItemTransform"];
    assert_eq!(t["positionX"], 10.0);
    assert_eq!(t["positionY"], 20.5);
    assert_eq!(t["scaleX"], 0.5);
    assert_eq!(t["scaleY"], 0.25);
    assert_eq!(t["rotation"], 15.0);
    assert_eq!(
        [
            t["cropLeft"].clone(),
            t["cropTop"].clone(),
            t["cropRight"].clone(),
            t["cropBottom"].clone()
        ],
        [json!(1), json!(2), json!(3), json!(4)]
    );
    assert_eq!(t["sourceWidth"], 200);
    assert_eq!(t["sourceHeight"], 100);
    // (200 - 1 - 3) * 0.5 and (100 - 2 - 4) * 0.25.
    assert_eq!(t["width"], 98.0);
    assert_eq!(t["height"], 23.5);
    assert_eq!(t["alignment"], 5);
    assert_eq!(t["boundsType"], "OBS_BOUNDS_NONE");
}

#[test]
fn a_transform_the_host_does_not_report_is_a_205_not_a_default() {
    let c = code(
        &Fake::new(),
        "GetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 2}),
    );
    assert_eq!(c, status::GENERIC_ERROR);
}

/// A source that has never produced a picture has no size yet. That is a **0**, not an error and
/// not a guess: the transform itself is known.
#[test]
fn a_transform_of_a_source_that_never_started_is_zero_sized_not_an_error() {
    let h = Fake::new();
    h.item_mut(2, |i| i.transform = Some(Transform::default()))
        .expect("Bare");
    let t = ok(
        &h,
        "GetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 2}),
    );
    let t = &t["sceneItemTransform"];
    for key in ["sourceWidth", "sourceHeight"] {
        assert_eq!(t[key], 0, "{key}");
    }
    for key in ["width", "height"] {
        assert_eq!(t[key].as_f64(), Some(0.0), "{key}");
    }
    assert_eq!(t["positionX"], 0.0);
    assert_eq!(t["scaleX"], 1.0);
}

#[test]
fn transform_requests_check_fields_then_names() {
    let h = Fake::new();
    assert_eq!(code(&h, "GetSceneItemTransform", json!({})), 300);
    assert_eq!(
        code(&h, "GetSceneItemTransform", json!({"sceneName": "Main"})),
        300
    );
    assert_eq!(
        code(
            &h,
            "GetSceneItemTransform",
            json!({"sceneName": "Nope", "sceneItemId": 1})
        ),
        600
    );
    assert_eq!(
        code(
            &h,
            "GetSceneItemTransform",
            json!({"sceneName": "Main", "sceneItemId": 99})
        ),
        600
    );
    let base = json!({"sceneName": "Main", "sceneItemId": 1});
    assert_eq!(code(&h, "SetSceneItemTransform", base.clone()), 300);
    let mut wrong = base.clone();
    wrong["sceneItemTransform"] = json!("x");
    assert_eq!(code(&h, "SetSceneItemTransform", wrong), 300);
    assert!(h.log().is_empty());
}

#[test]
fn set_scene_item_transform_sends_a_validated_patch_in_ferrous_names() {
    let h = Fake::new();
    let r = ok(
        &h,
        "SetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 1, "sceneItemTransform": {
            "positionX": 100, "scaleY": 2.0, "cropRight": 9, "alignment": 5,
            "boundsType": "OBS_BOUNDS_NONE", "width": 1, "sourceWidth": 1
        }}),
    );
    assert_eq!(r, Value::Null);
    let log = h.log();
    assert_eq!(log.len(), 1);
    let patch: Value = serde_json::from_str(
        log[0]
            .strip_prefix("transform(Main,1,")
            .unwrap()
            .trim_end_matches(')'),
    )
    .unwrap();
    // Crop is sent whole, merged with the current one; read-only fields are ignored.
    assert_eq!(
        patch,
        json!({"x": 100.0, "scale_y": 2.0, "crop": [1, 2, 9, 4]})
    );
}

#[test]
fn what_ferrous_cannot_do_with_a_transform_is_a_400() {
    let h = Fake::new();
    let bad = |t: Value| {
        code(
            &h,
            "SetSceneItemTransform",
            json!({"sceneName": "Main", "sceneItemId": 1, "sceneItemTransform": t}),
        )
    };
    assert_eq!(bad(json!({"alignment": 0})), 400);
    assert_eq!(bad(json!({"boundsType": "OBS_BOUNDS_STRETCH"})), 400);
    assert_eq!(bad(json!({"positionX": "left"})), 400);
    assert_eq!(bad(json!({"cropLeft": -1})), 400);
    assert_eq!(bad(json!({"cropLeft": 1.5})), 400);
    assert_eq!(bad(json!({"scaleX": 1e300})), 400);
    assert!(h.log().is_empty());
}

#[test]
fn an_empty_transform_changes_nothing_and_a_refusing_host_is_a_205() {
    let h = Fake::new();
    ok(
        &h,
        "SetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 1, "sceneItemTransform": {}}),
    );
    assert!(h.log().is_empty());
    let r = Fake::refusing();
    assert_eq!(
        code(
            &r,
            "SetSceneItemTransform",
            json!({"sceneName": "Main", "sceneItemId": 1, "sceneItemTransform": {"positionX": 1}}),
        ),
        205
    );
}

#[test]
fn the_scene_item_list_carries_a_transform_only_when_the_host_reports_one() {
    let r = ok(
        &Fake::new(),
        "GetSceneItemList",
        json!({"sceneName": "Main"}),
    );
    let items = r["sceneItems"].as_array().unwrap();
    assert_eq!(items[0]["sceneItemTransform"]["positionX"], 10.0);
    assert!(items[1].get("sceneItemTransform").is_none());
    // Everything the list had before is still there.
    assert_eq!(items[0]["sourceName"], "Cam");
    assert_eq!(items[0]["sceneItemIndex"], 0);
}

// ---- transitions --------------------------------------------------------------------------------

#[test]
fn transition_list_is_the_catalogue_with_the_current_one_named() {
    let r = ok(&Fake::new(), "GetSceneTransitionList", json!({}));
    assert_eq!(r["currentSceneTransitionName"], "Fade");
    assert_eq!(r["currentSceneTransitionKind"], "fade_transition");
    let names: Vec<&str> = r["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["transitionName"].as_str().unwrap())
        .collect();
    let labels: Vec<&str> = TransitionKind::all().iter().map(|k| k.label()).collect();
    assert_eq!(names, labels);
    let cut = &r["transitions"][0];
    assert_eq!(cut["transitionKind"], "cut_transition");
    assert_eq!(cut["transitionFixed"], true);
    assert_eq!(cut["transitionConfigurable"], false);
}

#[test]
fn current_transition_reports_duration_and_the_kinds_own_settings() {
    let h = Fake::new();
    let r = ok(&h, "GetCurrentSceneTransition", json!({}));
    assert_eq!(r["transitionName"], "Fade");
    assert_eq!(r["transitionDuration"], 300);
    *h.transition.borrow_mut() = Some(Transition {
        kind: TransitionKind::Swipe {
            direction: TransitionDirection::Up,
        },
        duration_ms: 750,
    });
    let r = ok(&h, "GetCurrentSceneTransition", json!({}));
    assert_eq!(r["transitionKind"], "swipe_transition");
    assert_eq!(r["transitionSettings"], json!({"direction": "Up"}));
    *h.transition.borrow_mut() = Some(Transition {
        kind: TransitionKind::Cut,
        duration_ms: 300,
    });
    let r = ok(&h, "GetCurrentSceneTransition", json!({}));
    assert_eq!(r["transitionDuration"], Value::Null);
}

#[test]
fn a_host_that_does_not_report_transitions_answers_205() {
    let h = Fake::new();
    *h.transition.borrow_mut() = None;
    assert_eq!(code(&h, "GetSceneTransitionList", json!({})), 205);
    assert_eq!(code(&h, "GetCurrentSceneTransition", json!({})), 205);
}

#[test]
fn set_current_transition_keeps_the_duration_and_validates_the_name() {
    let h = Fake::new();
    assert_eq!(code(&h, "SetCurrentSceneTransition", json!({})), 300);
    assert_eq!(
        code(
            &h,
            "SetCurrentSceneTransition",
            json!({"transitionName": 5})
        ),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetCurrentSceneTransition",
            json!({"transitionName": "Spin"})
        ),
        600
    );
    ok(
        &h,
        "SetCurrentSceneTransition",
        json!({"transitionName": "Cut"}),
    );
    assert_eq!(h.log(), ["set_transition(Cut,300)"]);
    // Already current: no host call.
    ok(
        &h,
        "SetCurrentSceneTransition",
        json!({"transitionName": "Cut"}),
    );
    assert_eq!(h.log().len(), 1);
    // Picking a kind gives it the kind's own default parameters and keeps the duration.
    ok(
        &h,
        "SetCurrentSceneTransition",
        json!({"transitionName": "Swipe"}),
    );
    let now = ok(&h, "GetCurrentSceneTransition", json!({}));
    assert_eq!(now["transitionSettings"], json!({"direction": "Left"}));
    assert_eq!(now["transitionDuration"], 300, "the duration is kept");
    assert_eq!(
        code(
            &Fake::refusing(),
            "SetCurrentSceneTransition",
            json!({"transitionName": "Slide"})
        ),
        205
    );
}

#[test]
fn set_transition_duration_enforces_obss_range_and_refuses_a_fixed_transition() {
    let h = Fake::new();
    assert_eq!(
        code(&h, "SetCurrentSceneTransitionDuration", json!({})),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetCurrentSceneTransitionDuration",
            json!({"transitionDuration": "fast"})
        ),
        300
    );
    for ms in [49, 20_001, -1] {
        assert_eq!(
            code(
                &h,
                "SetCurrentSceneTransitionDuration",
                json!({"transitionDuration": ms})
            ),
            400,
            "{ms}"
        );
    }
    ok(
        &h,
        "SetCurrentSceneTransitionDuration",
        json!({"transitionDuration": 1200}),
    );
    assert_eq!(h.log(), ["set_transition(Fade,1200)"]);
    ok(
        &h,
        "SetCurrentSceneTransitionDuration",
        json!({"transitionDuration": 1200}),
    );
    assert_eq!(h.log().len(), 1, "unchanged: no host call");
    *h.transition.borrow_mut() = Some(Transition {
        kind: TransitionKind::Cut,
        duration_ms: 300,
    });
    assert_eq!(
        code(
            &h,
            "SetCurrentSceneTransitionDuration",
            json!({"transitionDuration": 500})
        ),
        400
    );
    assert_eq!(
        code(
            &Fake::refusing(),
            "SetCurrentSceneTransitionDuration",
            json!({"transitionDuration": 500})
        ),
        205
    );
}

#[test]
fn a_transition_change_is_an_event_and_a_transform_is_not() {
    let h = Fake::new();
    let mut t = Tracker::new();
    assert!(
        t.observe_host(&h).is_empty(),
        "the first poll is the baseline"
    );
    ok(
        &h,
        "SetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 1, "sceneItemTransform": {"positionX": 5}}),
    );
    assert!(
        t.observe_host(&h).is_empty(),
        "a transform change fires nothing"
    );
    ok(
        &h,
        "SetCurrentSceneTransition",
        json!({"transitionName": "Cut"}),
    );
    let e = t.observe_host(&h);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].event_type, "CurrentSceneTransitionChanged");
    assert_eq!(e[0].data, json!({"transitionName": "Cut"}));
    assert_eq!(e[0].intent, ferrous_remote::intent::TRANSITIONS);
    *h.transition.borrow_mut() = Some(Transition {
        kind: TransitionKind::Fade,
        duration_ms: 300,
    });
    ok(
        &h,
        "SetCurrentSceneTransitionDuration",
        json!({"transitionDuration": 900}),
    );
    let both = t.observe_host(&h);
    let types: Vec<_> = both.iter().map(|e| e.event_type).collect();
    assert_eq!(
        types,
        [
            "CurrentSceneTransitionChanged",
            "CurrentSceneTransitionDurationChanged"
        ]
    );
    assert_eq!(both[1].data, json!({"transitionDuration": 900}));
    assert!(
        t.observe_host(&h).is_empty(),
        "nothing new, nothing emitted"
    );
    t.reset();
    assert!(t.observe_host(&h).is_empty(), "reset forgets the baseline");
}

// ---- per-source audio ---------------------------------------------------------------------------

#[test]
fn mixer_channels_still_win_and_a_scene_item_falls_back_to_its_own_audio() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetInputMute", json!({"inputName": "Desktop Audio"}))["inputMuted"],
        false
    );
    assert_eq!(
        ok(&h, "GetInputMute", json!({"inputName": "Cam"}))["inputMuted"],
        true
    );
    let v = ok(&h, "GetInputVolume", json!({"inputName": "Cam"}));
    assert_eq!(v["inputVolumeMul"], 0.5);
    assert!((v["inputVolumeDb"].as_f64().unwrap() - (-6.0206)).abs() < 1e-3);
}

#[test]
fn item_audio_set_toggle_and_clamp() {
    let h = Fake::new();
    ok(
        &h,
        "SetInputMute",
        json!({"inputName": "Cam", "inputMuted": false}),
    );
    assert_eq!(h.log(), ["audio(Main,1,{\"audio_muted\":false})"]);
    let r = ok(&h, "ToggleInputMute", json!({"inputName": "Cam"}));
    assert_eq!(r["inputMuted"], true);
    ok(
        &h,
        "SetInputVolume",
        json!({"inputName": "Cam", "inputVolumeMul": 3.5}),
    );
    assert_eq!(
        h.log().last().unwrap(),
        "audio(Main,1,{\"audio_volume\":2.0})"
    );
    ok(
        &h,
        "SetInputVolume",
        json!({"inputName": "Cam", "inputVolumeDb": -6.0}),
    );
    let last: Value = serde_json::from_str(
        h.log()
            .last()
            .unwrap()
            .strip_prefix("audio(Main,1,")
            .unwrap()
            .trim_end_matches(')'),
    )
    .unwrap();
    assert!((last["audio_volume"].as_f64().unwrap() - 0.501187).abs() < 1e-5);
}

#[test]
fn item_audio_errors() {
    let h = Fake::new();
    // An item the host reports no audio for, and a name that does not exist, are both 600.
    assert_eq!(code(&h, "GetInputMute", json!({"inputName": "Bare"})), 600);
    assert_eq!(
        code(&h, "GetInputVolume", json!({"inputName": "Nope"})),
        600
    );
    assert_eq!(code(&h, "GetInputMute", json!({})), 300);
    assert_eq!(code(&h, "SetInputMute", json!({"inputName": "Cam"})), 300);
    assert_eq!(code(&h, "SetInputVolume", json!({"inputName": "Cam"})), 300);
    // 10^(1e308 / 20) is infinite: out of range, the same 400 a mixer channel gives.
    assert_eq!(
        code(
            &h,
            "SetInputVolume",
            json!({"inputName": "Cam", "inputVolumeDb": 1e308})
        ),
        400
    );
    assert_eq!(
        code(
            &Fake::refusing(),
            "SetInputMute",
            json!({"inputName": "Cam", "inputMuted": true})
        ),
        205
    );
}

#[test]
fn audio_tracks_read_and_write_the_mask() {
    let h = Fake::new();
    let r = ok(&h, "GetInputAudioTracks", json!({"inputName": "Cam"}));
    assert_eq!(
        r["inputAudioTracks"],
        json!({"1": true, "2": false, "3": true, "4": false, "5": false, "6": false})
    );
    ok(
        &h,
        "SetInputAudioTracks",
        json!({"inputName": "Cam", "inputAudioTracks": {"2": true, "3": false}}),
    );
    assert_eq!(h.log(), ["audio(Main,1,{\"audio_tracks\":3})"]);
    ok(
        &h,
        "SetInputAudioTracks",
        json!({"inputName": "Cam", "inputAudioTracks": {"1": true}}),
    );
    assert_eq!(h.log().len(), 1, "unchanged: no host call");
}

#[test]
fn audio_track_errors() {
    let h = Fake::new();
    assert_eq!(code(&h, "GetInputAudioTracks", json!({})), 300);
    assert_eq!(
        code(&h, "GetInputAudioTracks", json!({"inputName": "Bare"})),
        600
    );
    assert_eq!(
        code(
            &h,
            "GetInputAudioTracks",
            json!({"inputName": "Desktop Audio"})
        ),
        600
    );
    assert_eq!(
        code(&h, "SetInputAudioTracks", json!({"inputName": "Cam"})),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetInputAudioTracks",
            json!({"inputName": "Nope", "inputAudioTracks": {}})
        ),
        600
    );
    for bad in [
        json!({"7": true}),
        json!({"0": true}),
        json!({"x": true}),
        json!({"1": "yes"}),
    ] {
        assert_eq!(
            code(
                &h,
                "SetInputAudioTracks",
                json!({"inputName": "Cam", "inputAudioTracks": bad})
            ),
            400
        );
    }
    assert_eq!(
        code(
            &Fake::refusing(),
            "SetInputAudioTracks",
            json!({"inputName": "Cam", "inputAudioTracks": {"2": true}})
        ),
        205
    );
}

// ---- filters ------------------------------------------------------------------------------------

#[test]
fn filters_are_listed_video_first_with_unique_derived_names() {
    let r = ok(
        &Fake::new(),
        "GetSourceFilterList",
        json!({"sourceName": "Cam"}),
    );
    let f = r["filters"].as_array().unwrap();
    assert_eq!(f.len(), 3);
    assert_eq!(f[0]["filterName"], "Chroma Key");
    assert_eq!(f[0]["filterKind"], "chroma_key");
    assert_eq!(f[0]["filterIndex"], 0);
    assert_eq!(f[0]["filterEnabled"], true);
    assert_eq!(f[0]["filterSettings"]["similarity"], 400);
    assert!(f[0]["filterSettings"].get("kind").is_none());
    assert_eq!(f[1]["filterName"], "Gain");
    assert_eq!(f[2]["filterName"], "Gain 2");
    assert_eq!(f[2]["filterEnabled"], false);
    assert_eq!(f[2]["filterIndex"], 2);
}

#[test]
fn filter_requests_check_fields_then_names() {
    let h = Fake::new();
    assert_eq!(code(&h, "GetSourceFilterList", json!({})), 300);
    assert_eq!(
        code(&h, "GetSourceFilterList", json!({"sourceName": "Nope"})),
        600
    );
    assert_eq!(
        code(&h, "SetSourceFilterEnabled", json!({"sourceName": "Cam"})),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetSourceFilterEnabled",
            json!({"sourceName": "Cam", "filterName": "Gain"})
        ),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetSourceFilterEnabled",
            json!({"sourceName": "Cam", "filterName": "Nope", "filterEnabled": true})
        ),
        600
    );
    assert_eq!(
        code(
            &h,
            "SetSourceFilterSettings",
            json!({"sourceName": "Cam", "filterName": "Gain"})
        ),
        300
    );
    assert!(h.log().is_empty());
}

#[test]
fn enabling_a_filter_replaces_its_chain_with_one_entry_changed() {
    let h = Fake::new();
    ok(
        &h,
        "SetSourceFilterEnabled",
        json!({"sourceName": "Cam", "filterName": "Gain 2", "filterEnabled": true}),
    );
    assert_eq!(h.log(), ["filters(Main,1,audio,2)"]);
    let after = &h.scenes.borrow()[0].items[0];
    assert_eq!(after.audio_filters[1]["enabled"], true);
    assert_eq!(
        after.audio_filters[0]["enabled"], true,
        "the other filter is untouched"
    );
    assert_eq!(after.video_filters.len(), 1, "the other chain is untouched");
    ok(
        &h,
        "SetSourceFilterEnabled",
        json!({"sourceName": "Cam", "filterName": "Gain 2", "filterEnabled": true}),
    );
    assert_eq!(h.log().len(), 1, "unchanged: no host call");
    assert_eq!(
        code(
            &Fake::refusing(),
            "SetSourceFilterEnabled",
            json!({"sourceName": "Cam", "filterName": "Gain", "filterEnabled": false})
        ),
        205
    );
}

#[test]
fn filter_settings_overlay_onto_the_filter_and_stay_valid() {
    let h = Fake::new();
    ok(
        &h,
        "SetSourceFilterSettings",
        json!({"sourceName": "Cam", "filterName": "Chroma Key", "filterSettings": {"similarity": 123}}),
    );
    let after = &h.scenes.borrow()[0].items[0];
    assert_eq!(after.video_filters[0]["similarity"], 123);
    assert_eq!(
        after.video_filters[0]["spill"], 100,
        "the rest of the filter is kept"
    );
    assert_eq!(after.video_filters[0]["kind"], "chroma_key");
}

/// A setting the filter's kind does not have is a **400**, not a key silently stored in the
/// collection: serde drops an unknown field, so without the check a typo would "succeed", be
/// persisted, and never do anything.
#[test]
fn a_filter_setting_the_kind_does_not_have_is_refused_not_stored() {
    let h = Fake::new();
    let bad = |s: Value| {
        code(
            &h,
            "SetSourceFilterSettings",
            json!({"sourceName": "Cam", "filterName": "Chroma Key", "filterSettings": s}),
        )
    };
    // `similarityy` is a typo; `db` is a real field of a *Gain*, not of a Chroma Key.
    assert_eq!(bad(json!({"similarityy": 1})), 400);
    assert_eq!(bad(json!({"db": 3.0})), 400);
    assert!(
        h.log().is_empty(),
        "a refused setting never reaches the host"
    );
    {
        let scenes = h.scenes.borrow();
        let after = &scenes[0].items[0].video_filters[0];
        assert_eq!(after["similarity"], 400, "the stored filter is untouched");
        assert!(after.get("similarityy").is_none());
    }
    // A field the kind does have still works.
    ok(
        &h,
        "SetSourceFilterSettings",
        json!({"sourceName": "Cam", "filterName": "Chroma Key", "filterSettings": {"smoothness": 5}}),
    );
    assert_eq!(
        h.scenes.borrow()[0].items[0].video_filters[0]["smoothness"],
        5
    );
}

#[test]
fn filter_settings_that_would_break_the_filter_are_a_400() {
    let h = Fake::new();
    let bad = |s: Value, extra: Value| {
        let mut d = json!({"sourceName": "Cam", "filterName": "Chroma Key", "filterSettings": s});
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                d[k] = v.clone();
            }
        }
        code(&h, "SetSourceFilterSettings", d)
    };
    assert_eq!(bad(json!({"similarity": "lots"}), json!({})), 400);
    assert_eq!(bad(json!({"kind": "gain"}), json!({})), 400);
    assert_eq!(bad(json!({"enabled": false}), json!({})), 400);
    assert_eq!(
        bad(json!({"similarity": 1}), json!({"overlay": false})),
        400
    );
    assert!(h.log().is_empty());
    assert_eq!(
        code(
            &Fake::refusing(),
            "SetSourceFilterSettings",
            json!({"sourceName": "Cam", "filterName": "Chroma Key", "filterSettings": {"similarity": 5}})
        ),
        205
    );
}

// ---- hotkeys ------------------------------------------------------------------------------------

#[test]
fn the_hotkey_list_is_the_parameterless_catalogue_actions() {
    let r = ok(&Fake::new(), "GetHotkeyList", json!({}));
    assert_eq!(
        r["hotkeys"],
        json!([
            "toggle_recording",
            "toggle_streaming",
            "toggle_replay_buffer",
            "save_replay",
            "transition",
            "stop_all_sounds"
        ])
    );
}

#[test]
fn a_hotkey_does_what_the_matching_request_does() {
    let h = Fake::new();
    ok(
        &h,
        "TriggerHotkeyByName",
        json!({"hotkeyName": "toggle_recording"}),
    );
    ok(
        &h,
        "TriggerHotkeyByName",
        json!({"hotkeyName": "toggle_streaming"}),
    );
    ok(
        &h,
        "TriggerHotkeyByName",
        json!({"hotkeyName": "toggle_replay_buffer"}),
    );
    ok(
        &h,
        "TriggerHotkeyByName",
        json!({"hotkeyName": "stop_all_sounds"}),
    );
    assert_eq!(
        h.log(),
        [
            "set_recording(true)",
            "set_streaming(true)",
            "set_replay_buffer(true)",
            "stop_all_sounds"
        ]
    );
}

#[test]
fn hotkeys_keep_the_guards_of_their_requests() {
    let h = Fake::new();
    // Studio mode is off, so the transition hotkey answers exactly what TriggerStudioModeTransition
    // does: the documented 506 with the actionable comment, and nothing reaches the host.
    assert_eq!(
        req(
            &h,
            "TriggerHotkeyByName",
            json!({"hotkeyName": "transition"})
        )
        .unwrap_err(),
        (506, crate::dispatch::STUDIO_OFF.to_string())
    );
    assert!(h.log().is_empty(), "a guarded hotkey is not a silent OK");
    // Nothing is buffering, so saving is a 501, as SaveReplayBuffer's is.
    let mut r = Fake::new();
    r.fail = RefCell::new(Some(HostError::new("not running")));
    assert_eq!(
        code(
            &r,
            "TriggerHotkeyByName",
            json!({"hotkeyName": "save_replay"})
        ),
        501
    );
    let mut s = Fake::new();
    s.studio = Studio {
        enabled: true,
        preview: Some("Main".into()),
    };
    ok(
        &s,
        "TriggerHotkeyByName",
        json!({"hotkeyName": "transition"}),
    );
    assert_eq!(s.log(), ["transition"]);
}

#[test]
fn hotkey_errors() {
    let h = Fake::new();
    assert_eq!(code(&h, "TriggerHotkeyByName", json!({})), 300);
    assert_eq!(
        code(&h, "TriggerHotkeyByName", json!({"hotkeyName": 1})),
        300
    );
    assert_eq!(
        code(
            &h,
            "TriggerHotkeyByName",
            json!({"hotkeyName": "OBSBasic.StartRecording"})
        ),
        600
    );
    // The ones that need an argument are not offered.
    assert_eq!(
        code(
            &h,
            "TriggerHotkeyByName",
            json!({"hotkeyName": "switch_scene"})
        ),
        600
    );
    assert_eq!(
        code(
            &Fake::refusing(),
            "TriggerHotkeyByName",
            json!({"hotkeyName": "stop_all_sounds"})
        ),
        205
    );
}

// ---- fields -------------------------------------------------------------------------------------

/// OBS clients send supersets of the fields we document, so an extra key in `requestData` is
/// ignored (as OBS ignores it), for the original 36 and the new 13 alike. A *required* field is
/// never defaulted: a misspelling is a 300, so "not sent" and "sent" stay distinguishable. Closed
/// sets (`filterSettings`, audio tracks, hotkey names, transition names) refuse names they lack.
#[test]
fn unknown_fields_are_ignored_but_a_misspelled_required_field_is_a_300() {
    let h = Fake::new();
    // Ignored extras: the answer comes from the documented fields only.
    assert_eq!(
        ok(
            &h,
            "GetInputMute",
            json!({"inputName": "Cam", "inputMuted": false, "extra": [1, 2]})
        )["inputMuted"],
        true
    );
    assert_eq!(
        ok(
            &h,
            "GetSceneItemEnabled",
            json!({"sceneName": "Main", "sceneItemId": 1, "irrelevant": true})
        )["sceneItemEnabled"],
        true
    );
    // A read-only or newer OBS transform field is ignored, as OBS ignores it.
    ok(
        &h,
        "SetSceneItemTransform",
        json!({"sceneName": "Main", "sceneItemId": 1,
               "sceneItemTransform": {"positionX": 4, "cropToBounds": true}}),
    );
    // A typo in a required field is missing, never defaulted.
    assert_eq!(code(&h, "GetInputMute", json!({"inputNames": "Cam"})), 300);
    assert_eq!(
        code(
            &h,
            "GetSceneItemTransform",
            json!({"sceneName": "Main", "sceneItemID": 1})
        ),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetSourceFilterEnabled",
            json!({"sourceName": "Cam", "filterName": "Gain", "enabled": true})
        ),
        300
    );
    assert_eq!(
        code(
            &h,
            "SetCurrentSceneTransition",
            json!({"transition": "Cut"})
        ),
        300
    );
    assert_eq!(
        code(
            &h,
            "TriggerHotkeyByName",
            json!({"hotkey": "toggle_recording"})
        ),
        300
    );
    // Closed sets refuse a name they do not know (OBS's names are not ours).
    assert_eq!(
        code(
            &h,
            "SetCurrentSceneTransition",
            json!({"transitionName": "fade"})
        ),
        600
    );
    assert_eq!(
        code(
            &h,
            "TriggerHotkeyByName",
            json!({"hotkeyName": "toggle_recording "})
        ),
        600
    );
}

// ---- over the JSON host (what the Qt callback sees) ---------------------------------------------

#[test]
fn json_host_sends_each_new_action_as_one_op_with_stable_argument_names() {
    let seen = std::rc::Rc::new(RefCell::new(Vec::<(String, Value)>::new()));
    let log = seen.clone();
    let host = JsonHost::new(move |op, args| {
        log.borrow_mut().push((op.to_string(), args));
        Ok(Value::Null)
    });
    host.set_scene_item_transform("S", 7, &json!({"x": 1.0}))
        .unwrap();
    host.set_item_audio("S", 7, &json!({"audio_muted": true}))
        .unwrap();
    host.set_item_filters("S", 7, FilterChain::Video, &[json!({"kind": "x"})])
        .unwrap();
    host.set_transition(&Transition::default()).unwrap();
    host.stop_all_sounds().unwrap();
    let ops = seen.borrow();
    assert_eq!(
        ops[0],
        (
            "set_scene_item_transform".into(),
            json!({"scene": "S", "item_id": 7, "transform": {"x": 1.0}})
        )
    );
    assert_eq!(
        ops[1],
        (
            "set_item_audio".into(),
            json!({"scene": "S", "item_id": 7, "audio": {"audio_muted": true}})
        )
    );
    assert_eq!(
        ops[2],
        (
            "set_item_filters".into(),
            json!({"scene": "S", "item_id": 7, "chain": "video", "filters": [{"kind": "x"}]})
        )
    );
    assert_eq!(ops[3].0, "set_transition");
    assert_eq!(ops[3].1["transition"]["duration_ms"], 300);
    assert_eq!(ops[3].1["transition"]["kind"]["kind"], "fade");
    assert_eq!(ops[4], ("stop_all_sounds".into(), Value::Null));
}

#[test]
fn an_older_bridge_that_does_not_know_an_op_degrades_honestly() {
    // The Qt bridge answers an unknown op with an error; reads fall back to "unknown".
    let host = JsonHost::new(|op, _| match op {
        "scenes" => Ok(
            json!([{"name": "Main", "items": [{"id": 1, "name": "Cam", "visible": true,
            "source": {"kind": "color", "bgra": [0,0,0,255], "width": 1, "height": 1}}]}]),
        ),
        _ => Err(HostError::new(format!("unknown host operation '{op}'"))),
    });
    // Old scenes JSON has no transform: reported as not reported, never as zeros.
    let (c, _) = dispatch(
        "GetSceneItemTransform",
        &json!({"sceneName": "Main", "sceneItemId": 1}),
        &host,
    )
    .unwrap_err();
    assert_eq!(c, 205);
    let (c, _) = dispatch("GetCurrentSceneTransition", &json!({}), &host).unwrap_err();
    assert_eq!(c, 205);
    let (c, m) = dispatch(
        "SetCurrentSceneTransitionDuration",
        &json!({"transitionDuration": 500}),
        &host,
    )
    .unwrap_err();
    assert_eq!(c, 205, "{m}");
    // The list still works and simply has no transform.
    let r = dispatch("GetSceneItemList", &json!({"sceneName": "Main"}), &host).unwrap();
    assert!(r["sceneItems"][0].get("sceneItemTransform").is_none());
}

#[test]
fn the_collection_json_the_engine_ffi_returns_parses_into_items_with_detail() {
    let col = json!([{ "name": "A", "vertical": [], "items": [
        { "id": 1, "name": "i", "visible": true, "source": {"kind": "test_pattern", "width": 1, "height": 1},
          "transform": {"x": 1.0, "y": 2.0, "scale_x": 1.0, "scale_y": 1.0},
          "audio_volume": 1.0, "audio_muted": false, "audio_tracks": 1,
          "video_filters": [{"enabled": true, "kind": "chroma_key"}], "audio_filters": [],
          "keep_running": false, "audio_balance": 0.0 } ] }]);
    let scenes: Vec<Scene> = serde_json::from_value(col).unwrap();
    let it = &scenes[0].items[0];
    assert_eq!(it.transform.unwrap().x, 1.0);
    assert_eq!(it.audio_tracks, Some(1));
    assert_eq!(it.video_filters.len(), 1);
}

#[test]
fn a_detail_field_of_the_wrong_shape_is_not_reported_and_does_not_break_the_scene_list() {
    let col = json!([{ "name": "A", "items": [
        { "id": 1, "name": "i", "visible": true, "source": {"kind": "test_pattern", "width": 1, "height": 1},
          "transform": {}, "audio_volume": "loud", "audio_muted": 3, "audio_tracks": -1,
          "source_size": [1] } ] }]);
    let scenes: Vec<Scene> = serde_json::from_value(col).unwrap();
    let it = &scenes[0].items[0];
    assert!(it.transform.is_none() && it.audio_volume.is_none() && it.audio_muted.is_none());
    assert!(it.audio_tracks.is_none() && it.source_size.is_none());
}
