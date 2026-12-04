use std::ffi::{c_char, CStr, CString};

use serde_json::Value;

use crate::catalog::{find, CapKind, SERVICES};
use crate::*;

// ---- helpers ---------------------------------------------------------------------------------

fn take(out: *mut c_char) -> Value {
    assert!(!out.is_null());
    // SAFETY: produced by the library under test.
    let text = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_string();
    unsafe { ferrous_stream_string_free(out) };
    serde_json::from_str(&text).unwrap()
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    let p = ferrous_stream_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn services() -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(unsafe { ferrous_stream_services_json(&mut out) }, 0);
    take(out)
}

fn validate(service: &str, server: &str, key: &str) -> Value {
    let (s, sv, k) = (c(service), c(server), c(key));
    let mut out = std::ptr::null_mut();
    let code =
        unsafe { ferrous_stream_validate_json(s.as_ptr(), sv.as_ptr(), k.as_ptr(), &mut out) };
    assert_eq!(
        code,
        0,
        "validate({service}) returned {code}: {}",
        last_error()
    );
    take(out)
}

fn build_raw(
    service: &str,
    key: &str,
    over: Option<&str>,
    (w, h, fps): (u32, u32, u32),
    quality: &str,
) -> (i32, Option<Value>) {
    let (s, k, q) = (c(service), c(key), c(quality));
    let o = over.map(c);
    let mut out = std::ptr::null_mut();
    let code = unsafe {
        ferrous_stream_build_json(
            s.as_ptr(),
            k.as_ptr(),
            o.as_ref().map_or(std::ptr::null(), |o| o.as_ptr()),
            w,
            h,
            fps,
            q.as_ptr(),
            &mut out,
        )
    };
    (code, (!out.is_null()).then(|| take(out)))
}

fn build(
    service: &str,
    key: &str,
    over: Option<&str>,
    dims: (u32, u32, u32),
    quality: &str,
) -> Value {
    let (code, v) = build_raw(service, key, over, dims, quality);
    assert_eq!(code, 0, "build({service}) failed: {}", last_error());
    v.unwrap()
}

fn ladder(w: u32, h: u32, fps: u32) -> Value {
    let mut out = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_stream_ladder_json(w, h, fps, &mut out) },
        0
    );
    take(out)
}

fn tier(l: &Value, id: &str) -> u64 {
    l["tiers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap()["bitrate_kbps"]
        .as_u64()
        .unwrap()
}

fn codes(v: &Value, list: &str) -> Vec<String> {
    v[list]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap().to_string())
        .collect()
}

/// A realistic key and server override for every service.
fn sample(id: &str) -> (&'static str, Option<&'static str>) {
    match id {
        "twitch" => ("live_123456789_AbCdEfGhIjKlMnOpQrStUvWxYz0123", None),
        "youtube" => ("abcd-efgh-ijkl-mnop-qrst", None),
        "kick" => (
            "sk_us-west-2_abcdEFGH1234ijklMNOP5678",
            Some("rtmps://fa723fc1b171.global-contribute.live-video.net:443/app"),
        ),
        "facebook" => ("FB-123456789012345-0-AbCdEfGhIjKlMnOp", None),
        "custom" => ("my-stream-key", Some("rtmp://relay.example.com/live")),
        other => panic!("no sample for {other}"),
    }
}

// ---- catalog ---------------------------------------------------------------------------------

#[test]
fn catalog_shape_and_stable_ids() {
    let doc = services();
    assert_eq!(doc["schema"], "ferrous.streamservices/1");
    let list = doc["services"].as_array().unwrap();
    let ids: Vec<&str> = list.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        ["twitch", "youtube", "kick", "tiktok", "facebook", "custom"]
    );
    for s in list {
        for (field, kind) in [
            ("id", "string"),
            ("label", "string"),
            ("protocol", "string"),
            ("ingest_host", "string"),
            ("ingest_url_template", "string"),
            ("key_hint", "string"),
            ("key_looks_like", "string"),
            ("key_max_len", "number"),
            ("max_bitrate_kbps", "number"),
            ("supports_hevc", "bool"),
            ("supports_av1", "bool"),
            ("notes", "string"),
            ("cap_kind", "string"),
        ] {
            let v = &s[field];
            let ok = match kind {
                "string" => v.is_string(),
                "number" => v.is_u64(),
                _ => v.is_boolean(),
            };
            assert!(ok, "{} has a bad {field}: {v}", s["id"]);
        }
        assert!(
            ["rtmp", "rtmps", "srt", "whip", "managed"].contains(&s["protocol"].as_str().unwrap())
        );
        assert!(!s["notes"].as_str().unwrap().is_empty());
        assert!(["documented", "advisory", "none"].contains(&s["cap_kind"].as_str().unwrap()));
    }
}

