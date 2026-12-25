use std::cell::RefCell;
use std::rc::Rc;

use ferrous_core::SourceConfig;
use ferrous_remote::{intent, status, Reply};
use serde_json::{json, Value};

use crate::convert::{db_to_mul, mul_to_db, SILENCE_DB};
use crate::events::{self, OutputState, Snapshot, Tracker};
use crate::host::*;
use crate::{dispatch, input_kind, JsonHost, REQUESTS};

// ---- a fake host ------------------------------------------------------------------------------

fn src(v: Value) -> SourceConfig {
    serde_json::from_value(v).expect("source json")
}

fn item(id: u64, name: &str, visible: bool, locked: bool, source: Value) -> Item {
    Item {
        locked,
        ..Item::new(id, name, visible, src(source))
    }
}

struct State {
    scenes: Vec<Scene>,
    program: Option<String>,
    studio: Studio,
    audio: Vec<AudioInput>,
    outputs: Outputs,
    stats: Stats,
    save_error: Option<HostError>,
    action_error: Option<HostError>,
    /// Start requests are accepted but the output is not running yet (the egui shell's behaviour).
    async_start: bool,
    panic: bool,
    custom: Vec<Value>,
}

struct Fake {
    st: RefCell<State>,
    log: RefCell<Vec<String>>,
}

fn audio(id: &str, name: &str, muted: bool, volume: f64) -> AudioInput {
    AudioInput {
        id: id.into(),
        name: name.into(),
        muted,
        volume,
    }
}

impl Fake {
    fn new() -> Self {
        let scenes = vec![
            Scene {
                name: "Main".into(),
                items: vec![
                    item(
                        1,
                        "Cam",
                        true,
                        false,
                        json!({"kind":"video_device","device":"HD Cam"}),
                    ),
                    item(
                        2,
                        "Alert",
                        false,
                        true,
                        json!({"kind":"browser","url":"https://a.example/x","width":800,"height":600}),
                    ),
                    item(
                        3,
                        "Title",
                        true,
                        false,
                        json!({"kind":"text","text":"hi","size":48.0,"bgra":[255,255,255,255]}),
                    ),
                ],
            },
            Scene {
                name: "BRB".into(),
                items: vec![
                    item(
                        4,
                        "Back",
                        true,
                        false,
                        json!({"kind":"scene","name":"Main"}),
                    ),
                    item(
                        5,
                        "Clip",
                        true,
                        false,
                        json!({"kind":"media","input":"a.mp4","looping":false}),
                    ),
                    item(
                        6,
                        "Logo",
                        true,
                        false,
                        json!({"kind":"image","path":"C:/logo.png"}),
                    ),
                    item(
                        7,
                        "Bg",
                        true,
                        false,
                        json!({"kind":"color","bgra":[0,0,0,255],"width":10,"height":10}),
                    ),
                ],
            },
        ];
        let rec = Output {
            path: Some("C:/rec/old.mkv".into()),
            ..Output::default()
        };
        Self {
            st: RefCell::new(State {
                scenes,
                program: Some("Main".into()),
                studio: Studio::default(),
                audio: vec![
                    audio("desktop", "Desktop Audio", false, 1.0),
                    audio("mic", "Mic/Aux", true, 0.5),
                    audio("app-1", "Game", false, 2.0),
                ],
                outputs: Outputs {
                    recording: rec,
                    ..Outputs::default()
                },
                stats: Stats {
                    fps: 59.5,
                    render_ms: 2.5,
                    lagged_frames: 3,
                },
                save_error: None,
                action_error: None,
                async_start: false,
                panic: false,
                custom: vec![],
            }),
            log: RefCell::new(vec![]),
        }
    }

    fn with(f: impl FnOnce(&mut State)) -> Self {
        let h = Self::new();
        f(&mut h.st.borrow_mut());
        h
    }

    fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    fn rec(&self, s: String) -> HostResult {
        if self.st.borrow().panic {
            panic!("host exploded");
        }
        self.log.borrow_mut().push(s);
        match self.st.borrow().action_error.clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn check_panic(&self) {
        if self.st.borrow().panic {
            panic!("host exploded");
        }
    }
}

impl Host for Fake {
    fn app_version(&self) -> String {
        "9.9.9".into()
    }
    fn stats(&self) -> Stats {
        self.check_panic();
        self.st.borrow().stats.clone()
    }
    fn scenes(&self) -> Vec<Scene> {
        self.check_panic();
        self.st.borrow().scenes.clone()
    }
    fn program_scene(&self) -> Option<String> {
        self.check_panic();
        self.st.borrow().program.clone()
    }
    fn studio(&self) -> Studio {
        self.check_panic();
        self.st.borrow().studio.clone()
    }
    fn audio_inputs(&self) -> Vec<AudioInput> {
        self.check_panic();
        self.st.borrow().audio.clone()
    }
    fn outputs(&self) -> Outputs {
        self.check_panic();
        self.st.borrow().outputs.clone()
    }
    fn set_program_scene(&self, name: &str) -> HostResult {
        self.rec(format!("set_program_scene({name})"))?;
        self.st.borrow_mut().program = Some(name.into());
        Ok(())
    }
    fn set_studio_mode(&self, on: bool) -> HostResult {
        self.rec(format!("set_studio_mode({on})"))?;
        let mut s = self.st.borrow_mut();
        s.studio.enabled = on;
        if on {
            s.studio.preview = s.program.clone();
        }
        Ok(())
    }
    fn set_preview_scene(&self, name: &str) -> HostResult {
        self.rec(format!("set_preview_scene({name})"))?;
        self.st.borrow_mut().studio.preview = Some(name.into());
        Ok(())
    }
    fn transition(&self) -> HostResult {
        self.rec("transition".into())?;
        let mut s = self.st.borrow_mut();
        s.program = s.studio.preview.clone();
        Ok(())
    }
    fn set_scene_item_enabled(&self, scene: &str, id: u64, on: bool) -> HostResult {
        self.rec(format!("set_scene_item_enabled({scene},{id},{on})"))?;
        let mut s = self.st.borrow_mut();
        for sc in s.scenes.iter_mut().filter(|s| s.name == scene) {
            for it in sc.items.iter_mut().filter(|i| i.id == id) {
                it.visible = on;
            }
        }
        Ok(())
    }
    fn set_input_source(&self, name: &str, source: &SourceConfig) -> HostResult {
        self.rec(format!("set_input_source({name})"))?;
        let mut s = self.st.borrow_mut();
        if let Some(it) = s
            .scenes
            .iter_mut()
            .flat_map(|s| s.items.iter_mut())
            .find(|i| i.name == name)
        {
            it.source = source.clone();
        }
        Ok(())
    }
    fn set_input_muted(&self, name: &str, muted: bool) -> HostResult {
        self.rec(format!("set_input_muted({name},{muted})"))?;
        let mut s = self.st.borrow_mut();
        if let Some(c) = s.audio.iter_mut().find(|c| c.name == name) {
            c.muted = muted;
        }
        Ok(())
    }
    fn set_input_volume(&self, name: &str, mul: f64) -> HostResult {
        self.rec(format!("set_input_volume({name},{mul})"))?;
        let mut s = self.st.borrow_mut();
        if let Some(c) = s.audio.iter_mut().find(|c| c.name == name) {
            c.volume = mul.clamp(0.0, 2.0); // the engine's clamp
        }
        Ok(())
    }
    fn set_recording(&self, on: bool) -> HostResult {
        self.rec(format!("set_recording({on})"))?;
        let mut s = self.st.borrow_mut();
        if !s.async_start {
            s.outputs.recording.active = on;
            if on {
                s.outputs.recording.path = Some("C:/rec/new.mkv".into());
            }
        }
        Ok(())
    }
    fn set_streaming(&self, on: bool) -> HostResult {
        self.rec(format!("set_streaming({on})"))?;
        let mut s = self.st.borrow_mut();
        if !s.async_start {
            s.outputs.streaming.active = on;
        }
        Ok(())
    }
    fn set_replay_buffer(&self, on: bool) -> HostResult {
        self.rec(format!("set_replay_buffer({on})"))?;
        let mut s = self.st.borrow_mut();
        if !s.async_start {
            s.outputs.replay_active = on;
        }
        Ok(())
    }
    fn save_replay(&self) -> HostResult {
        self.rec("save_replay".into())?;
        match self.st.borrow().save_error.clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    fn broadcast_custom_event(&self, data: &Value) -> HostResult {
        self.rec("broadcast_custom_event".into())?;
        self.st.borrow_mut().custom.push(data.clone());
        Ok(())
    }
}

fn req(h: &Fake, rt: &str, d: Value) -> Reply {
    dispatch(rt, &d, h)
}

fn ok(h: &Fake, rt: &str, d: Value) -> Value {
    match req(h, rt, d) {
        Ok(v) => v,
        Err(e) => panic!("{rt}: expected success, got {e:?}"),
    }
}

fn err(h: &Fake, rt: &str, d: Value) -> (u16, String) {
    match req(h, rt, d) {
        Err(e) => e,
        Ok(v) => panic!("{rt}: expected an error, got {v}"),
    }
}

fn code(h: &Fake, rt: &str, d: Value) -> u16 {
    err(h, rt, d).0
}

fn near(a: &Value, b: f64) {
    let a = a.as_f64().unwrap_or(f64::NAN);
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

// ---- the request table ------------------------------------------------------------------------

#[test]
fn requests_list_is_the_egui_list_and_every_entry_is_handled() {
    // 36 from the egui shell, then the 13 added for Stream Deck / Touch Portal (extra.rs).
    assert_eq!(REQUESTS.len(), 49);
    let mut sorted: Vec<_> = REQUESTS.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 49, "duplicates in REQUESTS");
    let h = Fake::new();
    for rt in REQUESTS {
        // A request with empty data may succeed or complain about a field; it is never "unknown".
        let c = req(&Fake::new(), rt, json!({})).err().map(|e| e.0);
        assert_ne!(
            c,
            Some(status::UNKNOWN_REQUEST_TYPE),
            "{rt} is listed but not handled"
        );
    }
    for rt in [
        "",
        "Sleep",
        "getversion",
        "GetVirtualCamStatus",
        "StartVirtualCam",
        "TriggerHotkeyByKeySequence",
        "GetSceneItemSource",
        "SetCurrentProgramScene ",
        "GetVersion\0",
    ] {
        let (c, m) = err(&h, rt, json!({}));
        assert_eq!(c, status::UNKNOWN_REQUEST_TYPE, "{rt:?}");
        assert_eq!(m, format!("{rt} isn't supported by Ferrous Studio"));
    }
}

#[test]
fn get_version() {
    let r = ok(&Fake::new(), "GetVersion", json!({}));
    assert_eq!(r["obsVersion"], "30.2.0");
    assert_eq!(r["obsWebSocketVersion"], "5.5.0");
    assert_eq!(r["rpcVersion"], 1);
    assert_eq!(r["supportedImageFormats"], json!([]));
    assert_eq!(
        r["platform"],
        if cfg!(windows) { "windows" } else { "linux" }
    );
    assert_eq!(r["platformDescription"], "Ferrous Studio 9.9.9");
    assert_eq!(r["availableRequests"], json!(REQUESTS));
    assert_eq!(r.as_object().unwrap().len(), 7);
}

#[test]
fn get_stats_reports_engine_figures_and_constant_zeros() {
    let h = Fake::with(|s| {
        s.outputs.recording.frames_skipped = 1;
        s.outputs.recording.frames_written = 100;
        s.outputs.streaming.frames_skipped = 2;
        s.outputs.streaming.frames_written = 50;
    });
    assert_eq!(
        ok(&h, "GetStats", json!({})),
        json!({
            "activeFps": 59.5, "averageFrameRenderTime": 2.5,
            "renderSkippedFrames": 3, "renderTotalFrames": 0,
            "outputSkippedFrames": 3, "outputTotalFrames": 150,
            "cpuUsage": 0.0, "memoryUsage": 0.0, "availableDiskSpace": 0.0,
            "webSocketSessionIncomingMessages": 0, "webSocketSessionOutgoingMessages": 0,
        })
    );
    // Counters never overflow.
    let h = Fake::with(|s| {
        s.outputs.recording.frames_written = u64::MAX;
        s.outputs.streaming.frames_written = 5;
    });
    assert_eq!(
        ok(&h, "GetStats", json!({}))["outputTotalFrames"],
        json!(u64::MAX)
    );
}

#[test]
fn scenes_program_and_preview() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetSceneList", json!({})),
        json!({
            "currentProgramSceneName": "Main", "currentPreviewSceneName": null,
            "currentPreviewSceneIndex": null,
            "scenes": [
                { "sceneName": "BRB", "sceneIndex": 0, "sceneUuid": "ferrous-scene-1" },
                { "sceneName": "Main", "sceneIndex": 1, "sceneUuid": "ferrous-scene-0" },
            ],
        })
    );
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({})),
        json!({
            "sceneName": "Main", "currentProgramSceneName": "Main",
            "currentPreviewSceneName": null, "currentPreviewSceneIndex": null,
        })
    );
    assert_eq!(
        ok(&h, "SetCurrentProgramScene", json!({ "sceneName": "BRB" })),
        Value::Null
    );
    assert_eq!(h.log(), ["set_program_scene(BRB)"]);
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({}))["sceneName"],
        "BRB"
    );
}

