//! Connects to a TikTok LIVE room's public event feed (what tiktok.com's own player reads): finds
//! the account's room, gets the anonymous `ttwid` cookie, joins over WebSocket, keeps it alive with
//! heartbeats and acks, and reconnects with a backoff. While the account isn't live it checks
//! again every 20 s, so it can be started before the stream.
//!
//! Protocol details follow PirateTok/live-rs (0BSD), rewritten lean: no proxy support, and no
//! user-agent rotation to get round TikTok's blocking — when TikTok refuses, it waits and says so.

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

use super::event::{decode, Event};
use super::proto;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";
const WEB: &str = "https://www.tiktok.com/";
const WS_HOST: &str = "wss://webcast-ws.tiktok.com";
const HEARTBEAT: Duration = Duration::from_secs(10);
/// No data for this long means the connection is dead.
const STALE: Duration = Duration::from_secs(60);
/// How often to look again while the account isn't live.
const OFFLINE_POLL: Duration = Duration::from_secs(20);
/// A connection that lasted this long was healthy: the backoff starts over.
const HEALTHY: Duration = Duration::from_secs(30);
const BLOCKED_WAIT: Duration = Duration::from_secs(300);
/// Room events buffered for the dock. A dock that isn't being polled (a stalled or killed window)
/// can't grow this without bound; once it is full, new events are dropped and counted.
const EVENTS_MAX: usize = 4096;

/// A running connection to one account's LIVE room. Dropping it disconnects.
pub struct LiveRoom {
    rx: mpsc::Receiver<Event>,
    task: tokio::task::JoinHandle<()>,
}

impl LiveRoom {
    /// Starts watching `@username`'s LIVE on `rt`. `notify` runs after each batch of events (e.g. to
    /// repaint the window).
    pub fn connect(
        rt: &tokio::runtime::Handle,
        username: &str,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(EVENTS_MAX);
        let user = username.trim().trim_start_matches('@').to_string();
        let task = rt.spawn(run(
            user,
            Sink {
                tx,
                notify,
                dropped: AtomicU64::new(0),
            },
        ));
        Self { rx, task }
    }

    /// The events that arrived since the last call.
    pub fn drain(&mut self) -> impl Iterator<Item = Event> + '_ {
        std::iter::from_fn(|| self.rx.try_recv().ok())
    }
}

impl Drop for LiveRoom {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Sink {
    tx: mpsc::Sender<Event>,
    notify: Arc<dyn Fn() + Send + Sync>,
    /// Events dropped because the dock wasn't keeping up.
    dropped: AtomicU64,
}

impl Sink {
    /// Queues an event for the dock. False once the receiver is gone (the room was dropped).
    /// When the queue is full the new event is dropped (the dock is stalled, so the newest
    /// chat line matters least) and no repaint is requested for it.
    fn send(&self, e: Event) -> bool {
        self.send_inner(e, true)
    }