#[test]
fn catalog_protocols_and_ingests() {
    let doc = services();
    let by = |id: &str| {
        doc["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by("twitch")["protocol"], "rtmps");
    assert_eq!(by("youtube")["protocol"], "rtmps");
    assert_eq!(by("youtube")["ingest_host"], "a.rtmps.youtube.com");
    assert_eq!(by("facebook")["protocol"], "rtmps");
    assert_eq!(by("facebook")["rtmps_required"], true);
    assert_eq!(by("facebook")["max_bitrate_kbps"], 9000);
    assert_eq!(by("kick")["max_bitrate_kbps"], 8000);
    assert_eq!(by("kick")["cap_kind"], "documented");
    assert_eq!(by("kick")["needs_server"], true);
    assert_eq!(by("tiktok")["protocol"], "managed");
    assert_eq!(by("tiktok")["managed"], true);
    assert!(by("tiktok")["notes"]
        .as_str()
        .unwrap()
        .contains("must not ask for a key"));
    assert_eq!(by("custom")["cap_kind"], "none");
}

#[test]
fn caps_are_inside_the_encoder_range_and_flagged_when_not_documented() {
    for s in SERVICES {
        assert!(s.max_bitrate_kbps <= 500_000);
        if s.protocol != catalog::Protocol::Managed {
            assert!(s.max_bitrate_kbps >= 100);
        }
        // Only these two have a platform-stated maximum we can point at.
        let documented = matches!(s.id, "kick" | "facebook");
        assert_eq!(s.cap_kind == CapKind::Documented, documented, "{}", s.id);
    }
}

// ---- build -----------------------------------------------------------------------------------

#[test]
fn every_service_builds_a_valid_server_key_pair() {
    for s in SERVICES.iter().filter(|s| s.id != "tiktok") {
        let (key, over) = sample(s.id);
        let b = build(s.id, key, over, (1920, 1080, 30), "standard");
        let server = b["server"].as_str().unwrap();
        assert_eq!(b["key"], key);
        let v = validate(s.id, server, key);
        assert_eq!(v["ok"], true, "{}: {v}", s.id);
        assert!(v["errors"].as_array().unwrap().is_empty());
        assert_eq!(b["settings"]["server"], server);
        assert_eq!(b["encoder"]["keyframe_secs"], 2);
    }
}

#[test]
fn twitch_and_youtube_choose_rtmps_and_the_right_ingest() {
    let t = build(
        "twitch",
        sample("twitch").0,
        None,
        (1920, 1080, 60),
        "standard",
    );
    assert_eq!(t["protocol"], "rtmps");
    assert_eq!(
        t["server"],
        "rtmps://ingest.global-contribute.live-video.net:443/app"
    );
    let y = build(
        "youtube",
        sample("youtube").0,
        None,
        (1920, 1080, 60),
        "standard",
    );
    assert_eq!(y["protocol"], "rtmps");
    assert_eq!(y["server"], "rtmps://a.rtmps.youtube.com:443/live2");
    assert_eq!(y["settings"]["service"], "YouTube (RTMPS)");
    // An explicit plain-RTMP override is honoured, with a gentle warning.
    let y2 = build(
        "youtube",
        sample("youtube").0,
        Some("rtmp://a.rtmp.youtube.com/live2"),
        (1920, 1080, 30),
        "standard",
    );
    assert_eq!(y2["server"], "rtmp://a.rtmp.youtube.com/live2");
    assert_eq!(y2["protocol"], "rtmp");
    assert_eq!(y2["settings"]["service"], "YouTube (RTMP)");
    assert!(codes(&y2, "warnings").contains(&"rtmps_recommended".to_string()));
}

#[test]
fn tiktok_refuses_a_manual_key_and_points_at_the_managed_path() {
    let (code, out) = build_raw(
        "tiktok",
        "abcdefgh12345678",
        None,
        (1080, 1920, 30),
        "standard",
    );
    assert_eq!(code, FERROUS_STREAM_E_MANAGED);
    assert!(out.is_none());
    let msg = last_error();
    assert!(
        msg.contains("TikTok dock") && msg.contains("managed"),
        "{msg}"
    );
    assert!(
        !msg.contains("abcdefgh12345678"),
        "the error must not echo the key"
    );

    let v = validate("tiktok", "rtmps://example.com/live", "abcdefgh12345678");
    assert_eq!(v["ok"], false);
    let c = codes(&v, "errors");
    assert!(
        c.contains(&"managed_service".into()) && c.contains(&"tiktok_manual_key".into()),
        "{c:?}"
    );
    // Even an empty pair is not "ok": there is nothing to type for TikTok.
    assert_eq!(validate("tiktok", "", "")["ok"], false);
    // A username in the key box is called out as such.
    let u = validate("tiktok", "", "@some.streamer");
    assert!(codes(&u, "errors").contains(&"key_is_username".into()));
}

#[test]
fn over_cap_bitrate_is_clamped_with_a_warning() {
    // Kick (documented 8000): the high tier at 1080p60 wants 8400.
    let b = build(
        "kick",
        sample("kick").0,
        sample("kick").1,
        (1920, 1080, 60),
        "high",
    );
    assert_eq!(b["encoder"]["bitrate_kbps"], 8000);
    let w = b["warnings"].as_array().unwrap();
    let hit = w
        .iter()
        .find(|w| w["code"] == "bitrate_clamped")
        .expect("clamp warning");
    assert!(hit["message"].as_str().unwrap().contains("8000"));
    // Twitch (advisory 6000): clamped too, but flagged as advisory.
    let t = build("twitch", sample("twitch").0, None, (1920, 1080, 60), "high");
    assert_eq!(t["encoder"]["bitrate_kbps"], 6000);
    assert!(codes(&t, "warnings").contains(&"bitrate_clamped_advisory".into()));
    assert_eq!(t["cap"]["kind"], "advisory");
    // Under the cap: no clamp warning, the ladder value is used.
    let ok = build(
        "twitch",
        sample("twitch").0,
        None,
        (1920, 1080, 30),
        "standard",
    );
    assert_eq!(ok["encoder"]["bitrate_kbps"], 4000);
    assert!(!codes(&ok, "warnings")
        .iter()
        .any(|c| c.starts_with("bitrate_clamped")));
}

#[test]
fn over_resolution_and_fps_are_clamped_and_reported() {
    let b = build(
        "kick",
        sample("kick").0,
        sample("kick").1,
        (2560, 1440, 120),
        "standard",
    );
    assert_eq!(b["video"]["fps"], 60);
    assert_eq!(b["video"]["width"], 1920);
    assert_eq!(b["video"]["height"], 1080);
    let c = codes(&b, "warnings");
    assert!(
        c.contains(&"resolution_clamped".into()) && c.contains(&"fps_clamped".into()),
        "{c:?}"
    );
    // Portrait stays portrait: 1440x2560 fits in 1080x1920.
    let p = build(
        "facebook",
        sample("facebook").0,
        None,
        (1440, 2560, 30),
        "standard",
    );
    assert_eq!(
        (p["video"]["width"].as_u64(), p["video"]["height"].as_u64()),
        (Some(1080), Some(1920))
    );
    // Custom has no platform limits.
    let cu = build(
        "custom",
        "k",
        Some("rtmp://h/app"),
        (3840, 2160, 120),
        "high",
    );
    assert_eq!(cu["video"]["width"], 3840);
    assert!(cu["warnings"].as_array().unwrap().is_empty());
}

#[test]
fn bitrate_never_exceeds_the_cap_after_clamping() {
    let sizes = [
        (640, 360),
        (1280, 720),
        (1920, 1080),
        (2560, 1440),
        (3840, 2160),
        (1080, 1920),
    ];
    for s in SERVICES.iter().filter(|s| s.id != "tiktok") {
        let (key, over) = sample(s.id);
        for &(w, h) in &sizes {
            for fps in [24, 30, 60, 120] {
                for q in ["low", "standard", "high"] {
                    let b = build(s.id, key, over, (w, h, fps), q);
                    let kbps = b["encoder"]["bitrate_kbps"].as_u64().unwrap();
                    assert!(
                        kbps <= u64::from(s.max_bitrate_kbps),
                        "{} {w}x{h}@{fps} {q}: {kbps}",
                        s.id
                    );
                    assert!((100..=500_000).contains(&kbps));
                }
            }
        }
    }
}

#[test]
fn unknown_service_and_server_requirements() {
    let (code, _) = build_raw(
        "twich",
        "live_123456_abc",
        None,
        (1920, 1080, 30),
        "standard",
    );
    assert_eq!(code, FERROUS_STREAM_E_UNKNOWN_SERVICE);
    assert!(last_error().contains("twich"));
    let v = validate("twich", "", "x");
    assert_eq!(codes(&v, "errors"), ["unknown_service"]);
    // Kick and Custom have no default ingest.
    let (code, _) = build_raw("kick", sample("kick").0, None, (1920, 1080, 30), "standard");
    assert_eq!(code, FERROUS_STREAM_E_NEEDS_SERVER);
    let (code, _) = build_raw("custom", "k", Some("   "), (1920, 1080, 30), "standard");
    assert_eq!(code, FERROUS_STREAM_E_NEEDS_SERVER);
    assert!(codes(&validate("custom", "", "k"), "errors").contains(&"server_required".into()));
}

#[test]
fn custom_servers_take_any_supported_url() {
    let rt = build(
        "custom",
        "k",
        Some("rtmps://relay.example.com:443/live"),
        (1280, 720, 30),
        "standard",
    );
    assert_eq!(rt["protocol"], "rtmps");
    assert_eq!(rt["server"], "rtmps://relay.example.com:443/live");
    assert_eq!(rt["settings"]["service"], "Custom");
    let srt = build(
        "custom",
        "",
        Some("srt://10.0.0.5:9000?streamid=abc"),
        (1280, 720, 30),
        "standard",
    );
    assert_eq!(srt["protocol"], "srt");
    let whip = build(
        "custom",
        "token",
        Some("https://whip.example.com/api/whip"),
        (1280, 720, 30),
        "standard",
    );
    assert_eq!(whip["protocol"], "whip");
    // SRT needs a port; plain http WHIP warns; ftp is out.
    assert!(codes(&validate("custom", "srt://host/x", ""), "errors")
        .contains(&"srt_port_missing".into()));
    assert!(codes(&validate("custom", "http://h/whip", "t"), "warnings")
        .contains(&"whip_insecure".into()));
    assert!(
        codes(&validate("custom", "ftp://h/x", "k"), "errors").contains(&"server_scheme".into())
    );
    // An empty key is only fine for srt/whip.
    assert!(codes(&validate("custom", "rtmp://h/app", ""), "errors").contains(&"key_empty".into()));
    // Catalog services do not take srt://.
    assert!(codes(
        &validate("twitch", "srt://h:9000", "live_1234_abcdefgh"),
        "errors"
    )
    .contains(&"server_scheme".into()));
}

#[test]
fn invalid_build_arguments() {
    for (dims, q) in [
        ((0, 1080, 30), "standard"),
        ((1920, 0, 30), "standard"),
        ((1920, 1080, 0), "standard"),
        ((1920, 1080, 1000), "standard"),
        ((99999, 1080, 30), "standard"),
        ((1920, 1080, 30), "ultra"),
    ] {
        let (code, out) = build_raw("custom", "k", Some("rtmp://h/app"), dims, q);
        assert_eq!(code, FERROUS_STREAM_E_INVALID, "{dims:?} {q}");
        assert!(out.is_none());
    }
    // Quality is case-insensitive.
    assert_eq!(
        build_raw(
            "custom",
            "k",
            Some("rtmp://h/app"),
            (1920, 1080, 30),
            "HIGH"
        )
        .0,
        0
    );
    // A bad key stops the build with a validation error that does not echo the key.
    let (code, _) = build_raw(
        "twitch",
        "bad key with spaces",
        None,
        (1920, 1080, 30),
        "standard",
    );
    assert_eq!(code, FERROUS_STREAM_E_VALIDATION);
    assert!(!last_error().contains("bad key with spaces"));
}

// ---- validation ------------------------------------------------------------------------------

#[test]
fn key_validation_catches_the_common_mistakes() {
    let svc = "twitch";
    let good = sample(svc).0;
    let cases: [(&str, String, &str); 9] = [
        (
            "url in key",
            "rtmps://ingest.global-contribute.live-video.net:443/app/live_123456_abcdefgh".into(),
            "key_is_url",
        ),
        (
            "url without scheme",
            "live.twitch.tv/app/live_123456_abcdefgh".into(),
            "key_is_url",
        ),
        (
            "space inside",
            "live_123456 abcdefgh".into(),
            "key_has_space",
        ),
        ("space at edge", format!("{good} "), "key_edge_space"),
        ("crlf", format!("{good}\r\n"), "key_has_newline"),
        ("empty", String::new(), "key_empty"),
        (
            "too long",
            format!("live_{}", "a".repeat(200)),
            "key_too_long",
        ),
        ("trailing ?", format!("{good}?"), "key_trailing_mark"),
        ("fragment", format!("{good}#x"), "key_trailing_mark"),
    ];
    for (label, key, code) in cases {
        let v = validate(svc, "", &key);
        assert_eq!(v["ok"], false, "{label}");
        assert!(
            codes(&v, "errors").contains(&code.to_string()),
            "{label}: {v}"
        );
        for e in v["errors"].as_array().unwrap() {
            assert!(!e["path"].as_str().unwrap().is_empty());
            if !key.is_empty() {
                assert!(
                    !e["message"].as_str().unwrap().contains(&key),
                    "{label}: message echoes the key"
                );
            }
        }
    }
    assert!(codes(&validate("twitch", "", "@streamer_name"), "errors")
        .contains(&"key_is_username".into()));
    assert!(codes(
        &validate("twitch", "", "live_1234567_ab\u{e9}defgh"),
        "errors"
    )
    .contains(&"key_not_ascii".into()));
    assert!(codes(
        &validate("twitch", "", "live_1\u{7}34567_abcdefgh"),
        "errors"
    )
    .contains(&"key_control_char".into()));
    assert!(codes(&validate("twitch", "", "abc"), "errors").contains(&"key_too_short".into()));
}

#[test]
fn realistic_keys_are_accepted_without_complaint() {
    for s in SERVICES.iter().filter(|s| s.id != "tiktok") {
        let (key, over) = sample(s.id);
        let v = validate(s.id, over.unwrap_or(""), key);
        assert_eq!(v["ok"], true, "{}: {v}", s.id);
        assert!(
            v["warnings"].as_array().unwrap().is_empty(),
            "{}: {v}",
            s.id
        );
    }
    // Facebook keys may carry a query string; Twitch's bandwidth-test flag is a warning.
    let fb = validate(
        "facebook",
        "",
        "FB-123456789012345-0-AbCdEfGh?s_bl=1&s_psm=1&s_sw=0",
    );
    assert_eq!(fb["ok"], true, "{fb}");
    assert!(fb["warnings"].as_array().unwrap().is_empty());
    let bw = validate("twitch", "", "live_123456789_AbCdEfGhIj?bandwidthtest=true");
    assert_eq!(bw["ok"], true);
    assert!(codes(&bw, "warnings").contains(&"twitch_bandwidthtest".into()));
    // An unusual shape is only a warning.
    let odd = validate("twitch", "", "somethingelse1234");
    assert_eq!(odd["ok"], true);
    assert!(codes(&odd, "warnings").contains(&"key_format_unexpected".into()));
}

#[test]
fn server_validation_catches_the_common_mistakes() {
    let key = sample("twitch").0;
    // A stream key pasted into the server box.
    let k = validate("twitch", "live_123456789_AbCdEfGhIjKlMn", key);
    assert!(codes(&k, "errors").contains(&"key_in_server".into()), "{k}");
    assert!(codes(
        &validate("youtube", "abcd-efgh-ijkl-mnop-qrst", sample("youtube").0),
        "errors"
    )
    .contains(&"key_in_server".into()));
    // No scheme at all.
    assert!(
        codes(&validate("twitch", "live.twitch.tv/app", key), "errors")
            .contains(&"server_no_scheme".into())
    );
    // The key appended to the server.
    let full = format!("rtmps://ingest.global-contribute.live-video.net:443/app/{key}");
    assert!(
        codes(&validate("twitch", &full, key), "errors").contains(&"server_contains_key".into())
    );
    // Trailing ? and #.
    assert!(codes(
        &validate("twitch", "rtmps://live.twitch.tv/app?", key),
        "errors"
    )
    .contains(&"server_trailing_mark".into()));
    assert!(codes(
        &validate("twitch", "rtmps://live.twitch.tv/app#", key),
        "errors"
    )
    .contains(&"server_trailing_mark".into()));
    assert!(codes(
        &validate("twitch", "rtmps://live.twitch.tv/app#x", key),
        "errors"
    )
    .contains(&"server_fragment".into()));
    assert!(codes(
        &validate(
            "youtube",
            "rtmp://b.rtmp.youtube.com/live2?backup=1",
            sample("youtube").0
        ),
        "warnings"
    )
    .contains(&"server_query".into()));
    // Scheme, port and host sanity.
    assert!(codes(
        &validate("twitch", "http://live.twitch.tv/app", key),
        "errors"
    )
    .contains(&"server_scheme".into()));
    assert!(codes(
        &validate("twitch", "rtmps://live.twitch.tv:99999/app", key),
        "errors"
    )
    .contains(&"server_port".into()));
    assert!(codes(
        &validate("twitch", "rtmps://live.twitch.tv:abc/app", key),
        "errors"
    )
    .contains(&"server_port".into()));
    assert!(
        codes(&validate("twitch", "rtmps:///app", key), "errors").contains(&"server_host".into())
    );
    assert!(codes(
        &validate("twitch", "rtmps://user:pw@live.twitch.tv/app", key),
        "errors"
    )
    .contains(&"server_credentials".into()));
    assert!(codes(
        &validate("twitch", " rtmps://live.twitch.tv/app", key),
        "errors"
    )
    .contains(&"server_whitespace".into()));
    assert!(codes(
        &validate("twitch", "rtmps://live.twitch.tv:1935/app", key),
        "warnings"
    )
    .contains(&"port_unusual".into()));
    assert!(codes(
        &validate("twitch", "rtmp://live.twitch.tv:443/app", key),
        "warnings"
    )
    .contains(&"port_unusual".into()));
    // Facebook is RTMPS only; other services only get a recommendation.
    let fb = sample("facebook").0;
    assert!(codes(
        &validate("facebook", "rtmp://live-api-s.facebook.com/rtmp", fb),
        "errors"
    )
    .contains(&"rtmps_required".into()));
    assert!(codes(
        &validate("twitch", "rtmp://live.twitch.tv/app", key),
        "warnings"
    )
    .contains(&"rtmps_recommended".into()));
}

#[test]
fn host_must_match_the_catalog_but_a_custom_host_only_warns() {
    let key = sample("twitch").0;
    // Another service's host in this service's slot is an error...
    let wrong = validate("twitch", "rtmps://a.rtmps.youtube.com:443/live2", key);
    assert!(
        codes(&wrong, "errors").contains(&"host_wrong_service".into()),
        "{wrong}"
    );
    // ...an unknown host (relay, self-hosted) is a warning...
    let relay = validate("twitch", "rtmps://relay.example.com:443/app", key);
    assert_eq!(relay["ok"], true);
    assert!(codes(&relay, "warnings").contains(&"host_not_in_catalog".into()));
    // ...and a catalog host passes cleanly, including regional ingests and legacy hosts.
    for s in [
        "rtmps://sfo.contribute.live-video.net/app",
        "rtmp://live.twitch.tv/app",
        "rtmps://ingest.global-contribute.live-video.net:443/app",
    ] {
        let v = validate("twitch", s, key);
        assert!(
            !codes(&v, "warnings").contains(&"host_not_in_catalog".into()),
            "{s}"
        );
    }
    // The custom service never checks the host.
    let c = validate("custom", "rtmp://a.rtmps.youtube.com/live2", "k");
    assert_eq!(c["ok"], true);
    assert!(!codes(&c, "warnings").contains(&"host_not_in_catalog".into()));
}

// ---- ladder ----------------------------------------------------------------------------------

#[test]
fn ladder_documents_units_and_ranges_like_the_encoder_settings() {
    let l = ladder(1920, 1080, 30);
    assert_eq!(l["units"]["bitrate"], "kbps");
    assert_eq!(l["range"]["min_kbps"], 100);
    assert_eq!(l["range"]["max_kbps"], 500_000);
    assert_eq!(l["ideal_kbps"], 4000);
    assert_eq!(tier(&l, "low"), 2400);
    assert_eq!(tier(&l, "standard"), 4000);
    assert_eq!(tier(&l, "high"), 5600);
    assert_eq!(l["recommended"], "standard");
    assert_eq!(tier(&ladder(1920, 1080, 60), "standard"), 6000);
    assert_eq!(tier(&ladder(1280, 720, 30), "standard"), 1800); // 1777.8 rounded to 50
    assert!(l["formula"].as_str().unwrap().contains("4000"));
}

#[test]
fn ladder_is_monotonic_in_resolution_and_fps() {
    let sizes = [
        (426, 240),
        (640, 360),
        (854, 480),
        (1280, 720),
        (1600, 900),
        (1920, 1080),
        (2560, 1440),
        (3840, 2160),
        (7680, 4320),
    ];
    let fpss = [1, 15, 24, 30, 31, 48, 60, 120, 240];
    for id in ["low", "standard", "high"] {
        let mut prev_row: Vec<u64> = vec![0; fpss.len()];
        for &(w, h) in &sizes {
            let row: Vec<u64> = fpss.iter().map(|&f| tier(&ladder(w, h, f), id)).collect();
            assert!(
                row.windows(2).all(|p| p[0] <= p[1]),
                "{id} {w}x{h} not monotonic in fps: {row:?}"
            );
            assert!(
                row.iter().zip(&prev_row).all(|(a, b)| a >= b),
                "{id} {w}x{h} not monotonic in size"
            );
            prev_row = row;
        }
    }
    // low <= standard <= high everywhere.
    for &(w, h) in &sizes {
        for &f in &fpss {
            let l = ladder(w, h, f);
            assert!(
                tier(&l, "low") <= tier(&l, "standard") && tier(&l, "standard") <= tier(&l, "high")
            );
            assert!((100..=500_000).contains(&tier(&l, "low")));
            assert!((100..=500_000).contains(&tier(&l, "high")));
        }
    }
}

#[test]
fn ladder_rejects_out_of_range_input() {
    for (w, h, f) in [
        (0, 1080, 30),
        (1920, 0, 30),
        (1920, 1080, 0),
        (15, 1080, 30),
        (1920, 1080, 241),
        (16385, 1080, 30),
    ] {
        let mut out = std::ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_stream_ladder_json(w, h, f, &mut out) },
            FERROUS_STREAM_E_INVALID,
            "{w}x{h}@{f}"
        );
        assert!(out.is_null());
    }
    assert_eq!(
        unsafe { ferrous_stream_ladder_json(1920, 1080, 30, std::ptr::null_mut()) },
        FERROUS_STREAM_E_INVALID
    );
}