#[test]
fn studio_mode_round() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetStudioModeEnabled", json!({})),
        json!({ "studioModeEnabled": false })
    );
    // Turning it on to the state it is already in does not call the host.
    assert_eq!(
        ok(
            &h,
            "SetStudioModeEnabled",
            json!({ "studioModeEnabled": false })
        ),
        Value::Null
    );
    assert!(h.log().is_empty());
    assert_eq!(
        ok(
            &h,
            "SetStudioModeEnabled",
            json!({ "studioModeEnabled": true })
        ),
        Value::Null
    );
    assert_eq!(h.log(), ["set_studio_mode(true)"]);
    assert_eq!(
        ok(&h, "GetStudioModeEnabled", json!({})),
        json!({ "studioModeEnabled": true })
    );
    assert_eq!(
        ok(&h, "GetCurrentPreviewScene", json!({})),
        json!({ "sceneName": "Main", "currentPreviewSceneName": "Main" })
    );
    // Studio mode starts the preview at the program scene: "Main" is the second row of the
    // bottom-to-top list, so its index matches `sceneIndex`.
    assert_eq!(
        ok(&h, "GetSceneList", json!({}))["currentPreviewSceneIndex"],
        1
    );
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({}))["currentPreviewSceneName"],
        "Main"
    );
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({}))["currentPreviewSceneIndex"],
        1
    );
    assert_eq!(
        ok(&h, "SetCurrentPreviewScene", json!({ "sceneName": "BRB" })),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetSceneList", json!({}))["currentPreviewSceneName"],
        "BRB"
    );
    assert_eq!(
        ok(&h, "GetSceneList", json!({}))["currentPreviewSceneIndex"],
        0
    );
    assert_eq!(
        ok(&h, "TriggerStudioModeTransition", json!({})),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({}))["sceneName"],
        "BRB"
    );
    assert_eq!(
        h.log(),
        [
            "set_studio_mode(true)",
            "set_preview_scene(BRB)",
            "transition"
        ]
    );
    assert_eq!(
        ok(
            &h,
            "SetStudioModeEnabled",
            json!({ "studioModeEnabled": false })
        ),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetSceneList", json!({}))["currentPreviewSceneName"],
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetSceneList", json!({}))["currentPreviewSceneIndex"],
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({}))["currentPreviewSceneName"],
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetCurrentProgramScene", json!({}))["currentPreviewSceneIndex"],
        Value::Null
    );
}

/// The preview fields were added to an existing response, so a client that parses them must get a
/// value on both requests whenever studio mode has a preview scene, and null (not a missing key)
/// when it does not. The fake host gives "Main"/"BRB" the indexes 1/0 in the bottom-to-top list.
#[test]
fn preview_scene_fields_are_null_off_and_set_on() {
    let h = Fake::new();
    for rt in ["GetSceneList", "GetCurrentProgramScene"] {
        let r = ok(&h, rt, json!({}));
        assert_eq!(r["currentPreviewSceneName"], Value::Null, "{rt}");
        assert_eq!(r["currentPreviewSceneIndex"], Value::Null, "{rt}");
    }

    ok(
        &h,
        "SetStudioModeEnabled",
        json!({ "studioModeEnabled": true }),
    );
    for (name, index) in [("Main", 1), ("BRB", 0)] {
        ok(&h, "SetCurrentPreviewScene", json!({ "sceneName": name }));
        for rt in ["GetSceneList", "GetCurrentProgramScene"] {
            let r = ok(&h, rt, json!({}));
            assert_eq!(r["currentPreviewSceneName"], name, "{rt}");
            assert_eq!(r["currentPreviewSceneIndex"], index, "{rt}");
        }
    }

    ok(
        &h,
        "SetStudioModeEnabled",
        json!({ "studioModeEnabled": false }),
    );
    for rt in ["GetSceneList", "GetCurrentProgramScene"] {
        let r = ok(&h, rt, json!({}));
        assert_eq!(r["currentPreviewSceneName"], Value::Null, "{rt}");
        assert_eq!(r["currentPreviewSceneIndex"], Value::Null, "{rt}");
    }
}

#[test]
fn preview_requests_need_studio_mode_before_anything_else_is_checked() {
    let h = Fake::new();
    for rt in [
        "GetCurrentPreviewScene",
        "SetCurrentPreviewScene",
        "TriggerStudioModeTransition",
    ] {
        // Even malformed data gets the studio answer first, as in the egui adapter.
        for d in [
            json!({}),
            json!({ "sceneName": "BRB" }),
            json!({ "sceneName": 5 }),
            Value::Null,
        ] {
            assert_eq!(
                err(&h, rt, d),
                (506, crate::dispatch::STUDIO_OFF.to_string()),
                "{rt}"
            );
        }
    }
    assert!(h.log().is_empty());
}

/// Pins the studio request mapping while the Qt shell has no studio mode: the preview/transition
/// trio is refused by the dispatcher with 506 (before any field check), and only
/// `SetStudioModeEnabled(true)` reaches the host, which refuses it with 205. The comment has to
/// tell a remote client what to do (wait for studio mode), not just name the state.
///
/// This test is meant to fail when studio mode lands (`docs/archive/DESIGN-STUDIO-MODE.md` §7): the 506s
/// become 100s and `SetStudioModeEnabled(true)` must stop being refused. Update it deliberately.
#[test]
fn studio_request_mapping_is_pinned_until_studio_mode_exists() {
    // 506: the dispatcher's gate, with an actionable comment.
    let h = Fake::new();
    for rt in [
        "GetCurrentPreviewScene",
        "SetCurrentPreviewScene",
        "TriggerStudioModeTransition",
    ] {
        let (code, comment) = err(&h, rt, json!({ "sceneName": "BRB" }));
        assert_eq!(code, 506, "{rt}");
        assert!(comment.starts_with("studio mode is off"), "{rt}: {comment}");
        assert!(
            comment.contains("StudioModeStateChanged"),
            "{rt}: the comment must say what to wait for: {comment}"
        );
    }

    // 205: the host refusal for `SetStudioModeEnabled(true)`, passed through unchanged.
    let refusal = "studio mode is not available in the Ferrous Qt shell";
    let h = Fake::with(|s| s.action_error = Some(HostError::with_code(205, refusal)));
    assert_eq!(
        err(
            &h,
            "SetStudioModeEnabled",
            json!({ "studioModeEnabled": true })
        ),
        (205, refusal.to_string())
    );
    assert_eq!(h.log(), ["set_studio_mode(true)"]);

    // `false` while already off is a successful no-op, not a 205: the mapping the Qt shell relies
    // on so an OBS client's startup sequence is not an error.
    let h = Fake::new();
    assert_eq!(
        ok(
            &h,
            "SetStudioModeEnabled",
            json!({ "studioModeEnabled": false })
        ),
        Value::Null
    );
    assert!(h.log().is_empty());
}

