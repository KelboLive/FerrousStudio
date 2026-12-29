//! TikTok flow tests.
//!
//! Tests the TikTok LIVE streaming flow: start, end, and error handling.

use ferrous_tiktok::{
    api::StartRequest, Error, LiveParams, RtmpHost, StreamlabsClient, TikTokLive,
};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn json(v: serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(v)
}

#[derive(Default)]
struct FakeHost {
    set: Option<(String, String)>,
    restored: bool,
}
impl RtmpHost for FakeHost {
    fn set_custom_rtmp(&mut self, s: &str, k: &str) {
        self.set = Some((s.into(), k.into()));
    }
    fn restore_rtmp(&mut self) {
        self.restored = true;
    }
}

#[tokio::test]
async fn full_go_live_and_end_cycle() {
    let srv = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .and(header("authorization", "Bearer tok"))
        .respond_with(json(serde_json::json!({
            "user": {"username": "someone"},
            "application_status": {"status": "approved"},
            "can_be_live": true
        })))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(json(
            serde_json::json!({"id": 42, "rtmp": "rtmp://x/live", "key": "sekret"}),
        ))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/42/end"))
        .respond_with(json(serde_json::json!({"success": true})))
        .mount(&srv)
        .await;

    let mut live = TikTokLive::new(StreamlabsClient::with_base("tok", srv.uri()).unwrap());
    let mut host = FakeHost::default();

    live.go_live_into(
        &LiveParams {
            title: "hi".into(),
            ..Default::default()
        },
        &mut host,
    )
    .await
    .unwrap();
    assert_eq!(host.set, Some(("rtmp://x/live".into(), "sekret".into())));
    assert!(live.is_live());

    // second start is refused
    assert!(matches!(
        live.go_live(&LiveParams::default()).await,
        Err(Error::AlreadyLive)
    ));

    live.end_into(&mut host).await.unwrap();
    assert!(host.restored && !live.is_live());
    assert!(matches!(live.end().await, Err(Error::NotLive)));
}

#[tokio::test]
async fn ineligible_account_is_rejected_before_starting() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(json(serde_json::json!({"can_be_live": false})))
        .mount(&srv)
        .await;

    let mut live = TikTokLive::new(StreamlabsClient::with_base("t", srv.uri()).unwrap());
    assert!(matches!(
        live.go_live(&LiveParams::default()).await,
        Err(Error::NotEligible)
    ));
}

#[tokio::test]
async fn category_search_truncates_encodes_and_appends_other() {
    let srv = MockServer::start().await;
    // 25 chars kept, multibyte-safe, URL-encoded by the client.
    let long = "é".repeat(40);
    let expected = "é".repeat(25);
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .and(query_param("category", expected.as_str()))
        .respond_with(json(
            serde_json::json!({"categories": [{"full_name": "Chess", "game_mask_id": "7"}]}),
        ))
        .expect(1)
        .mount(&srv)
        .await;

    let c = StreamlabsClient::with_base("t", srv.uri()).unwrap();
    let cats = c.search_categories(&long).await.unwrap();
    assert_eq!(cats.len(), 2);
    assert_eq!(cats[1].full_name, "Other");
    assert!(c.search_categories("").await.unwrap().is_empty());
}

#[tokio::test]
async fn api_errors_carry_status_and_body_and_start_accepts_string_ids() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(ResponseTemplate::new(403).set_body_string("nope"))
        .mount(&srv)
        .await;
    let c = StreamlabsClient::with_base("t", srv.uri()).unwrap();
    let err = c
        .start(&StartRequest {
            title: "t".into(),
            category_id: "".into(),
            mature: false,
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Api { status: 403, ref body } if body == "nope"));
}

#[tokio::test]
async fn session_id_is_persisted_cleared_and_orphans_recovered() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(json(serde_json::json!({"can_be_live": true})))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(json(
            serde_json::json!({"id": "room9", "rtmp": "rtmp://x", "key": "k"}),
        ))
        .mount(&srv)
        .await;
    // ended exactly twice: once by the crash-recovery, once by the normal end
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/room9/end"))
        .respond_with(json(serde_json::json!({"success": true})))
        .expect(2)
        .mount(&srv)
        .await;

    let file = std::env::temp_dir().join(format!(
        "ferrous-tiktok-test-{}.session",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&file);
    let mk = || {
        TikTokLive::new(StreamlabsClient::with_base("t", srv.uri()).unwrap())
            .with_session_file(&file)
    };

    // nothing to recover yet
    assert!(!mk().recover_orphan().await.unwrap());

    // go live -> id on disk, key is NOT
    let mut live = mk();
    live.go_live(&LiveParams::default()).await.unwrap();
    let saved = std::fs::read_to_string(&file).unwrap();
    assert_eq!(saved, "room9");

    // "crash": a fresh instance ends the orphan and removes the file
    assert!(mk().recover_orphan().await.unwrap());
    assert!(!file.exists());
    assert!(!mk().recover_orphan().await.unwrap());

    // normal path: end() removes the file
    let mut live = mk();
    live.go_live(&LiveParams::default()).await.unwrap();
    assert!(file.exists());
    live.end().await.unwrap();
    assert!(!file.exists());
}

#[tokio::test]
async fn failed_end_keeps_the_session_id_and_file_for_a_retry() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(json(serde_json::json!({"can_be_live": true})))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(json(serde_json::json!({
            "id": "stuck",
            "rtmp": "rtmp://x",
            "key": "k"
        })))
        .mount(&srv)
        .await;
    // Every end attempt fails: the client retries, then keeps the room so the next launch can try.
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/stuck/end"))
        .respond_with(ResponseTemplate::new(500).set_body_string("try later"))
        .expect(3)
        .mount(&srv)
        .await;

    let file = std::env::temp_dir().join(format!(
        "ferrous-tiktok-end-fail-{}.session",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&file);
    let mut live = TikTokLive::new(StreamlabsClient::with_base("t", srv.uri()).unwrap())
        .with_session_file(&file);
    live.go_live(&LiveParams::default()).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "stuck");

    let err = live.end().await.unwrap_err();
    assert!(matches!(err, Error::Api { status: 500, .. }), "{err:?}");
    // The id stays in memory and on disk, so a retry or recover_orphan can still close it.
    assert!(live.is_live());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "stuck");

    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn end_404_counts_as_already_ended_and_clears_the_session() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tiktok/info"))
        .respond_with(json(serde_json::json!({"can_be_live": true})))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/start"))
        .respond_with(json(serde_json::json!({
            "id": "gone",
            "rtmp": "rtmp://x",
            "key": "k"
        })))
        .mount(&srv)
        .await;
    // 404 means the room no longer exists: success, with no retries.
    Mock::given(method("POST"))
        .and(path("/tiktok/stream/gone/end"))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .expect(1)
        .mount(&srv)
        .await;

    let file = std::env::temp_dir().join(format!(
        "ferrous-tiktok-end-404-{}.session",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&file);
    let mut live = TikTokLive::new(StreamlabsClient::with_base("t", srv.uri()).unwrap())
        .with_session_file(&file);
    live.go_live(&LiveParams::default()).await.unwrap();
    assert!(file.exists());

    live.end().await.unwrap();
    assert!(!live.is_live());
    assert!(!file.exists());
}