#[test]
fn ladder_formula_is_the_encode_crates_own() {
    use ferrous_encode::autoconfig::{recommend, Goal, Inputs};
    for (display, fps) in [
        ((1920, 1080), 30),
        ((1920, 1080), 60),
        ((1280, 720), 60),
        ((2560, 1440), 60),
        ((3840, 2160), 30),
    ] {
        let rec = recommend(&Inputs {
            goal: Goal::Streaming,
            working: &[],
            display,
            prefer_fps: fps,
            upload_kbps: Some(1_000_000),
            platform_max_kbps: 500_000,
        });
        let ours = crate::ladder::ideal_kbps(rec.output.0, rec.output.1, rec.fps);
        assert_eq!(
            rec.encoder.bitrate_kbps,
            ours.max(2500),
            "{display:?}@{fps}"
        );
    }
}

// ---- real settings types -----------------------------------------------------------------------

#[test]
fn built_json_round_trips_into_the_real_settings_types() {
    use ferrous_core::settings::{EncoderSettings, RateControl, StreamSettings};
    for s in SERVICES.iter().filter(|s| s.id != "tiktok") {
        let (key, over) = sample(s.id);
        let b = build(s.id, key, over, (1920, 1080, 60), "standard");
        let st: StreamSettings = serde_json::from_value(b["settings"].clone()).unwrap();
        assert_eq!(st.server, b["server"].as_str().unwrap());
        assert_eq!(st.key, key);
        assert_eq!(st.service, b["settings"]["service"].as_str().unwrap());
        assert_eq!(st.encoder.rate_control, RateControl::Cbr);
        assert_eq!(
            u64::from(st.encoder.bitrate_kbps),
            b["encoder"]["bitrate_kbps"].as_u64().unwrap()
        );
        assert_eq!(
            u64::from(st.encoder.keyframe_interval_secs),
            b["encoder"]["keyframe_secs"].as_u64().unwrap()
        );
        // Unnamed fields keep the user's/ default values.
        assert_eq!(
            st.audio_bitrate_kbps,
            StreamSettings::default().audio_bitrate_kbps
        );
        // The encoder object itself is an EncoderSettings fragment.
        let e: EncoderSettings = serde_json::from_value(b["encoder"].clone()).unwrap();
        assert_eq!(e.bitrate_kbps, st.encoder.bitrate_kbps);
        // Sanitising changes nothing: the numbers are already in range.
        let mut settings = ferrous_core::Settings {
            stream: st.clone(),
            ..Default::default()
        };
        settings.sanitize();
        assert_eq!(
            settings.stream.encoder.bitrate_kbps,
            st.encoder.bitrate_kbps
        );
        assert_eq!(
            settings.stream.encoder.keyframe_interval_secs,
            st.encoder.keyframe_interval_secs
        );
    }
}

