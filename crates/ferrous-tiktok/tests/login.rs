//! TikTok login tests.
//!
//! Tests the TikTok login flow: OAuth, token exchange, and error handling.

use std::time::Duration;

use ferrous_tiktok::{Error, LoginFlow};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use url::Url;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn hit(port: u16, target: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

fn port_of(flow_url: &str) -> u16 {
    Url::parse(flow_url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "port")
        .unwrap()
        .1
        .parse()
        .unwrap()
}

#[tokio::test]
async fn callback_is_exchanged_for_a_token_and_strays_are_ignored() {
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/auth/data"))
        .and(query_param("code", "abc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"success": true, "data": {"oauth_token": "deadbeef"}}),
        ))
        .expect(1)
        .mount(&api)
        .await;

    let flow = LoginFlow::begin_with_base(&api.uri(), "https://example.invalid")
        .await
        .unwrap();
    let url = Url::parse(&flow.url).unwrap();
    let q: Vec<_> = url.query_pairs().map(|(k, _)| k.into_owned()).collect();
    assert!(q.contains(&"code_challenge".into()) && q.contains(&"port".into()));
    let port = port_of(&flow.url);

    let task = tokio::spawn(flow.complete(Duration::from_secs(10)));
    assert!(hit(port, "/favicon.ico").await.contains("404")); // must not end the flow
    assert!(hit(port, "/?success=true&code=abc")
        .await
        .contains("200 OK"));
    assert_eq!(task.await.unwrap().unwrap(), "deadbeef");
}

#[tokio::test]
async fn failed_login_and_timeout_are_reported() {
    let flow = LoginFlow::begin_with_base("http://127.0.0.1:1", "https://example.invalid")
        .await
        .unwrap();
    let port = port_of(&flow.url);
    let task = tokio::spawn(flow.complete(Duration::from_secs(10)));
    hit(port, "/?success=false").await;
    assert!(matches!(task.await.unwrap(), Err(Error::Login(_))));

    let flow = LoginFlow::begin_with_base("http://127.0.0.1:1", "https://example.invalid")
        .await
        .unwrap();
    assert!(matches!(
        flow.complete(Duration::from_millis(100)).await,
        Err(Error::LoginTimeout)
    ));
}