    fn send_inner(&self, e: Event, repaint: bool) -> bool {
        match self.tx.try_send(e) {
            Ok(()) => {
                if repaint {
                    (self.notify)();
                }
                true
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                let n = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                // Say so on the first drop and then on powers of two, not once per event.
                if n == 1 || n.is_power_of_two() {
                    log::warn!(
                        "TikTok LIVE dock isn't keeping up: {n} event(s) dropped (queue full at {EVENTS_MAX})"
                    );
                }
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

enum End {
    /// The socket closed or went quiet.
    Dropped(String),
    /// TikTok ended the LIVE.
    LiveEnded,
    Blocked(String),
    /// The window let go of the room.
    Gone,
}

async fn run(user: String, sink: Sink) {
    let http = match reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            sink.send(Event::Error(format!("Network setup failed: {e}")));
            return;
        }
    };
    let mut failures = 0u32;
    let mut waiting_said = false;
    loop {
        let room = match room_id(&http, &user).await {
            Ok(Some(id)) => id,
            Ok(None) => {
                if !waiting_said && !sink.send(Event::Waiting) {
                    return;
                }
                waiting_said = true;
                tokio::time::sleep(OFFLINE_POLL).await;
                continue;
            }
            Err(e) => {
                if !sink.send(Event::Error(e)) {
                    return;
                }
                failures += 1;
                if !backoff(&sink, failures).await {
                    return;
                }
                continue;
            }
        };
        waiting_said = false;
        let started = Instant::now();
        let end = match ttwid(&http).await {
            Ok(ttwid) => session(&room, &ttwid, &sink).await,
            Err(e) => End::Dropped(e),
        };
        match end {
            End::Gone => return,
            End::LiveEnded => {
                failures = 0;
                if !sink.send(Event::LiveEnded) {
                    return;
                }
                tokio::time::sleep(OFFLINE_POLL).await;
            }
            End::Blocked(why) => {
                if !sink.send(Event::Blocked(why)) {
                    return;
                }
                tokio::time::sleep(BLOCKED_WAIT).await;
            }
            End::Dropped(why) => {
                failures = if started.elapsed() >= HEALTHY {
                    1
                } else {
                    failures + 1
                };
                log::info!("TikTok LIVE feed dropped: {why}");
                if !backoff(&sink, failures).await {
                    return;
                }
            }
        }
    }
}

/// How long to wait before reconnect `attempt`: 1, 2, 4, … up to 30 s, plus up to a quarter of the
/// base in jitter. Desynchronises reconnects from other clients (and from our own retry loop)
/// without a rand dependency; `seed` is the clock's sub-second part. Always within 1..=30 s.
fn backoff_delay(attempt: u32, seed: u32) -> Duration {
    let base = 1u64.checked_shl(attempt.min(5)).unwrap_or(30).min(30);
    let jitter = u64::from(seed) % (base / 4 + 1);
    Duration::from_secs((base + jitter).min(30))
}

/// Waits 2, 4, 8 … up to 30 s (plus a little jitter), saying so first. False if the room was dropped.
async fn backoff(sink: &Sink, attempt: u32) -> bool {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    let delay = backoff_delay(attempt, seed);
    if !sink.send(Event::Reconnecting {
        attempt,
        delay_secs: delay.as_secs(),
    }) {
        return false;
    }
    tokio::time::sleep(delay).await;
    true
}

/// The account's current room, or None if it isn't live.
async fn room_id(http: &reqwest::Client, user: &str) -> Result<Option<String>, String> {
    let json = account(http, user).await?;
    let result = room_from_json(&json, user);
    // TikTok's usernames are case-insensitive, but its lookup wants the canonical (lowercase)
    // form. People type the handle however they see it, so when the exact handle isn't found,
    // try it lowercased once before giving up.
    match retry_handle(user, is_not_found(&json)) {
        Some(lower) => room_from_json(&account(http, &lower).await?, &lower),
        None => result,
    }
}

/// TikTok's "this user doesn't exist" status code.
fn is_not_found(json: &serde_json::Value) -> bool {
    json.get("statusCode").and_then(|v| v.as_i64()) == Some(19881007)
}

/// The lowercased handle to retry with when the exact one wasn't found, or None when there is
/// nothing to retry (the account was found, or the handle is already lowercase).
fn retry_handle(user: &str, not_found: bool) -> Option<String> {
    if !not_found {
        return None;
    }
    let lower = user.to_lowercase();
    (lower != user).then_some(lower)
}

/// Where `user`'s profile picture is, for anyone to see. `None` when TikTok doesn't say.
#[cfg(feature = "egui")]
pub(super) async fn profile_picture(user: &str) -> Result<Option<String>, String> {
    let http = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("Network setup failed: {e}"))?;
    Ok(picture_from_json(&account(&http, user).await?))
}

#[cfg_attr(not(feature = "egui"), allow(dead_code))]
fn picture_from_json(json: &serde_json::Value) -> Option<String> {
    ["avatarMedium", "avatarLarger", "avatarThumb"]
        .iter()
        .filter_map(|size| json.pointer(&format!("/data/user/{size}"))?.as_str())
        .find(|url| url.starts_with("https://"))
        .map(str::to_owned)
}

/// What TikTok's site says about an account and its room.
async fn account(http: &reqwest::Client, user: &str) -> Result<serde_json::Value, String> {
    let url = format!(
        "{WEB}api-live/user/room?aid=1988&app_name=tiktok_web&device_platform=web_pc&app_language=en&browser_language=en-US&region=US&user_is_login=false&sourceType=54&staleTime=600000&uniqueId={}",
        urlencode(user)
    );
    let resp = http
        .get(url)
        .header("Referer", WEB)
        .send()
        .await
        .map_err(|e| format!("Couldn't reach TikTok: {e}"))?;
    let status = resp.status().as_u16();
    if status == 403 || status == 429 {
        return Err(format!("TikTok is limiting requests (HTTP {status})"));
    }
    resp.json()
        .await
        .map_err(|e| format!("Unexpected answer from TikTok: {e}"))
}

fn room_from_json(json: &serde_json::Value, user: &str) -> Result<Option<String>, String> {
    match json.get("statusCode").and_then(|v| v.as_i64()) {
        Some(0) => {}
        Some(19881007) => return Err(format!("No TikTok account @{user}")),
        Some(code) => return Err(format!("TikTok answered with code {code}")),
        None => return Err("Unexpected answer from TikTok".into()),
    }
    let room = json
        .pointer("/data/user/roomId")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let status = json
        .pointer("/data/liveRoom/status")
        .or_else(|| json.pointer("/data/user/status"))
        .and_then(|v| v.as_i64());
    Ok((!room.is_empty() && room != "0" && status == Some(2)).then(|| room.to_string()))
}

/// The anonymous visitor cookie the feed requires (TikTok sometimes leaves it out; ask a few times).
async fn ttwid(http: &reqwest::Client) -> Result<String, String> {
    for _ in 0..6 {
        let resp = http
            .get(WEB)
            .send()
            .await
            .map_err(|e| format!("Couldn't reach TikTok: {e}"))?;
        let found = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|v| v.strip_prefix("ttwid="))
            .and_then(|v| v.split(';').next())
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if let Some(t) = found {
            return Ok(t);
        }
        tokio::time::sleep(Duration::from_millis(750)).await;
    }
    Err("TikTok didn't hand out a visitor cookie".into())
}

fn ws_url(room: &str) -> String {
    let rtt = format!("{:.3}", 100.0 + rand::random::<f64>() * 100.0);
    let hb = HEARTBEAT.as_millis().to_string();
    let params: [(&str, &str); 26] = [
        ("version_code", "180800"),
        ("device_platform", "web"),
        ("cookie_enabled", "true"),
        ("screen_width", "1920"),
        ("screen_height", "1080"),
        ("browser_language", "en-US"),
        ("browser_platform", "Win32"),
        ("browser_name", "Mozilla"),
        ("browser_version", "5.0 (Windows)"),
        ("browser_online", "true"),
        ("tz_name", "Etc/UTC"),
        ("app_name", "tiktok_web"),
        ("sup_ws_ds_opt", "1"),
        ("update_version_code", "2.0.0"),
        ("compress", "gzip"),
        ("webcast_language", "en"),
        ("ws_direct", "1"),
        ("aid", "1988"),
        ("live_id", "12"),
        ("app_language", "en"),
        ("client_enter", "1"),
        ("room_id", room),
        ("identity", "audience"),
        ("history_comment_count", "6"),
        ("last_rtt", &rtt),
        ("heartbeat_duration", &hb),
    ];
    let q: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect();
    format!("{WS_HOST}/webcast/im/ws_proxy/ws_reuse_supplement/?{}&resp_content_type=protobuf&did_rule=3", q.join("&"))
}

fn frame(kind: &str, payload: Vec<u8>, log_id: i64) -> Vec<u8> {
    proto::PushFrame {
        log_id,
        payload_encoding: "pb".into(),
        payload_type: kind.into(),
        payload,
    }
    .encode_to_vec()
}

async fn session(room: &str, ttwid: &str, sink: &Sink) -> End {
    let Ok(room_num) = room.parse::<u64>() else {
        return End::Dropped(format!("odd room id {room}"));
    };
    let mut req = match ws_url(room).into_client_request() {
        Ok(r) => r,
        Err(e) => return End::Dropped(e.to_string()),
    };
    for (k, v) in [
        ("User-Agent", USER_AGENT.to_string()),
        ("Referer", WEB.to_string()),
        ("Origin", "https://www.tiktok.com".into()),
        ("Cookie", format!("ttwid={ttwid}")),
    ] {
        if let Ok(v) = HeaderValue::from_str(&v) {
            req.headers_mut().insert(k, v);
        }
    }
    let ws = match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => ws,
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            let msg = resp
                .headers()
                .get("Handshake-Msg")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            return if msg == "DEVICE_BLOCKED" {
                End::Blocked(
                    "TikTok is blocking this connection for now; trying again in 5 minutes".into(),
                )
            } else {
                End::Dropped(format!(
                    "TikTok refused the connection (HTTP {} {msg})",
                    resp.status()
                ))
            };
        }
        Err(e) => return End::Dropped(e.to_string()),
    };
    let (mut write, mut read) = ws.split();
    let heartbeat = frame(
        "hb",
        proto::Heartbeat { room_id: room_num }.encode_to_vec(),
        0,
    );
    let enter = frame(
        "im_enter_room",
        proto::EnterRoom {
            room_id: room_num as i64,
            live_id: 12,
            identity: "audience".into(),
            filter_welcome_msg: "0".into(),
        }
        .encode_to_vec(),
        0,
    );
    if write
        .send(Message::Binary(heartbeat.clone().into()))
        .await
        .is_err()
        || write.send(Message::Binary(enter.into())).await.is_err()
    {
        return End::Dropped("couldn't join the room".into());
    }
    if !sink.send(Event::Connected {
        room_id: room.to_string(),
    }) {
        return End::Gone;
    }
    let mut beat = tokio::time::interval(HEARTBEAT);
    beat.tick().await;
    let stale = tokio::time::sleep(STALE);
    tokio::pin!(stale);
    loop {
        tokio::select! {
            _ = beat.tick() => {
                if write.send(Message::Binary(heartbeat.clone().into())).await.is_err() {
                    return End::Dropped("heartbeat failed".into());
                }
            }
            () = &mut stale => return End::Dropped("no data for a minute".into()),
            msg = read.next() => {
                stale.as_mut().reset(tokio::time::Instant::now() + STALE);
                let data = match msg {
                    Some(Ok(Message::Binary(d))) => d,
                    Some(Ok(Message::Ping(p))) => {
                        let _ = write.send(Message::Pong(p)).await;
                        continue;
                    }
                    Some(Ok(Message::Close(_))) | None => return End::Dropped("TikTok closed the connection".into()),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return End::Dropped(e.to_string()),
                };
                let Ok(f) = proto::PushFrame::decode(&data[..]) else { continue };
                if f.payload_type != "msg" {
                    continue;
                }
                let Some(body) = gunzip(&f.payload) else { continue };
                let Ok(resp) = proto::Response::decode(&body[..]) else { continue };
                if resp.needs_ack && !resp.internal_ext.is_empty() {
                    let _ = write.send(Message::Binary(frame("ack", resp.internal_ext.into_bytes(), f.log_id).into())).await;
                }
                let mut ended = false;
                let mut queued = false;
                for m in &resp.messages {
                    if let Some(ev) = decode(&m.method, &m.payload) {
                        if ev == Event::LiveEnded {
                            ended = true;
                        } else {
                            if !sink.send_inner(ev, false) {
                                return End::Gone;
                            }
                            queued = true;
                        }
                    }
                }
                if queued {
                    (sink.notify)();
                }
                if ended {
                    return End::LiveEnded;
                }
            }
        }
    }
}