#[test]
fn encoder_ranges_match_the_core_sanitiser() {
    let mut s = ferrous_core::Settings::default();
    s.stream.encoder.bitrate_kbps = u32::MAX;
    s.stream.encoder.keyframe_interval_secs = u32::MAX;
    s.sanitize();
    assert_eq!(s.stream.encoder.bitrate_kbps, catalog::ENCODER_MAX_KBPS);
    assert_eq!(
        s.stream.encoder.keyframe_interval_secs,
        catalog::KEYFRAME_MAX_SECS
    );
    s.stream.encoder.bitrate_kbps = 0;
    s.stream.encoder.keyframe_interval_secs = 0;
    s.sanitize();
    assert_eq!(s.stream.encoder.bitrate_kbps, catalog::ENCODER_MIN_KBPS);
    assert_eq!(
        s.stream.encoder.keyframe_interval_secs,
        catalog::KEYFRAME_MIN_SECS
    );
}

#[test]
fn the_catalog_matches_the_core_service_list() {
    // Every service the shell already offers is either in the catalog or deliberately absent.
    for (name, server) in ferrous_core::settings::STREAM_SERVICES {
        let id = match *name {
            "Twitch" => "twitch",
            "YouTube (RTMPS)" | "YouTube (RTMP)" => "youtube",
            "Facebook Live" => "facebook",
            "TikTok LIVE" => "tiktok",
            "Custom" => "custom",
            other => panic!("core lists a service the catalog does not know: {other}"),
        };
        let svc = find(id).unwrap();
        if server.is_empty() || svc.protocol == catalog::Protocol::Managed {
            continue;
        }
        // The legacy default server of a core service must validate against the catalog.
        let v = validate(id, server, sample(id).0);
        assert_eq!(v["ok"], true, "{name}: {v}");
    }
}