#[test]
fn scene_items() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetSceneItemList", json!({ "sceneName": "Main" })),
        json!({ "sceneItems": [
            { "sceneItemId": 1, "sceneItemIndex": 0, "sourceName": "Cam", "sceneItemEnabled": true, "sceneItemLocked": false, "inputKind": "dshow_input", "isGroup": false, "sourceType": "OBS_SOURCE_TYPE_INPUT" },
            { "sceneItemId": 2, "sceneItemIndex": 1, "sourceName": "Alert", "sceneItemEnabled": false, "sceneItemLocked": true, "inputKind": "browser_source", "isGroup": false, "sourceType": "OBS_SOURCE_TYPE_INPUT" },
            { "sceneItemId": 3, "sceneItemIndex": 2, "sourceName": "Title", "sceneItemEnabled": true, "sceneItemLocked": false, "inputKind": "text_gdiplus_v3", "isGroup": false, "sourceType": "OBS_SOURCE_TYPE_INPUT" },
        ] })
    );
    let brb = ok(&h, "GetSceneItemList", json!({ "sceneName": "BRB" }));
    let kinds: Vec<_> = brb["sceneItems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["inputKind"].as_str().unwrap(),
                i["sourceType"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("scene", "OBS_SOURCE_TYPE_SCENE"),
            ("ffmpeg_source", "OBS_SOURCE_TYPE_INPUT"),
            ("image_source", "OBS_SOURCE_TYPE_INPUT"),
            ("color_source_v3", "OBS_SOURCE_TYPE_INPUT")
        ]
    );
    assert_eq!(
        ok(
            &h,
            "GetSceneItemId",
            json!({ "sceneName": "Main", "sourceName": "Title" })
        ),
        json!({ "sceneItemId": 3 })
    );
    assert_eq!(
        ok(
            &h,
            "GetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 2 })
        ),
        json!({ "sceneItemEnabled": false })
    );
    assert_eq!(
        ok(
            &h,
            "SetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 2, "sceneItemEnabled": true })
        ),
        Value::Null
    );
    assert_eq!(h.log(), ["set_scene_item_enabled(Main,2,true)"]);
    assert_eq!(
        ok(
            &h,
            "GetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 2 })
        ),
        json!({ "sceneItemEnabled": true })
    );
}

#[test]
fn input_kinds_cover_every_source() {
    // One of every SourceConfig variant maps to the egui adapter's string.
    let cases = [
        (
            json!({"kind":"display_capture","monitor_index":0,"capture_cursor":true}),
            "monitor_capture",
        ),
        (
            json!({"kind":"dxgi_display_capture","monitor_index":0,"capture_cursor":true}),
            "monitor_capture",
        ),
        (
            json!({"kind":"window_capture","title_contains":"x","capture_cursor":true}),
            "window_capture",
        ),
        (
            json!({"kind":"game_capture","program":"","capture_cursor":true}),
            "game_capture",
        ),
        (json!({"kind":"image","path":"a.png"}), "image_source"),
        (
            json!({"kind":"color","bgra":[0,0,0,0],"width":1,"height":1}),
            "color_source_v3",
        ),
        (
            json!({"kind":"test_pattern","width":1,"height":1}),
            "ferrous_test_pattern",
        ),
        (json!({"kind":"video_device","device":"d"}), "dshow_input"),
        (
            json!({"kind":"media","input":"a","looping":true}),
            "ffmpeg_source",
        ),
        (
            json!({"kind":"application_audio","process":"a.exe"}),
            "wasapi_process_output_capture",
        ),
        (
            json!({"kind":"text","text":"","size":10.0,"bgra":[0,0,0,0]}),
            "text_gdiplus_v3",
        ),
        (json!({"kind":"scene","name":"Main"}), "scene"),
        (json!({"kind":"clone","source":1}), "source_clone"),
        (
            json!({"kind":"browser","url":"u","width":1,"height":1}),
            "browser_source",
        ),
        (
            json!({"kind":"plugin","plugin":"p"}),
            "ferrous_plugin_source",
        ),
        (
            json!({"kind":"link_receiver","sender":"s"}),
            "teleport-source",
        ),
        (
            json!({"kind":"obs_plugin","type_id":"my_obs_kind"}),
            "my_obs_kind",
        ),
    ];
    for (j, kind) in cases {
        assert_eq!(input_kind(&src(j.clone())), kind, "{j}");
    }
}

#[test]
fn input_list_lists_desktop_and_mic_then_every_non_scene_item() {
    let h = Fake::new();
    let r = ok(&h, "GetInputList", json!({}));
    let names: Vec<_> = r["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["inputName"].as_str().unwrap().to_string())
        .collect();
    // "Game" is a mixer channel but not desktop/mic, and "Back" is a scene: neither is listed.
    assert_eq!(
        names,
        [
            "Desktop Audio",
            "Mic/Aux",
            "Cam",
            "Alert",
            "Title",
            "Clip",
            "Logo",
            "Bg"
        ]
    );
    assert_eq!(
        r["inputs"][0],
        json!({ "inputName": "Desktop Audio", "inputKind": "wasapi_output_capture", "unversionedInputKind": "wasapi" })
    );
    assert_eq!(
        r["inputs"][1],
        json!({ "inputName": "Mic/Aux", "inputKind": "wasapi_input_capture", "unversionedInputKind": "wasapi" })
    );
    assert_eq!(
        r["inputs"][3],
        json!({ "inputName": "Alert", "inputKind": "browser_source", "unversionedInputKind": "browser_source" })
    );
}

#[test]
fn input_list_repeats_a_name_used_in_two_scenes_like_the_egui_adapter() {
    let h = Fake::with(|s| {
        s.scenes[1].items.push(item(
            9,
            "Cam",
            true,
            false,
            json!({"kind":"video_device","device":"HD Cam"}),
        ))
    });
    let r = ok(&h, "GetInputList", json!({}));
    let cams = r["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["inputName"] == "Cam")
        .count();
    assert_eq!(cams, 2);
}

#[test]
fn get_input_settings() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetInputSettings", json!({ "inputName": "Logo" })),
        json!({ "inputSettings": { "kind": "image", "path": "C:/logo.png" }, "inputKind": "image_source" })
    );
    let r = ok(&h, "GetInputSettings", json!({ "inputName": "Alert" }));
    assert_eq!(r["inputKind"], "browser_source");
    assert_eq!(r["inputSettings"]["url"], "https://a.example/x");
    assert_eq!(r["inputSettings"]["kind"], "browser");
}

#[test]
fn set_input_settings_changes_text_browser_media_and_image() {
    let h = Fake::new();
    assert_eq!(
        ok(
            &h,
            "SetInputSettings",
            json!({ "inputName": "Title", "inputSettings": { "text": "live now" } })
        ),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetInputSettings", json!({ "inputName": "Title" }))["inputSettings"]["text"],
        "live now"
    );
    assert_eq!(
        ok(
            &h,
            "SetInputSettings",
            json!({ "inputName": "Alert", "inputSettings": { "url": "https://b.example/", "css": "body{}" } })
        ),
        Value::Null
    );
    let r = ok(&h, "GetInputSettings", json!({ "inputName": "Alert" }));
    assert_eq!(
        (
            r["inputSettings"]["url"].as_str(),
            r["inputSettings"]["css"].as_str()
        ),
        (Some("https://b.example/"), Some("body{}"))
    );
    assert_eq!(
        ok(
            &h,
            "SetInputSettings",
            json!({ "inputName": "Clip", "inputSettings": { "local_file": "b.mp4", "looping": true } })
        ),
        Value::Null
    );
    let r = ok(&h, "GetInputSettings", json!({ "inputName": "Clip" }));
    assert_eq!(
        (
            r["inputSettings"]["input"].clone(),
            r["inputSettings"]["looping"].clone()
        ),
        (json!("b.mp4"), json!(true))
    );
    // `local_file` wins over `input`; `input` alone also works.
    ok(
        &h,
        "SetInputSettings",
        json!({ "inputName": "Clip", "inputSettings": { "input": "c.mp4", "local_file": "d.mp4" } }),
    );
    assert_eq!(
        ok(&h, "GetInputSettings", json!({ "inputName": "Clip" }))["inputSettings"]["input"],
        "d.mp4"
    );
    ok(
        &h,
        "SetInputSettings",
        json!({ "inputName": "Clip", "inputSettings": { "input": "e.mp4" } }),
    );
    assert_eq!(
        ok(&h, "GetInputSettings", json!({ "inputName": "Clip" }))["inputSettings"]["input"],
        "e.mp4"
    );
    assert_eq!(
        ok(
            &h,
            "SetInputSettings",
            json!({ "inputName": "Logo", "inputSettings": { "file": "D:/new.png" } })
        ),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetInputSettings", json!({ "inputName": "Logo" }))["inputSettings"]["path"],
        "D:/new.png"
    );
}

#[test]
fn set_input_settings_ignores_unknown_and_mistyped_keys_and_skips_a_no_op() {
    // The egui adapter reports success and changes nothing; a host call would be wasted.
    let h = Fake::new();
    for s in [
        json!({}),
        json!({ "text": 5 }),
        json!({ "other": "x" }),
        Value::Null,
        json!("text"),
        json!([1]),
    ] {
        assert_eq!(
            ok(
                &h,
                "SetInputSettings",
                json!({ "inputName": "Title", "inputSettings": s })
            ),
            Value::Null
        );
    }
    assert_eq!(
        ok(&h, "SetInputSettings", json!({ "inputName": "Title" })),
        Value::Null
    );
    assert_eq!(
        ok(
            &h,
            "SetInputSettings",
            json!({ "inputName": "Title", "inputSettings": { "text": "hi" } })
        ),
        Value::Null
    );
    assert!(h.log().is_empty(), "{:?}", h.log());
}

