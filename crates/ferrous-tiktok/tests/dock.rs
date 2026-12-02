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