// ---- ABI / null handling ------------------------------------------------------------------------

#[test]
fn null_and_invalid_arguments_are_errors_not_crashes() {
    let k = c("key");
    let s = c("twitch");
    let q = c("standard");
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_stream_services_json(std::ptr::null_mut()),
            FERROUS_STREAM_E_INVALID
        );
        // validate
        assert_eq!(
            ferrous_stream_validate_json(std::ptr::null(), k.as_ptr(), k.as_ptr(), &mut out),
            FERROUS_STREAM_E_INVALID
        );
        assert!(out.is_null());
        assert_eq!(
            ferrous_stream_validate_json(s.as_ptr(), std::ptr::null(), k.as_ptr(), &mut out),
            FERROUS_STREAM_E_INVALID
        );
        assert_eq!(
            ferrous_stream_validate_json(s.as_ptr(), k.as_ptr(), std::ptr::null(), &mut out),
            FERROUS_STREAM_E_INVALID
        );
        assert_eq!(
            ferrous_stream_validate_json(s.as_ptr(), k.as_ptr(), k.as_ptr(), std::ptr::null_mut()),
            FERROUS_STREAM_E_INVALID
        );
        // build
        assert_eq!(
            ferrous_stream_build_json(
                std::ptr::null(),
                k.as_ptr(),
                std::ptr::null(),
                1920,
                1080,
                30,
                q.as_ptr(),
                &mut out
            ),
            FERROUS_STREAM_E_INVALID
        );
        assert_eq!(
            ferrous_stream_build_json(
                s.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1920,
                1080,
                30,
                q.as_ptr(),
                &mut out
            ),
            FERROUS_STREAM_E_INVALID
        );
        assert_eq!(
            ferrous_stream_build_json(
                s.as_ptr(),
                k.as_ptr(),
                std::ptr::null(),
                1920,
                1080,
                30,
                std::ptr::null(),
                &mut out
            ),
            FERROUS_STREAM_E_INVALID
        );
        assert_eq!(
            ferrous_stream_build_json(
                s.as_ptr(),
                k.as_ptr(),
                std::ptr::null(),
                1920,
                1080,
                30,
                q.as_ptr(),
                std::ptr::null_mut()
            ),
            FERROUS_STREAM_E_INVALID
        );
        assert!(out.is_null());
        // An empty service id is invalid, not "unknown".
        let empty = c("");
        assert_eq!(
            ferrous_stream_validate_json(empty.as_ptr(), k.as_ptr(), k.as_ptr(), &mut out),
            FERROUS_STREAM_E_INVALID
        );
        // Not UTF-8.
        let bad = [0x6c_u8, 0xff, 0xfe, 0];
        assert_eq!(
            ferrous_stream_validate_json(s.as_ptr(), k.as_ptr(), bad.as_ptr().cast(), &mut out),
            FERROUS_STREAM_E_INVALID
        );
        assert!(last_error().contains("UTF-8"));
        // Over the size limits.
        let big = c(&"a".repeat(5000));
        assert_eq!(
            ferrous_stream_validate_json(s.as_ptr(), k.as_ptr(), big.as_ptr(), &mut out),
            FERROUS_STREAM_E_TOO_LARGE
        );
        let big_id = c(&"a".repeat(100));
        assert_eq!(
            ferrous_stream_validate_json(big_id.as_ptr(), k.as_ptr(), k.as_ptr(), &mut out),
            FERROUS_STREAM_E_TOO_LARGE
        );
        // Freeing null is fine.
        ferrous_stream_string_free(std::ptr::null_mut());
    }
    assert_eq!(ferrous_stream_abi_version(), FERROUS_STREAM_ABI_VERSION);
    let v = unsafe { CStr::from_ptr(ferrous_stream_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.starts_with("ferrous-streamservices-ffi "));
}