#[test]
fn set_input_settings_on_other_kinds_is_a_400() {
    let h = Fake::new();
    for name in ["Cam", "Bg", "Back"] {
        assert_eq!(
            err(
                &h,
                "SetInputSettings",
                json!({ "inputName": name, "inputSettings": { "text": "x" } })
            ),
            (
                400,
                "this input's settings can't be changed remotely".to_string()
            ),
            "{name}"
        );
    }
}

#[test]
fn input_mute() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetInputMute", json!({ "inputName": "Mic/Aux" })),
        json!({ "inputMuted": true })
    );
    assert_eq!(
        ok(
            &h,
            "SetInputMute",
            json!({ "inputName": "Mic/Aux", "inputMuted": false })
        ),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetInputMute", json!({ "inputName": "Mic/Aux" })),
        json!({ "inputMuted": false })
    );
    assert_eq!(
        ok(&h, "ToggleInputMute", json!({ "inputName": "Mic/Aux" })),
        json!({ "inputMuted": true })
    );
    assert_eq!(
        ok(&h, "ToggleInputMute", json!({ "inputName": "Mic/Aux" })),
        json!({ "inputMuted": false })
    );
    // Any mixer channel works, not only the two that GetInputList shows.
    assert_eq!(
        ok(&h, "GetInputMute", json!({ "inputName": "Game" })),
        json!({ "inputMuted": false })
    );
    assert_eq!(
        h.log(),
        [
            "set_input_muted(Mic/Aux,false)",
            "set_input_muted(Mic/Aux,true)",
            "set_input_muted(Mic/Aux,false)"
        ]
    );
}

#[test]
fn input_volume() {
    let h = Fake::new();
    let r = ok(
        &h,
        "GetInputVolume",
        json!({ "inputName": "Desktop Audio" }),
    );
    assert_eq!(r["inputVolumeMul"], json!(1.0));
    near(&r["inputVolumeDb"], 0.0);
    let r = ok(&h, "GetInputVolume", json!({ "inputName": "Mic/Aux" }));
    assert_eq!(r["inputVolumeMul"], json!(0.5));
    near(&r["inputVolumeDb"], -6.020599913279624);
    assert_eq!(
        ok(
            &h,
            "SetInputVolume",
            json!({ "inputName": "Mic/Aux", "inputVolumeMul": 0.25 })
        ),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetInputVolume", json!({ "inputName": "Mic/Aux" }))["inputVolumeMul"],
        json!(0.25)
    );
    assert_eq!(
        ok(
            &h,
            "SetInputVolume",
            json!({ "inputName": "Mic/Aux", "inputVolumeDb": -20 })
        ),
        Value::Null
    );
    near(
        &ok(&h, "GetInputVolume", json!({ "inputName": "Mic/Aux" }))["inputVolumeMul"],
        0.1,
    );
    // Mul wins when both are sent.
    ok(
        &h,
        "SetInputVolume",
        json!({ "inputName": "Mic/Aux", "inputVolumeMul": 0.75, "inputVolumeDb": -60 }),
    );
    assert_eq!(
        ok(&h, "GetInputVolume", json!({ "inputName": "Mic/Aux" }))["inputVolumeMul"],
        json!(0.75)
    );
    // The engine clamp (fake: 0..2) is silent: the request still succeeds.
    assert_eq!(
        ok(
            &h,
            "SetInputVolume",
            json!({ "inputName": "Mic/Aux", "inputVolumeMul": 20 })
        ),
        Value::Null
    );
    assert_eq!(
        ok(&h, "GetInputVolume", json!({ "inputName": "Mic/Aux" }))["inputVolumeMul"],
        json!(2.0)
    );
    assert_eq!(
        ok(
            &h,
            "SetInputVolume",
            json!({ "inputName": "Mic/Aux", "inputVolumeMul": -3 })
        ),
        Value::Null
    );
    let r = ok(&h, "GetInputVolume", json!({ "inputName": "Mic/Aux" }));
    assert_eq!(
        (r["inputVolumeMul"].clone(), r["inputVolumeDb"].clone()),
        (json!(0.0), json!(-100.0))
    );
}

#[test]
fn volume_reply_is_sane_for_a_host_that_reports_nonsense() {
    for bad in [f64::NAN, f64::INFINITY, -1.0, f64::NEG_INFINITY] {
        let h = Fake::with(|s| s.audio[0].volume = bad);
        let r = ok(
            &h,
            "GetInputVolume",
            json!({ "inputName": "Desktop Audio" }),
        );
        assert_eq!(
            (r["inputVolumeMul"].clone(), r["inputVolumeDb"].clone()),
            (json!(0.0), json!(-100.0)),
            "{bad}"
        );
    }
}

#[test]
fn recording() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetRecordStatus", json!({})),
        json!({ "outputActive": false, "outputPaused": false, "outputTimecode": "00:00:00.000", "outputDuration": 0, "outputBytes": 0 })
    );
    assert_eq!(ok(&h, "StartRecord", json!({})), Value::Null);
    h.st.borrow_mut().outputs.recording.elapsed_ms = 3_725_999;
    assert_eq!(
        ok(&h, "GetRecordStatus", json!({})),
        json!({ "outputActive": true, "outputPaused": false, "outputTimecode": "01:02:05.000", "outputDuration": 3_725_999, "outputBytes": 0 })
    );
    assert_eq!(
        ok(&h, "StopRecord", json!({})),
        json!({ "outputPath": "C:/rec/new.mkv" })
    );
    assert_eq!(
        ok(&h, "ToggleRecord", json!({})),
        json!({ "outputActive": true })
    );
    assert_eq!(
        ok(&h, "ToggleRecord", json!({})),
        json!({ "outputActive": false })
    );
    assert_eq!(
        h.log(),
        [
            "set_recording(true)",
            "set_recording(false)",
            "set_recording(true)",
            "set_recording(false)"
        ]
    );
}

#[test]
fn stop_record_reports_null_when_no_file_is_known() {
    let h = Fake::with(|s| {
        s.outputs.recording.active = true;
        s.outputs.recording.path = None;
    });
    assert_eq!(
        ok(&h, "StopRecord", json!({})),
        json!({ "outputPath": null })
    );
}

#[test]
fn streaming() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetStreamStatus", json!({})),
        json!({ "outputActive": false, "outputReconnecting": false, "outputTimecode": "00:00:00.000", "outputDuration": 0,
                "outputSkippedFrames": 0, "outputTotalFrames": 0, "outputBytes": 0, "outputCongestion": 0.0 })
    );
    assert_eq!(ok(&h, "StartStream", json!({})), Value::Null);
    {
        let mut s = h.st.borrow_mut();
        s.outputs.streaming.elapsed_ms = 61_000;
        s.outputs.streaming.reconnecting = true;
        s.outputs.streaming.frames_skipped = 4;
        s.outputs.streaming.frames_written = 1800;
    }
    assert_eq!(
        ok(&h, "GetStreamStatus", json!({})),
        json!({ "outputActive": true, "outputReconnecting": true, "outputTimecode": "00:01:01.000", "outputDuration": 61_000,
                "outputSkippedFrames": 4, "outputTotalFrames": 1800, "outputBytes": 0, "outputCongestion": 0.0 })
    );
    assert_eq!(ok(&h, "StopStream", json!({})), Value::Null);
    assert_eq!(
        ok(&h, "ToggleStream", json!({})),
        json!({ "outputActive": true })
    );
    assert_eq!(
        ok(&h, "ToggleStream", json!({})),
        json!({ "outputActive": false })
    );
    assert_eq!(
        h.log(),
        [
            "set_streaming(true)",
            "set_streaming(false)",
            "set_streaming(true)",
            "set_streaming(false)"
        ]
    );
}

#[test]
fn replay_buffer() {
    let h = Fake::new();
    assert_eq!(
        ok(&h, "GetReplayBufferStatus", json!({})),
        json!({ "outputActive": false })
    );
    assert_eq!(ok(&h, "StartReplayBuffer", json!({})), Value::Null);
    assert_eq!(
        ok(&h, "GetReplayBufferStatus", json!({})),
        json!({ "outputActive": true })
    );
    assert_eq!(ok(&h, "SaveReplayBuffer", json!({})), Value::Null);
    assert_eq!(ok(&h, "StopReplayBuffer", json!({})), Value::Null);
    assert_eq!(
        ok(&h, "ToggleReplayBuffer", json!({})),
        json!({ "outputActive": true })
    );
    assert_eq!(
        ok(&h, "ToggleReplayBuffer", json!({})),
        json!({ "outputActive": false })
    );
    assert_eq!(
        h.log(),
        [
            "set_replay_buffer(true)",
            "save_replay",
            "set_replay_buffer(false)",
            "set_replay_buffer(true)",
            "set_replay_buffer(false)"
        ]
    );
}

#[test]
fn a_start_that_has_not_finished_still_answers_success_and_toggle_predicts() {
    // The egui shell starts outputs on a helper thread and replies at once. The reply is the
    // request being accepted, not the output running; Toggle's `outputActive` is a prediction.
    let h = Fake::with(|s| s.async_start = true);
    assert_eq!(ok(&h, "StartRecord", json!({})), Value::Null);
    assert_eq!(ok(&h, "GetRecordStatus", json!({}))["outputActive"], false);
    assert_eq!(
        ok(&h, "ToggleStream", json!({})),
        json!({ "outputActive": true })
    );
    assert_eq!(ok(&h, "GetStreamStatus", json!({}))["outputActive"], false);
}

