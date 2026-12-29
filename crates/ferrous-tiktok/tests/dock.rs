//! TikTok dock tests: TikTok integration and dock behavior.
//!
//! These tests verify the TikTok integration: dock behavior, stream
//! integration, and TikTok-specific features. Agents working on TikTok
//! integration should read this first.
#![cfg(feature = "egui")]

use std::{sync::Arc, time::Duration};

use ferrous_tiktok::{DockConfig, DockSettings, MemoryStore, TikTokDock, TokenStore};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn frame(ctx: &egui::Context, dock: &mut TikTokDock) {
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        dock.ui(ui, &ferrous_tiktok::PanelHost::default());
    });
    out.textures_delta.clear(); // a real renderer would consume these
}

async fn until(
    ctx: &egui::Context,
    dock: &mut TikTokDock,
    mut done: impl FnMut(&mut TikTokDock) -> bool,
) {
    for _ in 0..200 {
        frame(ctx, dock);
        if done(dock) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for dock state");
}

#[tokio::test(flavor = "multi_thread")]
async fn dock_signs_in_from_store_starts_and_stops_and_renders_every_state() {
    let srv = MockServer::start().await;
    let ok = |v: serde_json::Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(ok(
            serde_json::json!({"user":{"username":"me"},"can_be_live":true}),
        ))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(ok(
            serde_json::json!({"id": 5, "rtmp": "rtmp://srv/live", "key": "abc"}),
        ))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/5/end"))
        .respond_with(ok(serde_json::json!({"success": true})))
        .expect(1)
        .mount(&srv)
        .await;

    let store = Arc::new(MemoryStore::default());
    store.save("tok").unwrap();
    let file =
        std::env::temp_dir().join(format!("ferrous-dock-test-{}.session", std::process::id()));
    let _ = std::fs::remove_file(&file);

    let ctx = egui::Context::default();
    let mut dock = TikTokDock::new(
        ctx.clone(),
        tokio::runtime::Handle::current(),
        store.clone(),
        DockSettings {
            enabled: true,
            title: "my stream".into(),
            ..Default::default()
        },
        DockConfig {
            api_base: Some(srv.uri()),
            session_file: Some(file.clone()),
            ..Default::default()
        },
    );

    until(&ctx, &mut dock, |d| d.is_ready()).await; // token from store -> account checked

    dock.request_start();
    let mut creds = None;
    until(&ctx, &mut dock, |d| {
        creds = d.poll_start();
        creds.is_some()
    })
    .await;
    let creds = creds.unwrap().unwrap();
    assert_eq!(
        (creds.server.as_str(), creds.key.as_str()),
        ("rtmp://srv/live", "abc")
    );
    assert!(dock.is_live());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "5"); // session id persisted while live
    assert!(!format!("{creds:?}").contains("abc")); // key never in Debug output

    dock.stream_stopped();
    until(&ctx, &mut dock, |d| !d.is_live()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!file.exists());

    // sign out wipes the stored token and the UI still renders the signed-out state
    store.clear().unwrap();
    let mut d2 = TikTokDock::new(
        ctx.clone(),
        tokio::runtime::Handle::current(),
        store,
        DockSettings::default(),
        DockConfig::default(),
    );
    frame(&ctx, &mut d2);
    assert!(!d2.is_ready());
    d2.request_start();
    assert!(matches!(
        d2.poll_start(),
        Some(Err(ferrous_tiktok::Error::NotSignedIn))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn request_start_while_working_keeps_the_in_flight_result() {
    let srv = MockServer::start().await;
    let ok = |v: serde_json::Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(ok(
            serde_json::json!({"user":{"username":"me"},"can_be_live":true}),
        ))
        .mount(&srv)
        .await;
    // Hold the room creation open so the dock is still Working when the second request arrives.
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(400))
                .set_body_json(serde_json::json!({"id": 6, "rtmp": "rtmp://srv/live", "key": "k"})),
        )
        .expect(1)
        .mount(&srv)
        .await;

    let store = Arc::new(MemoryStore::default());
    store.save("tok").unwrap();
    let ctx = egui::Context::default();
    let mut dock = TikTokDock::new(
        ctx.clone(),
        tokio::runtime::Handle::current(),
        store,
        DockSettings {
            enabled: true,
            ..Default::default()
        },
        DockConfig {
            api_base: Some(srv.uri()),
            ..Default::default()
        },
    );

    until(&ctx, &mut dock, |d| d.is_ready()).await;

    dock.request_start();
    // A create is already running: this must not overwrite the pending success with an error.
    dock.request_start();

    let mut creds = None;
    until(&ctx, &mut dock, |d| {
        creds = d.poll_start();
        creds.is_some()
    })
    .await;
    let creds = creds
        .expect("poll_start yielded")
        .expect("original success");
    assert_eq!(creds.key, "k");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_start_ends_its_room_and_the_next_start_succeeds() {
    let srv = MockServer::start().await;
    let ok = |v: serde_json::Value| ResponseTemplate::new(200).set_body_json(v);
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(ok(
            serde_json::json!({"user":{"username":"me"},"can_be_live":true}),
        ))
        .mount(&srv)
        .await;
    // Both creates are held open so the first is genuinely in flight when it's cancelled.
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(400))
                .set_body_json(serde_json::json!({"id": 7, "rtmp": "rtmp://srv/live", "key": "k"})),
        )
        .expect(2)
        .mount(&srv)
        .await;
    // The cancelled create's room is closed before the replacement starts.
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/7/end"))
        .respond_with(ok(serde_json::json!({"success": true})))
        .expect(1)
        .mount(&srv)
        .await;

    let store = Arc::new(MemoryStore::default());
    store.save("tok").unwrap();
    let ctx = egui::Context::default();
    let mut dock = TikTokDock::new(
        ctx.clone(),
        tokio::runtime::Handle::current(),
        store,
        DockSettings {
            enabled: true,
            ..Default::default()
        },
        DockConfig {
            api_base: Some(srv.uri()),
            ..Default::default()
        },
    );
    until(&ctx, &mut dock, |d| d.is_ready()).await;

    dock.request_start();
    // Wait until the mock has actually received the create, so cancelling really is mid-HTTP.
    for _ in 0..100 {
        let got = srv.received_requests().await.unwrap_or_default();
        if got.iter().any(|r| r.url.path() == "/tiktok/stream/start") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    dock.cancel_start();
    assert!(!dock.is_starting(), "cancel left the dock Working");
    assert!(dock.poll_start().is_none(), "cancel left a stale result");

    // The replacement create must not be told "already live" by the cancelled one.
    dock.request_start();
    let mut creds = None;
    until(&ctx, &mut dock, |d| {
        creds = d.poll_start();
        creds.is_some()
    })
    .await;
    let creds = creds.expect("poll_start yielded").expect("next start");
    assert_eq!((creds.key.as_str(), dock.is_live()), ("k", true));
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_account_asks_for_a_new_sign_in_and_keeps_the_token() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(ResponseTemplate::new(401).set_body_string("token expired"))
        .mount(&srv)
        .await;

    let store = Arc::new(MemoryStore::default());
    store.save("tok").unwrap();
    let ctx = egui::Context::default();
    let mut dock = TikTokDock::new(
        ctx.clone(),
        tokio::runtime::Handle::current(),
        store.clone(),
        DockSettings {
            enabled: true,
            ..Default::default()
        },
        DockConfig {
            api_base: Some(srv.uri()),
            ..Default::default()
        },
    );
    until(&ctx, &mut dock, |d| d.needs_sign_in()).await;

    assert!(dock.needs_sign_in());
    assert!(!dock.is_ready());
    // Only an explicit sign-out may clear the stored token.
    assert_eq!(store.load().unwrap().as_deref(), Some("tok"));

    dock.request_start();
    match dock.poll_start() {
        Some(Err(ferrous_tiktok::Error::Login(msg))) => {
            assert!(msg.to_ascii_lowercase().contains("sign in again"), "{msg}");
        }
        other => panic!("expected a re-login error, got {other:?}"),
    }
    // No "Retry with the same token" state: the UI offers a fresh sign-in.
    assert!(dock.needs_sign_in());
}

fn dock_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn until_sync(dock: &mut TikTokDock, mut done: impl FnMut(&mut TikTokDock) -> bool) {
    for _ in 0..300 {
        if done(dock) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for dock state");
}

#[test]
fn bounded_shutdown_end_lands_within_the_limit_and_clears_the_file() {
    let rt = dock_runtime();
    let srv = rt.block_on(async { MockServer::start().await });
    rt.block_on(async {
        Mock::given(method("GET"))
            .and(path("/tiktok/info"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"user":{"username":"me"},"can_be_live":true}),
                ),
            )
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/tiktok/stream/start"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"id": 8, "rtmp": "rtmp://srv/live", "key": "k"}),
                ),
            )
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/tiktok/stream/8/end"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": true})),
            )
            .expect(1)
            .mount(&srv)
            .await;
    });

    let file = std::env::temp_dir().join(format!(
        "ferrous-dock-bounded-{}.session",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&file);
    let store = Arc::new(MemoryStore::default());
    store.save("tok").unwrap();
    let ctx = egui::Context::default();
    let mut dock = TikTokDock::new(
        ctx,
        rt.handle().clone(),
        store,
        DockSettings {
            enabled: true,
            ..Default::default()
        },
        DockConfig {
            api_base: Some(srv.uri()),
            session_file: Some(file.clone()),
            ..Default::default()
        },
    );
    until_sync(&mut dock, |d| {
        let _ = d.poll_start();
        d.is_ready()
    });
    dock.request_start();
    let mut creds = None;
    until_sync(&mut dock, |d| {
        creds = d.poll_start();
        creds.is_some()
    });
    assert!(creds.unwrap().is_ok());
    assert!(file.exists());

    // The bound is the call's own: `end_blocking_within` answers whether it ended inside it, and
    // the state below is the mechanism. A stopwatch on top of it measures the box, not the code
    // (`HUNT-TESTS` §2 #8).
    assert!(dock.end_blocking_within(Duration::from_secs(2)));
    assert!(!dock.is_live());
    assert!(!file.exists());
}