#[test]
fn an_override_may_be_null_but_a_null_key_is_not_an_empty_key() {
    // Null override = catalog default.
    let _ = build(
        "twitch",
        sample("twitch").0,
        None,
        (1920, 1080, 30),
        "standard",
    );
    // Empty key is a validation error (data), not a null-argument error.
    let (code, _) = build_raw("twitch", "", None, (1920, 1080, 30), "standard");
    assert_eq!(code, FERROUS_STREAM_E_VALIDATION);
}

#[test]
fn hostile_inputs_never_panic() {
    let nasty = [
        "",
        " ",
        "\0",
        "://",
        "rtmps://",
        "rtmps://[",
        "rtmps://[::1",
        "rtmp://h:",
        "rtmp://:80/x",
        "#",
        "?",
        "@",
        "@@",
        "\u{202e}live_123",
        "rtmp://h/\u{0}",
        "rtmps://\u{1f600}.example/app",
        &"a".repeat(2000),
        &"/".repeat(2000),
        "rtmp://h/a?b?c?d#e#f",
    ];
    for id in [
        "twitch", "youtube", "kick", "tiktok", "facebook", "custom", "nope",
    ] {
        for server in nasty {
            for key in nasty {
                let (sv, k) = (
                    CString::new(server.replace('\0', "")).unwrap(),
                    CString::new(key.replace('\0', "")).unwrap(),
                );
                let s = c(id);
                let mut out = std::ptr::null_mut();
                let code = unsafe {
                    ferrous_stream_validate_json(s.as_ptr(), sv.as_ptr(), k.as_ptr(), &mut out)
                };
                assert!(
                    code == 0 || code == FERROUS_STREAM_E_TOO_LARGE,
                    "{id} {server:?} {key:?}"
                );
                if code == 0 {
                    let v = take(out);
                    assert_eq!(
                        v["ok"].as_bool().unwrap(),
                        v["errors"].as_array().unwrap().is_empty()
                    );
                }
            }
        }
    }
}