/// The payload, un-gzipped when it is gzipped.
fn gunzip(data: &[u8]) -> Option<Vec<u8>> {
    if data.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::with_capacity(data.len() * 4);
        flate2::read::GzDecoder::new(data)
            .read_to_end(&mut out)
            .ok()?;
        Some(out)
    } else {
        Some(data.to_vec())
    }
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_lookup_reads_live_and_offline_answers() {
        let live = serde_json::json!({"statusCode": 0, "data": {"user": {"roomId": "7300000000000000001", "status": 2}, "liveRoom": {"status": 2}}});
        assert_eq!(
            room_from_json(&live, "x").unwrap().as_deref(),
            Some("7300000000000000001")
        );
        let offline =
            serde_json::json!({"statusCode": 0, "data": {"user": {"roomId": "", "status": 4}}});
        assert_eq!(room_from_json(&offline, "x").unwrap(), None);
        let missing = serde_json::json!({"statusCode": 19881007});
        let err = room_from_json(&missing, "nobody").unwrap_err();
        assert!(err.starts_with("No TikTok account"));
        assert!(err.contains("@nobody"));
    }

    #[test]
    fn a_mixed_case_handle_is_retried_lowercased_when_it_isnt_found() {
        // TikTok's lookup wants the canonical lowercase username; the exact handle isn't found.
        let missing = serde_json::json!({"statusCode": 19881007});
        assert!(is_not_found(&missing));
        assert_eq!(
            retry_handle("Flowerrgurl88", true).as_deref(),
            Some("flowerrgurl88")
        );
        // Already lowercase: nothing to retry.
        assert_eq!(retry_handle("flowerrgurl88", true), None);
        // Found, or any other answer: no retry.
        assert_eq!(retry_handle("Flowerrgurl88", false), None);
        assert!(!is_not_found(&serde_json::json!({"statusCode": 0})));
    }

    #[test]
    fn the_profile_picture_is_found_and_nothing_else_is_taken_for_one() {
        let some = serde_json::json!({"data": {"user": {"avatarThumb": "https://p16.tiktokcdn.com/s.webp", "avatarMedium": "https://p16.tiktokcdn.com/m.webp"}}});
        assert_eq!(
            picture_from_json(&some).as_deref(),
            Some("https://p16.tiktokcdn.com/m.webp")
        );
        let odd =
            serde_json::json!({"data": {"user": {"avatarMedium": "", "avatarThumb": "file:///c"}}});
        assert_eq!(picture_from_json(&odd), None);
        assert_eq!(picture_from_json(&serde_json::json!({})), None);
    }

    #[test]
    fn frames_round_trip_and_gzip_is_undone() {
        let f = frame("hb", proto::Heartbeat { room_id: 42 }.encode_to_vec(), 7);
        let back = proto::PushFrame::decode(&f[..]).unwrap();
        assert_eq!((back.payload_type.as_str(), back.log_id), ("hb", 7));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, b"hello").unwrap();
        assert_eq!(gunzip(&gz.finish().unwrap()).unwrap(), b"hello");
        assert_eq!(gunzip(b"plain").unwrap(), b"plain");
    }

    #[test]
    fn messages_decode_into_events() {
        let user = proto::User {
            id: 1,
            nickname: "Kel".into(),
            avatar: None,
            unique_id: "kelbolive".into(),
        };
        let chat = proto::Chat {
            user: Some(user.clone()),
            comment: "gg".into(),
            identity: Some(proto::Identity {
                moderator: true,
                ..Default::default()
            }),
        };
        match decode("WebcastChatMessage", &chat.encode_to_vec()) {
            Some(Event::Chat { viewer, text }) => {
                assert!(viewer.moderator && text == "gg" && viewer.display() == "Kel")
            }
            other => panic!("{other:?}"),
        }
        let gift = proto::Gift {
            gift_id: 5655,
            repeat_count: 3,
            user: Some(user),
            repeat_end: 0,
            group_id: 9,
            details: Some(proto::GiftDetails {
                gift_type: 1,
                diamonds: 1,
                name: "Rose".into(),
                image: Some(proto::Image {
                    urls: vec!["https://p16-webcast.tiktokcdn.com/rose.webp".into()],
                }),
                icon: None,
            }),
        };
        match decode("WebcastGiftMessage", &gift.encode_to_vec()) {
            Some(Event::Gift {
                gift,
                count,
                streak_done,
                ..
            }) => {
                assert_eq!(
                    (gift.name.as_str(), gift.diamonds, count, streak_done),
                    ("Rose", 1, 3, false)
                );
                assert!(gift.image_url.ends_with("rose.webp"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            decode(
                "WebcastControlMessage",
                &proto::Control { action: 3 }.encode_to_vec()
            ),
            Some(Event::LiveEnded)
        );
        assert_eq!(decode("WebcastSomethingElse", b""), None);
    }

    #[test]
    fn reconnect_backoff_is_jittered_but_within_one_to_thirty_seconds() {
        for attempt in 0..=12 {
            for seed in [0, 1, 7, 999_999_999, u32::MAX] {
                let secs = backoff_delay(attempt, seed).as_secs();
                assert!(
                    (1..=30).contains(&secs),
                    "attempt {attempt}, seed {seed}: {secs} s"
                );
            }
        }
        // Below the cap the clock seed can lengthen the delay...
        assert_eq!(backoff_delay(4, 0).as_secs(), 16);
        assert!(backoff_delay(4, 3).as_secs() > 16);
        // ...but the delay never exceeds 30 s.
        assert_eq!(backoff_delay(12, u32::MAX).as_secs(), 30);
    }

    #[test]
    fn full_event_queue_drops_new_events_without_extra_repaints() {
        let (tx, mut rx) = mpsc::channel(2);
        let wakes = Arc::new(AtomicU64::new(0));
        let woken = wakes.clone();
        let sink = Sink {
            tx,
            notify: Arc::new(move || {
                woken.fetch_add(1, Ordering::Relaxed);
            }),
            dropped: AtomicU64::new(0),
        };
        assert!(sink.send(Event::Waiting));
        assert!(sink.send(Event::Waiting));
        // The queue is full: the new event is dropped and doesn't wake the UI again.
        assert!(sink.send(Event::Waiting));
        assert_eq!(sink.dropped.load(Ordering::Relaxed), 1);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_ok());
        // The room being gone still reports itself to the caller.
        drop(rx);
        assert!(!sink.send(Event::Waiting));
    }
}