#[test]
fn broadcast_custom_event() {
    let h = Fake::new();
    assert_eq!(
        ok(
            &h,
            "BroadcastCustomEvent",
            json!({ "eventData": { "a": 1 } })
        ),
        Value::Null
    );
    assert_eq!(ok(&h, "BroadcastCustomEvent", json!({})), Value::Null);
    assert_eq!(h.st.borrow().custom, [json!({ "a": 1 }), Value::Null]);
}

// ---- error paths ------------------------------------------------------------------------------

#[test]
fn bad_scene_name_is_a_600_and_a_missing_one_a_300() {
    let h = Fake::new();
    for rt in ["SetCurrentProgramScene", "GetSceneItemList"] {
        assert_eq!(
            err(&h, rt, json!({ "sceneName": "Nope" })),
            (600, "scene not found".to_string()),
            "{rt}"
        );
        assert_eq!(
            err(&h, rt, json!({})),
            (300, "missing field `sceneName`".to_string()),
            "{rt}"
        );
        assert_eq!(err(&h, rt, json!({ "sceneName": 5 })).0, 300, "{rt}");
        assert_eq!(err(&h, rt, json!({ "sceneName": null })).0, 300, "{rt}");
    }
    assert_eq!(
        err(
            &h,
            "GetSceneItemId",
            json!({ "sceneName": "Nope", "sourceName": "Cam" })
        )
        .0,
        600
    );
    assert_eq!(
        err(&h, "GetSceneItemId", json!({ "sceneName": "Main" })),
        (300, "missing field `sourceName`".to_string())
    );
    assert_eq!(
        err(
            &h,
            "GetSceneItemId",
            json!({ "sceneName": "Main", "sourceName": "Nope" })
        ),
        (600, "source not found".to_string())
    );
    assert_eq!(
        err(&h, "GetSceneItemEnabled", json!({ "sceneName": "Main" })),
        (300, "missing field `sceneItemId`".to_string())
    );
    for id in [json!(-1), json!(1.5), json!("1"), json!(null)] {
        assert_eq!(
            err(
                &h,
                "GetSceneItemEnabled",
                json!({ "sceneName": "Main", "sceneItemId": id })
            )
            .0,
            300
        );
    }
    assert_eq!(
        err(
            &h,
            "GetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 99 })
        ),
        (600, "scene item not found".to_string())
    );
    // An item of another scene is not found here.
    assert_eq!(
        code(
            &h,
            "GetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 4 })
        ),
        600
    );
    assert_eq!(
        err(
            &h,
            "SetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 1 })
        ),
        (300, "missing field `sceneItemEnabled`".to_string())
    );
    assert_eq!(
        code(
            &h,
            "SetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 1, "sceneItemEnabled": "yes" })
        ),
        300
    );
    assert!(
        h.log().is_empty(),
        "no host action for a rejected request: {:?}",
        h.log()
    );
}

#[test]
fn bad_preview_and_studio_requests() {
    let h = Fake::with(|s| s.studio.enabled = true);
    assert_eq!(
        code(&h, "SetCurrentPreviewScene", json!({ "sceneName": "Nope" })),
        600
    );
    assert_eq!(code(&h, "SetCurrentPreviewScene", json!({})), 300);
    assert_eq!(
        err(&h, "SetStudioModeEnabled", json!({})),
        (300, "missing field `studioModeEnabled`".to_string())
    );
    assert_eq!(
        code(
            &h,
            "SetStudioModeEnabled",
            json!({ "studioModeEnabled": 1 })
        ),
        300
    );
    assert!(h.log().is_empty());
}

#[test]
fn missing_input_is_a_600_and_beats_a_missing_field() {
    let h = Fake::new();
    for rt in [
        "GetInputMute",
        "SetInputMute",
        "ToggleInputMute",
        "GetInputVolume",
        "SetInputVolume",
    ] {
        assert_eq!(
            err(&h, rt, json!({ "inputName": "Nope" })),
            (600, "audio input not found".to_string()),
            "{rt}"
        );
        assert_eq!(
            err(&h, rt, json!({})),
            (300, "missing field `inputName`".to_string()),
            "{rt}"
        );
        assert_eq!(code(&h, rt, json!({ "inputName": 7 })), 300, "{rt}");
    }
    // A scene item that is not a mixer channel is not an audio input.
    assert_eq!(code(&h, "GetInputMute", json!({ "inputName": "Cam" })), 600);
    for rt in ["GetInputSettings", "SetInputSettings"] {
        assert_eq!(
            err(&h, rt, json!({ "inputName": "Nope" })),
            (600, "input not found".to_string()),
            "{rt}"
        );
        assert_eq!(
            err(&h, rt, json!({})),
            (300, "missing field `inputName`".to_string()),
            "{rt}"
        );
    }
    // The mixer channels are not scene items.
    assert_eq!(
        code(
            &h,
            "GetInputSettings",
            json!({ "inputName": "Desktop Audio" })
        ),
        600
    );
    // Lookup comes before field validation, as in the egui adapter.
    assert_eq!(
        code(&h, "SetInputMute", json!({ "inputName": "Nope" })),
        600
    );
    assert_eq!(
        code(&h, "SetInputMute", json!({ "inputName": "Mic/Aux" })),
        300
    );
    assert!(h.log().is_empty());
}

#[test]
fn invalid_volume_data() {
    let h = Fake::new();
    let name = json!("Mic/Aux");
    // Nothing usable: the egui adapter says the Mul field is missing (300), also for a wrong type.
    assert_eq!(
        err(&h, "SetInputVolume", json!({ "inputName": name })),
        (300, "missing field `inputVolumeMul`".to_string())
    );
    for bad in [
        json!("loud"),
        json!(null),
        json!(true),
        json!([1]),
        json!({}),
    ] {
        assert_eq!(
            code(
                &h,
                "SetInputVolume",
                json!({ "inputName": name, "inputVolumeMul": bad })
            ),
            300,
            "{bad}"
        );
        assert_eq!(
            code(
                &h,
                "SetInputVolume",
                json!({ "inputName": name, "inputVolumeDb": bad })
            ),
            300,
            "{bad}"
        );
    }
    // A wrong-typed Mul falls through to a good Db, as it does there.
    assert_eq!(
        ok(
            &h,
            "SetInputVolume",
            json!({ "inputName": name, "inputVolumeMul": "x", "inputVolumeDb": 0 })
        ),
        Value::Null
    );
    // The one hardening: a value that is not a finite multiplier once converted.
    assert_eq!(
        code(
            &h,
            "SetInputVolume",
            json!({ "inputName": name, "inputVolumeDb": 1e308 })
        ),
        400
    );
    assert_eq!(h.log(), ["set_input_volume(Mic/Aux,1)"]);
}

#[test]
fn start_when_running_is_a_500_and_stop_when_idle_a_501() {
    let cases = [
        ("Record", "already recording", "not recording"),
        ("Stream", "already streaming", "not streaming"),
        (
            "ReplayBuffer",
            "replay buffer already running",
            "replay buffer not running",
        ),
    ];
    for (what, running, idle) in cases {
        let h = Fake::new();
        assert_eq!(
            err(&h, &format!("Stop{what}"), json!({})),
            (501, idle.to_string()),
            "{what}"
        );
        ok(&h, &format!("Start{what}"), json!({}));
        assert_eq!(
            err(&h, &format!("Start{what}"), json!({})),
            (500, running.to_string()),
            "{what}"
        );
        ok(&h, &format!("Stop{what}"), json!({}));
        assert_eq!(
            h.log().len(),
            2,
            "rejected requests must not reach the host: {what}"
        );
    }
}

#[test]
fn save_replay_failure_is_a_501_with_the_hosts_message() {
    let h = Fake::with(|s| s.save_error = Some(HostError::new("replay buffer isn't running")));
    assert_eq!(
        err(&h, "SaveReplayBuffer", json!({})),
        (501, "replay buffer isn't running".to_string())
    );
    // Whatever code the host gave, the egui adapter says 501.
    let h = Fake::with(|s| s.save_error = Some(HostError::with_code(702, "disk full")));
    assert_eq!(
        err(&h, "SaveReplayBuffer", json!({})),
        (501, "disk full".to_string())
    );
}

#[test]
fn host_failures_become_their_status_and_codes_out_of_range_become_205() {
    let h = Fake::with(|s| s.action_error = Some(HostError::with_code(701, "engine said no")));
    assert_eq!(
        err(&h, "SetCurrentProgramScene", json!({ "sceneName": "BRB" })),
        (701, "engine said no".to_string())
    );
    for bad in [0u16, 100, 1000, 65535] {
        let h = Fake::with(|s| s.action_error = Some(HostError::with_code(bad, "x")));
        assert_eq!(code(&h, "StartStream", json!({})), 205, "{bad}");
    }
    let h = Fake::with(|s| s.action_error = Some(HostError::new("boom")));
    for (rt, d) in [
        ("SetCurrentProgramScene", json!({ "sceneName": "BRB" })),
        ("SetStudioModeEnabled", json!({ "studioModeEnabled": true })),
        (
            "SetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 1, "sceneItemEnabled": false }),
        ),
        (
            "SetInputSettings",
            json!({ "inputName": "Title", "inputSettings": { "text": "x" } }),
        ),
        (
            "SetInputMute",
            json!({ "inputName": "Mic/Aux", "inputMuted": false }),
        ),
        ("ToggleInputMute", json!({ "inputName": "Mic/Aux" })),
        (
            "SetInputVolume",
            json!({ "inputName": "Mic/Aux", "inputVolumeMul": 1 }),
        ),
        ("StartRecord", json!({})),
        ("StartStream", json!({})),
        ("StartReplayBuffer", json!({})),
        ("BroadcastCustomEvent", json!({})),
    ] {
        assert_eq!(err(&h, rt, d), (205, "boom".to_string()), "{rt}");
    }
}