#[test]
fn timed_out_shutdown_end_keeps_the_session_file() {
    let rt = dock_runtime();
    let srv = rt.block_on(async { MockServer::start().await });
    rt.block_on(async {
        Mock::given(method("GET"))
            .and(path("/tiktok/info"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"user":{"username":"me"},"can_be_live":true}),
                ),
            )
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .and(path("/tiktok/stream/start"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"id": 9, "rtmp": "rtmp://srv/live", "key": "k"}),
                ),
            )
            .mount(&srv)
            .await;
        // The server never answers within the shutdown bound.
        Mock::given(method("POST"))
            .and(path("/tiktok/stream/9/end"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_secs(5))
                    .set_body_json(serde_json::json!({"success": true})),
            )
            .mount(&srv)
            .await;
    });

    let file = std::env::temp_dir().join(format!(
        "ferrous-dock-timeout-{}.session",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&file);
    let store = Arc::new(MemoryStore::default());
    store.save("tok").unwrap();
    let ctx = egui::Context::default();
    let mut dock = TikTokDock::new(
        ctx,
        rt.handle().clone(),
        store,
        DockSettings {
            enabled: true,
            ..Default::default()
        },
        DockConfig {
            api_base: Some(srv.uri()),
            session_file: Some(file.clone()),
            ..Default::default()
        },
    );
    until_sync(&mut dock, |d| {
        let _ = d.poll_start();
        d.is_ready()
    });
    dock.request_start();
    let mut creds = None;
    until_sync(&mut dock, |d| {
        creds = d.poll_start();
        creds.is_some()
    });
    assert!(creds.unwrap().is_ok());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "9");

    assert!(!dock.end_blocking_within(Duration::from_millis(250)));
    // Durable id: the next launch's recover_orphan can still close the room.
    assert!(dock.is_live());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "9");

    drop(dock);
    let _ = std::fs::remove_file(&file);
}