#[test]
fn long_comments_are_cut_to_what_the_ffi_accepts() {
    let h = Fake::with(|s| s.save_error = Some(HostError::new("é".repeat(5000))));
    let (c, m) = err(&h, "SaveReplayBuffer", json!({}));
    assert_eq!(c, 501);
    assert_eq!(m.chars().count(), 1024);
    assert!(m.ends_with('…'));
    // A request type that is huge: the echo is cut too.
    let (c, m) = err(&h, &"x".repeat(100_000), json!({}));
    assert_eq!(c, 204);
    assert_eq!(m.chars().count(), 1024);
}

#[test]
fn a_panicking_host_is_answered_not_propagated() {
    let h = Fake::with(|s| s.panic = true);
    for (rt, d) in [
        ("GetStats", json!({})),
        ("GetSceneList", json!({})),
        ("StartRecord", json!({})),
        ("SetCurrentProgramScene", json!({ "sceneName": "x" })),
    ] {
        assert_eq!(code(&h, rt, d), 205, "{rt}");
    }
    // The host is still usable afterwards.
    h.st.borrow_mut().panic = false;
    ok(&h, "GetStats", json!({}));
}

#[test]
fn an_empty_collection_does_not_panic() {
    let h = Fake::with(|s| {
        s.scenes.clear();
        s.program = None;
    });
    assert_eq!(
        ok(&h, "GetSceneList", json!({})),
        json!({ "currentProgramSceneName": null, "currentPreviewSceneName": null, "currentPreviewSceneIndex": null, "scenes": [] })
    );
    assert_eq!(code(&h, "GetCurrentProgramScene", json!({})), 600);
    assert_eq!(
        code(&h, "SetCurrentProgramScene", json!({ "sceneName": "Main" })),
        600
    );
    assert_eq!(
        ok(&h, "GetInputList", json!({}))["inputs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

// ---- odd JSON ---------------------------------------------------------------------------------

fn valid_reply(rt: &str, r: &Reply) {
    if let Err((c, m)) = r {
        assert!((101..=999).contains(c), "{rt}: code {c}");
        assert!(m.chars().count() <= 1024, "{rt}: comment too long");
    }
}

#[test]
fn odd_request_data_never_panics_and_replies_are_valid_for_the_ffi() {
    let odd = [
        Value::Null,
        json!(true),
        json!(0),
        json!(-1),
        json!(1.5),
        json!(u64::MAX),
        json!(1e308),
        json!("x"),
        json!(""),
        json!("é\u{0}😀"),
        json!([]),
        json!([1, "a", null]),
        json!({}),
        json!({ "sceneName": null, "inputName": [], "sceneItemId": {}, "sourceName": 1 }),
        json!({ "sceneName": "Main", "sceneItemId": 1e300, "sceneItemEnabled": [] }),
        json!({ "inputName": "Mic/Aux", "inputVolumeMul": 1e308, "inputVolumeDb": -1e308, "inputMuted": "no" }),
        json!({ "inputName": "Title", "inputSettings": [[[[]]]] }),
        json!({ "inputName": "Alert", "inputSettings": { "url": 1, "css": null } }),
        json!({ "eventData": "string" }),
        json!({ "studioModeEnabled": null }),
    ];
    let types: Vec<String> = REQUESTS
        .iter()
        .map(|s| s.to_string())
        .chain(["".into(), "Nope".into(), "\u{0}".into()])
        .collect();
    for rt in &types {
        for d in &odd {
            let h = Fake::new();
            let r = dispatch(rt, d, &h);
            valid_reply(rt, &r);
        }
    }
}

#[test]
fn random_request_data_never_panics() {
    // A small deterministic generator: objects drawing keys from the real field names and values
    // of every JSON type, against every request type, on hosts in a few states.
    let mut x: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let keys = [
        "sceneName",
        "sourceName",
        "sceneItemId",
        "sceneItemEnabled",
        "inputName",
        "inputSettings",
        "inputMuted",
        "inputVolumeMul",
        "inputVolumeDb",
        "studioModeEnabled",
        "eventData",
        "text",
        "url",
        "css",
        "file",
        "local_file",
        "input",
        "looping",
    ];
    let names = [
        "Main",
        "BRB",
        "Cam",
        "Alert",
        "Title",
        "Clip",
        "Logo",
        "Mic/Aux",
        "Desktop Audio",
        "Nope",
    ];
    for i in 0..20_000u32 {
        let rt = REQUESTS[(next() % REQUESTS.len() as u64) as usize];
        let mut o = serde_json::Map::new();
        for _ in 0..(next() % 5) {
            let k = keys[(next() % keys.len() as u64) as usize];
            let v = match next() % 9 {
                0 => Value::Null,
                1 => json!(next() % 2 == 0),
                2 => json!(next() % 10),
                3 => json!(-((next() % 100) as i64)),
                4 => json!((next() % 1000) as f64 / 7.0),
                5 | 6 => json!(names[(next() % names.len() as u64) as usize]),
                7 => json!({ "text": "t", "url": "u", "file": "f", "looping": true, "input": "i" }),
                _ => json!([1, 2]),
            };
            o.insert(k.to_string(), v);
        }
        let h = Fake::with(|s| {
            s.studio.enabled = i % 3 == 0;
            s.outputs.recording.active = i % 5 == 0;
            s.outputs.streaming.active = i % 7 == 0;
        });
        let r = dispatch(rt, &Value::Object(o), &h);
        valid_reply(rt, &r);
    }
}

// ---- units ------------------------------------------------------------------------------------

#[test]
fn volume_unit_conversion_and_its_boundaries() {
    near(&json!(mul_to_db(1.0)), 0.0);
    near(&json!(mul_to_db(0.5)), -6.020599913279624);
    near(&json!(mul_to_db(2.0)), 6.020599913279624);
    near(&json!(mul_to_db(0.1)), -20.0);
    near(&json!(mul_to_db(10.0)), 20.0);
    assert_eq!(mul_to_db(0.0), SILENCE_DB);
    assert_eq!(mul_to_db(-0.0), SILENCE_DB);
    assert_eq!(mul_to_db(-1.0), SILENCE_DB);
    assert_eq!(mul_to_db(f64::NAN), SILENCE_DB);
    assert_eq!(mul_to_db(f64::INFINITY), SILENCE_DB);
    near(
        &json!(mul_to_db(f64::MIN_POSITIVE)),
        20.0 * f64::MIN_POSITIVE.log10(),
    ); // no floor above silence
    near(&json!(db_to_mul(0.0)), 1.0);
    near(&json!(db_to_mul(-20.0)), 0.1);
    near(&json!(db_to_mul(20.0)), 10.0);
    near(&json!(db_to_mul(-6.020599913279624)), 0.5);
    near(&json!(db_to_mul(-100.0)), 1e-5); // not zero: matches the egui adapter
    assert_eq!(db_to_mul(f64::NEG_INFINITY), 0.0);
    assert!(db_to_mul(f64::INFINITY).is_infinite());
    // Round trip across the useful range.
    for i in -1000..=260 {
        let db = i as f64 / 10.0;
        near(&json!(mul_to_db(db_to_mul(db))), db);
    }
}

// ---- events -----------------------------------------------------------------------------------

fn all_events() -> Vec<events::Event> {
    vec![
        events::current_program_scene_changed("BRB"),
        events::current_preview_scene_changed("Main"),
        events::record_state_changed(OutputState::Started, Some("C:/r.mkv")),
        events::stream_state_changed(OutputState::Stopped),
        events::replay_buffer_state_changed(OutputState::Started),
        events::replay_buffer_saved("C:/replay.mkv"),
        events::virtualcam_state_changed(OutputState::Started),
        events::input_mute_state_changed("Mic/Aux", true),
        events::input_volume_changed("Mic/Aux", 0.5),
        events::studio_mode_state_changed(true),
        events::custom_event(&json!({ "a": 1 })),
    ]
}

#[test]
fn event_shapes() {
    let e = events::current_program_scene_changed("BRB");
    assert_eq!(
        e.to_json(),
        json!({ "eventType": "CurrentProgramSceneChanged", "eventIntent": 4, "eventData": { "sceneName": "BRB" } })
    );
    let e = events::current_preview_scene_changed("Main");
    assert_eq!(
        e.to_json(),
        json!({ "eventType": "CurrentPreviewSceneChanged", "eventIntent": 4, "eventData": { "sceneName": "Main" } })
    );
    assert_eq!(
        events::current_preview_scene_changed("Main").intent,
        intent::SCENES,
        "OBS files the preview-scene event under Scenes, not SceneItems"
    );
    let e = events::record_state_changed(OutputState::Started, Some("C:/r.mkv"));
    assert_eq!(
        e.to_json(),
        json!({ "eventType": "RecordStateChanged", "eventIntent": 64, "eventData": { "outputActive": true, "outputState": "OBS_WEBSOCKET_OUTPUT_STARTED", "outputPath": "C:/r.mkv" } })
    );
    let e = events::record_state_changed(OutputState::Stopped, None);
    assert_eq!(
        e.data,
        json!({ "outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_STOPPED", "outputPath": null })
    );
    assert_eq!(
        events::stream_state_changed(OutputState::Started).to_json(),
        json!({ "eventType": "StreamStateChanged", "eventIntent": 64, "eventData": { "outputActive": true, "outputState": "OBS_WEBSOCKET_OUTPUT_STARTED" } })
    );
    assert_eq!(
        events::stream_state_changed(OutputState::Reconnecting).data,
        json!({ "outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_RECONNECTING" })
    );
    assert_eq!(
        events::stream_state_changed(OutputState::Reconnected).data,
        json!({ "outputActive": true, "outputState": "OBS_WEBSOCKET_OUTPUT_RECONNECTED" })
    );
    assert_eq!(
        events::replay_buffer_state_changed(OutputState::Stopping).to_json(),
        json!({ "eventType": "ReplayBufferStateChanged", "eventIntent": 64, "eventData": { "outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_STOPPING" } })
    );
    assert_eq!(
        events::replay_buffer_saved("C:/x.mkv").to_json(),
        json!({ "eventType": "ReplayBufferSaved", "eventIntent": 64, "eventData": { "savedReplayPath": "C:/x.mkv" } })
    );
    assert_eq!(
        events::virtualcam_state_changed(OutputState::Starting).to_json(),
        json!({ "eventType": "VirtualcamStateChanged", "eventIntent": 64, "eventData": { "outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_STARTING" } })
    );
    assert_eq!(
        events::input_mute_state_changed("Mic/Aux", true).to_json(),
        json!({ "eventType": "InputMuteStateChanged", "eventIntent": 8, "eventData": { "inputName": "Mic/Aux", "inputMuted": true } })
    );
    let e = events::input_volume_changed("Mic/Aux", 0.5);
    assert_eq!((e.event_type, e.intent), ("InputVolumeChanged", 8));
    assert_eq!(e.data["inputName"], "Mic/Aux");
    assert_eq!(e.data["inputVolumeMul"], json!(0.5));
    near(&e.data["inputVolumeDb"], -6.020599913279624);
    assert_eq!(
        events::input_volume_changed("x", f64::NAN).data,
        json!({ "inputName": "x", "inputVolumeMul": 0.0, "inputVolumeDb": -100.0 })
    );
    assert_eq!(
        events::studio_mode_state_changed(true).to_json(),
        json!({ "eventType": "StudioModeStateChanged", "eventIntent": 1024, "eventData": { "studioModeEnabled": true } })
    );
    assert_eq!(
        events::custom_event(&json!({ "a": 1 })).to_json(),
        json!({ "eventType": "CustomEvent", "eventIntent": 1, "eventData": { "a": 1 } })
    );
    assert_eq!(events::custom_event(&Value::Null).data, Value::Null);
    assert_eq!(
        events::custom_event(&json!({ "a": 1 })).data_json(),
        r#"{"a":1}"#
    );
}

#[test]
fn every_event_has_exactly_one_known_intent_bit_and_an_object_payload() {
    let known = [
        intent::GENERAL,
        intent::SCENES,
        intent::INPUTS,
        intent::OUTPUTS,
        intent::UI,
        intent::TRANSITIONS,
        intent::SCENE_ITEMS,
    ];
    for e in all_events() {
        assert_eq!(e.intent.count_ones(), 1, "{}", e.event_type);
        assert!(known.contains(&e.intent), "{}", e.event_type);
        assert_eq!(e.intent & intent::ALL, e.intent, "{}", e.event_type);
        assert!(e.data.is_object(), "{}", e.event_type);
        assert!((1..=128).contains(&e.event_type.len()));
        assert!(e.data_json().len() <= 64 * 1024);
    }
    // The documented table.
    let table: Vec<_> = all_events()
        .iter()
        .map(|e| (e.event_type, e.intent))
        .collect();
    assert_eq!(
        table,
        [
            ("CurrentProgramSceneChanged", 4),
            ("CurrentPreviewSceneChanged", 4),
            ("RecordStateChanged", 64),
            ("StreamStateChanged", 64),
            ("ReplayBufferStateChanged", 64),
            ("ReplayBufferSaved", 64),
            ("VirtualcamStateChanged", 64),
            ("InputMuteStateChanged", 8),
            ("InputVolumeChanged", 8),
            ("StudioModeStateChanged", 1024),
            ("CustomEvent", 1),
        ]
    );
}

fn snap() -> Snapshot {
    Snapshot {
        program: Some("Main".into()),
        ..Snapshot::default()
    }
}

#[test]
fn tracker_emits_the_preview_scene_once_per_change_but_not_on_the_baseline() {
    let mut t = Tracker::new();
    // Studio on, with a preview scene already: the baseline emits nothing, exactly as the program
    // event's baseline does.
    let mut s = snap();
    s.studio = true;
    s.preview = Some("Main".into());
    assert!(
        t.observe(s.clone()).is_empty(),
        "the first look only records"
    );
    assert!(t.observe(s.clone()).is_empty());
    s.preview = Some("BRB".into());
    assert_eq!(
        t.observe(s.clone()),
        [events::current_preview_scene_changed("BRB")]
    );
    assert!(t.observe(s.clone()).is_empty(), "one event per change");
    // A program change is not a preview change (the preview stays where it was).
    s.program = Some("BRB".into());
    assert_eq!(
        t.observe(s.clone()),
        [events::current_program_scene_changed("BRB")]
    );
    // Turning studio mode off takes the preview away: there is no scene to name, so only the
    // studio-mode event fires.
    s.studio = false;
    s.preview = None;
    assert_eq!(
        t.observe(s.clone()),
        [events::studio_mode_state_changed(false)]
    );
    assert!(t.observe(s).is_empty());
}

#[test]
fn tracker_emits_nothing_first_then_one_event_per_change() {
    let mut t = Tracker::new();
    assert!(t.observe(snap()).is_empty(), "the first look only records");
    assert!(t.observe(snap()).is_empty());
    let mut s = snap();
    s.program = Some("BRB".into());
    assert_eq!(
        t.observe(s.clone()),
        [events::current_program_scene_changed("BRB")]
    );
    assert!(t.observe(s.clone()).is_empty());
    s.recording = true;
    s.record_path = Some("C:/r.mkv".into());
    assert_eq!(
        t.observe(s.clone()),
        [events::record_state_changed(
            OutputState::Started,
            Some("C:/r.mkv")
        )]
    );
    s.recording = false;
    assert_eq!(
        t.observe(s.clone()),
        [events::record_state_changed(
            OutputState::Stopped,
            Some("C:/r.mkv")
        )]
    );
    s.streaming = true;
    assert_eq!(
        t.observe(s.clone()),
        [events::stream_state_changed(OutputState::Started)]
    );
    s.streaming = false;
    assert_eq!(
        t.observe(s.clone()),
        [events::stream_state_changed(OutputState::Stopped)]
    );
    s.replay = true;
    assert_eq!(
        t.observe(s.clone()),
        [events::replay_buffer_state_changed(OutputState::Started)]
    );
    s.vcam = true;
    assert_eq!(
        t.observe(s.clone()),
        [events::virtualcam_state_changed(OutputState::Started)]
    );
    s.studio = true;
    assert_eq!(
        t.observe(s.clone()),
        [events::studio_mode_state_changed(true)]
    );
    // A path change alone is not an event.
    s.record_path = Some("C:/other.mkv".into());
    assert!(t.observe(s).is_empty());
}

#[test]
fn tracker_orders_simultaneous_changes_and_can_be_reset() {
    let mut t = Tracker::new();
    t.observe(snap());
    let now = Snapshot {
        program: Some("BRB".into()),
        preview: Some("Main".into()),
        recording: true,
        streaming: true,
        replay: true,
        vcam: true,
        studio: true,
        record_path: None,
    };
    let names: Vec<_> = t
        .observe(now.clone())
        .iter()
        .map(|e| e.event_type)
        .collect();
    assert_eq!(
        names,
        [
            "CurrentProgramSceneChanged",
            "CurrentPreviewSceneChanged",
            "RecordStateChanged",
            "StreamStateChanged",
            "ReplayBufferStateChanged",
            "VirtualcamStateChanged",
            "StudioModeStateChanged"
        ]
    );
    t.reset();
    assert!(t.observe(snap()).is_empty());
    // An empty collection (no program scene) reports no scene event.
    let mut t = Tracker::new();
    t.observe(snap());
    assert!(t.observe(Snapshot::default()).is_empty());
}

#[test]
fn tracker_reads_a_host() {
    let h = Fake::new();
    let mut t = Tracker::new();
    assert!(t.observe_host(&h).is_empty());
    ok(&h, "SetCurrentProgramScene", json!({ "sceneName": "BRB" }));
    ok(&h, "StartRecord", json!({}));
    ok(&h, "StartStream", json!({}));
    ok(&h, "StartReplayBuffer", json!({}));
    ok(
        &h,
        "SetStudioModeEnabled",
        json!({ "studioModeEnabled": true }),
    );
    let got: Vec<_> = t
        .observe_host(&h)
        .into_iter()
        .map(|e| e.to_json())
        .collect();
    assert_eq!(got[0]["eventData"], json!({ "sceneName": "BRB" }));
    // Turning studio mode on starts the preview at the program scene, so both scene events fire.
    assert_eq!(got[1]["eventType"], "CurrentPreviewSceneChanged");
    assert_eq!(got[1]["eventData"], json!({ "sceneName": "BRB" }));
    assert_eq!(got[2]["eventData"]["outputPath"], "C:/rec/new.mkv");
    assert_eq!(got.len(), 6);
}

// ---- the JSON host: the shape a C callback table reduces to ---------------------------------------

/// What the Qt side implements: one function from (op, args) to a result. Here it is written over
/// the fake host, which also proves the op names and argument shapes in the README.
fn serve(h: &Fake, op: &str, a: Value) -> Result<Value, HostError> {
    let s = |k: &str| a[k].as_str().unwrap_or_default().to_string();
    let b = |k: &str| a[k].as_bool().unwrap_or_default();
    let done = |r: HostResult| r.map(|_| Value::Null);
    match op {
        "app_version" => Ok(json!(h.app_version())),
        "stats" => Ok(
            json!({ "fps": h.stats().fps, "render_ms": h.stats().render_ms, "lagged_frames": h.stats().lagged_frames }),
        ),
        "scenes" => Ok(serde_json::to_value(h.scenes()).unwrap()),
        "program_scene" => Ok(json!(h.program_scene())),
        "studio" => Ok(serde_json::to_value(h.studio()).unwrap()),
        "audio_inputs" => Ok(serde_json::to_value(h.audio_inputs()).unwrap()),
        "outputs" => Ok(serde_json::to_value(h.outputs()).unwrap()),
        "set_program_scene" => done(h.set_program_scene(&s("name"))),
        "set_studio_mode" => done(h.set_studio_mode(b("enabled"))),
        "set_preview_scene" => done(h.set_preview_scene(&s("name"))),
        "transition" => done(h.transition()),
        "set_scene_item_enabled" => done(h.set_scene_item_enabled(
            &s("scene"),
            a["item_id"].as_u64().unwrap(),
            b("enabled"),
        )),
        "set_input_source" => done(h.set_input_source(
            &s("input"),
            &serde_json::from_value(a["source"].clone()).unwrap(),
        )),
        "set_input_muted" => done(h.set_input_muted(&s("input"), b("muted"))),
        "set_input_volume" => done(h.set_input_volume(&s("input"), a["mul"].as_f64().unwrap())),
        "set_recording" => done(h.set_recording(b("on"))),
        "set_streaming" => done(h.set_streaming(b("on"))),
        "set_replay_buffer" => done(h.set_replay_buffer(b("on"))),
        "save_replay" => done(h.save_replay()),
        "broadcast_custom_event" => done(h.broadcast_custom_event(&a["data"])),
        other => Err(HostError::new(format!("unknown op {other}"))),
    }
}

#[test]
fn json_host_answers_exactly_like_the_direct_host() {
    let reqs: Vec<(&str, Value)> = vec![
        ("GetVersion", json!({})),
        ("GetStats", json!({})),
        ("GetSceneList", json!({})),
        ("GetCurrentProgramScene", json!({})),
        ("SetCurrentProgramScene", json!({ "sceneName": "BRB" })),
        ("GetCurrentPreviewScene", json!({})),
        ("SetStudioModeEnabled", json!({ "studioModeEnabled": true })),
        ("SetCurrentPreviewScene", json!({ "sceneName": "BRB" })),
        ("GetCurrentPreviewScene", json!({})),
        ("TriggerStudioModeTransition", json!({})),
        ("GetStudioModeEnabled", json!({})),
        ("GetSceneItemList", json!({ "sceneName": "Main" })),
        (
            "GetSceneItemId",
            json!({ "sceneName": "Main", "sourceName": "Cam" }),
        ),
        (
            "SetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 2, "sceneItemEnabled": true }),
        ),
        (
            "GetSceneItemEnabled",
            json!({ "sceneName": "Main", "sceneItemId": 2 }),
        ),
        ("GetInputList", json!({})),
        ("GetInputSettings", json!({ "inputName": "Alert" })),
        (
            "SetInputSettings",
            json!({ "inputName": "Title", "inputSettings": { "text": "yo" } }),
        ),
        ("GetInputSettings", json!({ "inputName": "Title" })),
        (
            "SetInputMute",
            json!({ "inputName": "Mic/Aux", "inputMuted": false }),
        ),
        ("ToggleInputMute", json!({ "inputName": "Mic/Aux" })),
        ("GetInputMute", json!({ "inputName": "Mic/Aux" })),
        (
            "SetInputVolume",
            json!({ "inputName": "Mic/Aux", "inputVolumeDb": -6 }),
        ),
        ("GetInputVolume", json!({ "inputName": "Mic/Aux" })),
        ("StartRecord", json!({})),
        ("GetRecordStatus", json!({})),
        ("StopRecord", json!({})),
        ("StartStream", json!({})),
        ("GetStreamStatus", json!({})),
        ("ToggleStream", json!({})),
        ("StartReplayBuffer", json!({})),
        ("GetReplayBufferStatus", json!({})),
        ("SaveReplayBuffer", json!({})),
        ("StopReplayBuffer", json!({})),
        ("StopReplayBuffer", json!({})),
        ("BroadcastCustomEvent", json!({ "eventData": { "k": 1 } })),
        ("Nope", json!({})),
        ("SetCurrentProgramScene", json!({ "sceneName": "Nope" })),
    ];
    let direct = Fake::new();
    let remote = Rc::new(Fake::new());
    let r2 = remote.clone();
    let jh = JsonHost::new(move |op, a| serve(&r2, op, a));
    for (rt, d) in &reqs {
        let a = dispatch(rt, d, &direct);
        let b = dispatch(rt, d, &jh);
        assert_eq!(a, b, "{rt}");
    }
    assert_eq!(direct.log(), remote.log());
}

#[test]
fn json_host_survives_a_callback_that_returns_garbage_or_fails() {
    let jh = JsonHost::new(|_, _| Ok(json!(42)));
    // Reads fall back to empty values: the request answers from nothing instead of panicking.
    assert_eq!(
        dispatch("GetSceneList", &json!({}), &jh),
        Ok(
            json!({ "currentProgramSceneName": null, "currentPreviewSceneName": null, "currentPreviewSceneIndex": null, "scenes": [] })
        )
    );
    assert_eq!(
        dispatch("GetVersion", &json!({}), &jh).unwrap()["platformDescription"],
        format!("Ferrous Studio {}", env!("CARGO_PKG_VERSION"))
    );
    let jh = JsonHost::new(|_, _| Err(HostError::with_code(701, "bridge down")));
    assert_eq!(
        dispatch("StartStream", &json!({}), &jh),
        Err((701, "bridge down".to_string()))
    );
    assert_eq!(
        dispatch("GetStats", &json!({}), &jh).unwrap()["activeFps"],
        json!(0.0)
    );
}

#[test]
fn host_data_round_trips_through_json() {
    let h = Fake::new();
    let scenes = h.scenes();
    let back: Vec<Scene> = serde_json::from_value(serde_json::to_value(&scenes).unwrap()).unwrap();
    assert_eq!(scenes, back);
    // The shape of a scene collection from the engine FFI (`scenes[].items[]`, extra keys ignored)
    // is accepted as is.
    let col = json!([{ "name": "A", "vertical": [], "items": [
        { "id": 1, "name": "i", "visible": true, "source": { "kind": "test_pattern", "width": 1, "height": 1 },
          "transform": {}, "video_filters": [], "keep_running": false } ] }]);
    let parsed: Vec<Scene> = serde_json::from_value(col).unwrap();
    assert_eq!(parsed[0].items[0].id, 1);
    assert!(!parsed[0].items[0].locked, "locked defaults to false");
}

// ---- over the real protocol layer ------------------------------------------------------------

#[test]
fn requests_reach_a_real_obs_websocket_client_with_the_documented_shapes() {
    use std::sync::Arc;
    use tungstenite::{client::IntoClientRequest, Message};

    let (tx, rx) = crossbeam_channel::unbounded::<ferrous_remote::RemoteCall>();
    // The fake host is not Send, so it lives on the responder thread, as the Qt host lives on the
    // GUI thread.
    let responder = std::thread::spawn(move || {
        let host = Fake::new();
        for c in rx {
            let _ = c.reply.send(dispatch(&c.request_type, &c.data, &host));
        }
    });
    let server = ferrous_remote::RemoteServer::start(0, None, tx, Arc::new(|| {})).unwrap();
    let mut req = format!("ws://127.0.0.1:{}", server.port())
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        "obswebsocket.json".parse().unwrap(),
    );
    let (mut ws, _) = tungstenite::connect(req).unwrap();
    let read = move |ws: &mut tungstenite::WebSocket<
        tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
    >| loop {
        if let Message::Text(t) = ws.read().unwrap() {
            return serde_json::from_str::<Value>(&t).unwrap();
        }
    };
    assert_eq!(read(&mut ws)["op"], 0);
    ws.send(Message::text(
        json!({ "op": 1, "d": { "rpcVersion": 1 } }).to_string(),
    ))
    .unwrap();
    assert_eq!(read(&mut ws)["op"], 2);

    let ask = |ws: &mut _, rt: &str, data: Value| {
        let id = format!("id-{rt}");
        tungstenite::WebSocket::send(
            ws,
            Message::text(json!({ "op": 6, "d": { "requestType": rt, "requestId": id, "requestData": data } }).to_string()),
        )
        .unwrap();
        let r = read(ws);
        assert_eq!(
            (r["op"].clone(), r["d"]["requestId"].clone()),
            (json!(7), json!(id))
        );
        r["d"].clone()
    };
    let r = ask(&mut ws, "GetSceneList", json!({}));
    assert_eq!(r["requestStatus"], json!({ "result": true, "code": 100 }));
    assert_eq!(r["responseData"]["currentProgramSceneName"], "Main");
    assert_eq!(r["responseData"]["scenes"][0]["sceneName"], "BRB");
    // A success without data has no responseData.
    let r = ask(
        &mut ws,
        "SetCurrentProgramScene",
        json!({ "sceneName": "BRB" }),
    );
    assert_eq!(r["requestStatus"]["code"], 100);
    assert!(r.get("responseData").is_none());
    assert_eq!(
        ask(&mut ws, "GetCurrentProgramScene", json!({}))["responseData"]["sceneName"],
        "BRB"
    );
    // Errors carry result false, the code and the comment.
    let r = ask(
        &mut ws,
        "SetCurrentProgramScene",
        json!({ "sceneName": "Nope" }),
    );
    assert_eq!(
        r["requestStatus"],
        json!({ "result": false, "code": 600, "comment": "scene not found" })
    );
    assert_eq!(
        ask(&mut ws, "StopRecord", json!({}))["requestStatus"]["code"],
        501
    );
    assert_eq!(
        ask(&mut ws, "StartRecord", json!({}))["requestStatus"]["code"],
        100
    );
    assert_eq!(
        ask(&mut ws, "StartRecord", json!({}))["requestStatus"]["code"],
        500
    );
    assert_eq!(
        ask(&mut ws, "Nope", json!({}))["requestStatus"]["code"],
        204
    );
    let r = ask(&mut ws, "GetInputVolume", json!({ "inputName": "Mic/Aux" }));
    assert_eq!(r["responseData"]["inputVolumeMul"], json!(0.5));
    // An event built here reaches the client with the documented intent.
    std::thread::sleep(std::time::Duration::from_millis(100));
    let e = events::stream_state_changed(OutputState::Started);
    server.emit(e.event_type, e.intent, e.data.clone());
    let got = read(&mut ws);
    assert_eq!(got["op"], 5);
    assert_eq!(got["d"], e.to_json());
    drop(ws);
    drop(server);
    responder.join().unwrap();
}
