//! Behaviour through the C ABI with real obs-websocket clients (tungstenite) on loopback.

use std::ffi::{c_char, c_void, CStr, CString};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_remote::{auth_response, intent};
use ferrous_remote_ffi::*;
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

// ------------------------------------------------------------------------------------ helpers

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    let p = ferrous_remote_last_error();
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

unsafe extern "C" fn wake(user: *mut c_void) {
    (*(user as *const AtomicUsize)).fetch_add(1, SeqCst);
}

struct Srv {
    h: *mut FerrousRemote,
    wakes: Arc<AtomicUsize>,
}
unsafe impl Send for Srv {}
unsafe impl Sync for Srv {}

impl Srv {
    fn start(cfg: Value) -> Srv {
        let wakes = Arc::new(AtomicUsize::new(0));
        let user = Arc::as_ptr(&wakes) as *mut c_void;
        let cfg = c(&cfg.to_string());
        let h = unsafe { ferrous_remote_start(cfg.as_ptr(), Some(wake), user) };
        assert!(!h.is_null(), "start failed: {}", last_error());
        Srv { h, wakes }
    }

    fn running(cfg: Value) -> Srv {
        let s = Srv::start(cfg);
        s.wait_state(FERROUS_REMOTE_STATE_RUNNING);
        s
    }

    fn state(&self) -> i32 {
        unsafe { ferrous_remote_poll_state(self.h) }
    }

    fn wait_state(&self, want: i32) {
        let t = Instant::now();
        while self.state() != want {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "state stuck at {} (wanted {want}): {}",
                self.state(),
                self.status()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn status_text(&self) -> String {
        let mut out: *mut c_char = std::ptr::null_mut();
        assert_eq!(unsafe { ferrous_remote_status_json(self.h, &mut out) }, 0);
        take(out)
    }

    fn status(&self) -> Value {
        serde_json::from_str(&self.status_text()).unwrap()
    }

    fn port(&self) -> u16 {
        self.status()["port"].as_u64().unwrap() as u16
    }

    /// Waits for the client count to settle (a closed connection's slot is released by its own
    /// thread, so it can lag the client seeing the failure by a few milliseconds).
    fn wait_clients(&self, want: u64) {
        let t = Instant::now();
        while self.status()["clients"].as_u64() != Some(want) {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "clients stuck at {} (wanted {want})",
                self.status()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Polls until a call arrives (or the timeout passes).
    fn next_call(&self, within: Duration) -> Option<(u64, Value)> {
        let t = Instant::now();
        loop {
            let mut out = [FerrousRemoteCall {
                struct_size: 0,
                reserved: 0,
                call_id: 0,
                request_json: std::ptr::null_mut(),
            }];
            let n = unsafe {
                ferrous_remote_poll_call(self.h, out.as_mut_ptr(), 1, std::ptr::null_mut())
            };
            assert!(n >= 0, "{}", last_error());
            if n == 1 {
                let v = serde_json::from_str(&take(out[0].request_json)).unwrap();
                return Some((out[0].call_id, v));
            }
            if t.elapsed() > within {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn reply(&self, id: u64, v: Value) -> i32 {
        let r = c(&v.to_string());
        unsafe { ferrous_remote_reply(self.h, id, r.as_ptr()) }
    }

    fn emit(&self, name: &str, intent: u64, data: Value) -> i32 {
        let (n, d) = (c(name), c(&data.to_string()));
        unsafe { ferrous_remote_emit(self.h, n.as_ptr(), intent, d.as_ptr()) }
    }

    /// A host thread answering every call with `f` until `stop` is set.
    fn host(
        self: &Arc<Self>,
        stop: Arc<AtomicBool>,
        f: fn(&Value) -> Value,
    ) -> std::thread::JoinHandle<()> {
        let s = self.clone();
        std::thread::spawn(move || {
            while !stop.load(SeqCst) {
                if let Some((id, call)) = s.next_call(Duration::from_millis(20)) {
                    s.reply(id, f(&call));
                }
            }
        })
    }
}

fn take(p: *mut c_char) -> String {
    assert!(!p.is_null());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string();
    unsafe { ferrous_remote_string_free(p) };
    s
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

fn connect(port: u16) -> Ws {
    let mut req = format!("ws://127.0.0.1:{port}")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static("obswebsocket.json"),
    );
    let (ws, _) = tungstenite::connect(req).unwrap();
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    }
    ws
}

fn set_timeout(ws: &Ws, d: Duration) {
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(d)).unwrap();
    }
}

fn read_json(ws: &mut Ws) -> Value {
    loop {
        if let Message::Text(t) = ws.read().unwrap() {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::text(v.to_string())).unwrap();
}

/// Connects and identifies (with the password if given); returns the client.
fn identified(port: u16, password: Option<&str>, subscriptions: Option<u64>) -> Ws {
    let mut ws = connect(port);
    let hello = read_json(&mut ws);
    assert_eq!(hello["op"], 0);
    let mut d = json!({"rpcVersion": 1});
    if let Some(pw) = password {
        let a = &hello["d"]["authentication"];
        d["authentication"] = json!(auth_response(
            pw,
            a["salt"].as_str().unwrap(),
            a["challenge"].as_str().unwrap()
        ));
    } else {
        assert!(
            hello["d"].get("authentication").is_none(),
            "no password, no challenge"
        );
    }
    if let Some(s) = subscriptions {
        d["eventSubscriptions"] = json!(s);
    }
    send(&mut ws, json!({"op": 1, "d": d}));
    assert_eq!(read_json(&mut ws)["op"], 2);
    ws
}

fn request(ws: &mut Ws, rt: &str, id: &str, data: Value) -> Value {
    send(
        ws,
        json!({"op": 6, "d": {"requestType": rt, "requestId": id, "requestData": data}}),
    );
    read_json(ws)
}

fn drop_srv(s: Srv) {
    unsafe { ferrous_remote_free(s.h) };
}

/// A CA and a `localhost` leaf signed by it, written to a fresh temp directory for one test. The
/// directory (and the private key in it) is removed when this drops; nothing is committed.
struct TlsFiles {
    dir: std::path::PathBuf,
    cert: std::path::PathBuf,
    key: std::path::PathBuf,
}

impl TlsFiles {
    fn generate(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ferrous-remote-ffi-tls-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::DigitalSignature,
        ];
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Ferrous remote test CA");
        let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();

        let key = rcgen::KeyPair::generate().unwrap();
        let mut leaf = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        leaf.distinguished_name
            .push(rcgen::DnType::CommonName, "localhost");
        let cert = leaf.signed_by(&key, &ca).unwrap();

        let (cert_path, key_path) = (dir.join("cert.pem"), dir.join("key.pem"));
        std::fs::write(&cert_path, cert.pem()).unwrap();
        std::fs::write(&key_path, key.serialize_pem()).unwrap();
        Self {
            dir,
            cert: cert_path,
            key: key_path,
        }
    }

    /// The `tls` object of a start config, as JSON.
    fn json(&self) -> Value {
        json!({"cert_pem": self.cert.to_string_lossy(), "key_pem": self.key.to_string_lossy()})
    }
}

impl Drop for TlsFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ------------------------------------------------------------------------------------ preamble

#[test]
fn abi_version_and_version_string() {
    assert_eq!(ferrous_remote_abi_version(), 0x0001_0000);
    let v = unsafe { CStr::from_ptr(ferrous_remote_version_string()) }
        .to_str()
        .unwrap();
    assert!(v.contains("ferrous-remote-ffi"));
}

#[test]
fn success_does_not_clear_last_error() {
    assert_eq!(
        unsafe { ferrous_remote_stop(std::ptr::null_mut()) },
        FERROUS_REMOTE_E_INVALID
    );
    let before = last_error();
    assert!(!before.is_empty());
    let s = Srv::running(json!({"port": 0}));
    assert_eq!(
        last_error(),
        before,
        "start and status succeed without clearing it"
    );
    drop_srv(s);
}

#[test]
fn struct_layout_is_stable() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(std::mem::size_of::<FerrousRemoteCall>(), 24);
    assert_eq!(
        std::mem::align_of::<FerrousRemoteCall>(),
        std::mem::align_of::<u64>()
    );
}

// -------------------------------------------------------------------------------- lifecycle

#[test]
fn starts_without_a_password_and_reports_status() {
    let s = Srv::start(json!({"port": 0}));
    s.wait_state(FERROUS_REMOTE_STATE_RUNNING);
    let st = s.status();
    assert_eq!(st["state"], "running");
    assert_ne!(st["port"], 0, "the bound port, not the requested 0");
    assert_eq!(
        (
            st["clients"].as_u64(),
            st["allow_network"].as_bool(),
            st["has_password"].as_bool()
        ),
        (Some(0), Some(false), Some(false))
    );
    assert!(st["last_error"].is_null());
    assert_eq!(st["tls"], false, "plain ws:// is the default");
    let mut ws = identified(s.port(), None, None);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.status()["clients"], 1);
    let _ = ws.close(None);
    drop_srv(s);
}

#[test]
fn start_returns_before_the_bind_and_wakes_the_host() {
    let s = Srv::start(json!({"port": 0}));
    // Whatever the state is right now, it is a valid one, and RUNNING wakes the host.
    assert!((0..=1).contains(&s.state()));
    s.wait_state(FERROUS_REMOTE_STATE_RUNNING);
    assert!(s.wakes.load(SeqCst) >= 1, "RUNNING posts a wake-up");
    drop_srv(s);
}

#[test]
fn password_handshake_succeeds_and_fails() {
    let s = Srv::running(json!({"port": 0, "password": "hunter2"}));
    assert_eq!(s.status()["has_password"], true);
    let mut ok = identified(s.port(), Some("hunter2"), None);
    let _ = ok.close(None);

    let mut bad = connect(s.port());
    let hello = read_json(&mut bad);
    assert!(hello["d"]["authentication"]["challenge"].is_string());
    send(
        &mut bad,
        json!({"op": 1, "d": {"rpcVersion": 1, "authentication": "wrong"}}),
    );
    loop {
        match bad.read() {
            Ok(Message::Close(Some(f))) => {
                assert_eq!(u16::from(f.code), 4009);
                break;
            }
            Ok(_) => continue,
            Err(e) => panic!("expected a close frame, got {e}"),
        }
    }
    drop_srv(s);
}

#[test]
fn network_access_without_a_password_is_refused() {
    for cfg in [
        json!({"allow_network": true}),
        json!({"allow_network": true, "password": null}),
        json!({"allow_network": true, "password": ""}),
    ] {
        let cfg = c(&cfg.to_string());
        let h = unsafe { ferrous_remote_start(cfg.as_ptr(), None, std::ptr::null_mut()) };
        assert!(h.is_null());
        assert!(
            last_error().contains("password is required"),
            "{}",
            last_error()
        );
    }
    let s = Srv::running(json!({"port": 0, "allow_network": true, "password": "pw"}));
    assert_eq!(s.status()["allow_network"], true);
    drop_srv(s);
}

#[test]
fn bind_failure_comes_back_through_the_poll() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let s = Srv::start(json!({"port": port, "password": "s3cr3t-pw-xyz"}));
    s.wait_state(FERROUS_REMOTE_STATE_FAILED);
    let st = s.status();
    assert_eq!(st["state"], "failed");
    assert!(
        st["last_error"].as_str().is_some_and(|e| !e.is_empty()),
        "{st}"
    );
    assert!(!s.status_text().contains("s3cr3t-pw-xyz"));
    assert!(s.wakes.load(SeqCst) >= 1, "FAILED wakes the host too");
    assert_eq!(
        s.emit("X", intent::GENERAL, json!({})),
        FERROUS_REMOTE_E_NOT_RUNNING
    );
    // Stop and free are safe on a failed server, twice.
    assert_eq!(unsafe { ferrous_remote_stop(s.h) }, 0);
    assert_eq!(unsafe { ferrous_remote_stop(s.h) }, 0);
    assert_eq!(
        s.state(),
        FERROUS_REMOTE_STATE_FAILED,
        "a failed start stays failed"
    );
    drop_srv(s);
}

// ------------------------------------------------------------------------------------------- tls

#[test]
fn tls_config_binds_wss_and_never_falls_back() {
    let files = TlsFiles::generate("serve");
    let s = Srv::running(json!({"port": 0, "tls": files.json()}));
    let st = s.status();
    assert_eq!(st["state"], "running");
    assert_eq!(st["tls"], true, "the status says which scheme is bound");

    // A plain ws:// client is not served on a TLS port: it fails during the handshake, before Hello.
    let req = format!("ws://127.0.0.1:{}", s.port())
        .into_client_request()
        .unwrap();
    match tungstenite::connect(req) {
        Err(_) => {}
        Ok((mut ws, _)) => {
            let got = ws.read();
            panic!("plain ws:// was accepted on a TLS port (read {got:?})");
        }
    }
    s.wait_clients(0);
    assert_eq!(
        s.status()["clients"],
        0,
        "no slot is held by a failed handshake"
    );
    drop_srv(s);
}

#[test]
fn tls_start_failure_is_reported_and_never_downgrades() {
    let files = TlsFiles::generate("bad");
    let missing = files.dir.join("missing.pem");
    let cfg = json!({"port": 0, "password": "s3cr3t-pw-xyz", "tls": {
        "cert_pem": missing.to_string_lossy(), "key_pem": files.key.to_string_lossy()
    }});
    let s = Srv::start(cfg);
    s.wait_state(FERROUS_REMOTE_STATE_FAILED);
    let st = s.status();
    assert_eq!(st["tls"], true);
    let err = st["last_error"].as_str().unwrap_or_default();
    assert!(
        err.contains("TLS") && err.contains("missing.pem"),
        "the failure names TLS and the file: {st}"
    );
    assert!(s.wakes.load(SeqCst) >= 1, "FAILED wakes the host");
    assert!(!s.status_text().contains("s3cr3t-pw-xyz"));

    // A file that is not a certificate.
    let garbage = files.dir.join("garbage.pem");
    std::fs::write(&garbage, b"-----BEGIN CERTIFICATE-----\nnope\n").unwrap();
    let s = Srv::start(json!({"port": 0, "tls": {
        "cert_pem": garbage.to_string_lossy(), "key_pem": files.key.to_string_lossy()
    }}));
    s.wait_state(FERROUS_REMOTE_STATE_FAILED);
    let err = s.status()["last_error"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(err.contains("TLS"), "{err}");
    drop_srv(s);
}

#[test]
fn tls_config_shape_is_validated_and_null_is_plain_ws() {
    let bad = [
        json!({"tls": "cert.pem"}),
        json!({"tls": 1}),
        json!({"tls": []}),
        json!({"tls": {}}),
        json!({"tls": {"cert_pem": "a.pem"}}),
        json!({"tls": {"key_pem": "a.pem"}}),
        json!({"tls": {"cert_pem": 5, "key_pem": "b.pem"}}),
        json!({"tls": {"cert_pem": "a.pem", "key_pem": ""}}),
        json!({"tls": {"cert_pem": "a.pem", "key_pem": "b.pem", "extra": 1}}),
    ];
    for cfg in bad {
        let cfg = c(&cfg.to_string());
        let h = unsafe { ferrous_remote_start(cfg.as_ptr(), None, std::ptr::null_mut()) };
        assert!(h.is_null(), "{cfg:?} started");
        assert!(last_error().contains("tls"), "{cfg:?}: {}", last_error());
    }
    // Explicit null keeps plain ws:// and says so in the status.
    let s = Srv::running(json!({"port": 0, "tls": null}));
    assert_eq!(s.status()["tls"], false);
    drop_srv(s);
}

#[test]
fn status_never_contains_the_password() {
    let pw = "correct-horse-battery-staple";
    let s = Srv::running(json!({"port": 0, "password": pw}));
    let mut ws = identified(s.port(), Some(pw), None);
    let text = s.status_text();
    assert!(!text.contains(pw));
    assert!(!last_error().contains(pw));
    let _ = ws.close(None);
    drop_srv(s);
}

#[test]
fn stop_closes_clients_and_silences_the_wake() {
    let s = Srv::running(json!({"port": 0}));
    let port = s.port();
    let mut a = identified(port, None, None);
    let mut b = identified(port, None, None);
    assert_eq!(unsafe { ferrous_remote_stop(s.h) }, 0);
    assert_eq!(s.state(), FERROUS_REMOTE_STATE_STOPPED);
    let wakes = s.wakes.load(SeqCst);
    // Both clients see the connection end promptly.
    for ws in [&mut a, &mut b] {
        set_timeout(ws, Duration::from_secs(3));
        let t = Instant::now();
        while let Ok(Message::Text(_) | Message::Ping(_) | Message::Pong(_)) = ws.read() {}
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "client closed in {:?}",
            t.elapsed()
        );
    }
    assert!(
        TcpStream::connect_timeout(
            &format!("127.0.0.1:{port}").parse().unwrap(),
            Duration::from_millis(500)
        )
        .is_err(),
        "the listener is closed"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        s.wakes.load(SeqCst),
        wakes,
        "no wake-up after stop returned"
    );
    assert_eq!(
        s.emit("X", intent::GENERAL, json!({})),
        FERROUS_REMOTE_E_NOT_RUNNING
    );
    drop_srv(s);
}

#[test]
fn stop_answers_calls_that_are_waiting() {
    let s = Srv::running(json!({"port": 0}));
    let mut ws = identified(s.port(), None, None);
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "GetVersion", "requestId": "w"}}),
    );
    s.next_call(Duration::from_secs(3)).expect("queued"); // handed to the host, never answered
    let t = Instant::now();
    assert_eq!(unsafe { ferrous_remote_stop(s.h) }, 0);
    let r = read_json(&mut ws);
    assert_eq!(r["d"]["requestStatus"]["code"], 500);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    drop_srv(s);
}

#[test]
fn free_twice_and_use_after_free_are_errors_not_crashes() {
    let s = Srv::running(json!({"port": 0}));
    let h = s.h;
    unsafe { ferrous_remote_free(h) };
    unsafe { ferrous_remote_free(h) };
    assert_eq!(unsafe { ferrous_remote_stop(h) }, FERROUS_REMOTE_E_INVALID);
    assert_eq!(
        unsafe { ferrous_remote_poll_state(h) },
        FERROUS_REMOTE_E_INVALID
    );
    let mut out: *mut c_char = std::ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_remote_status_json(h, &mut out) },
        FERROUS_REMOTE_E_INVALID
    );
    unsafe { ferrous_remote_free(std::ptr::null_mut()) };
}

#[test]
fn client_cap_is_enforced() {
    let s = Srv::running(json!({"port": 0}));
    let mut clients: Vec<Ws> = (0..8).map(|_| identified(s.port(), None, None)).collect();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.status()["clients"], 8);
    // The ninth connection is dropped by the server before the handshake completes.
    let ninth = std::panic::catch_unwind(|| {
        let mut req = format!("ws://127.0.0.1:{}", s.port())
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static("obswebsocket.json"),
        );
        match tungstenite::connect(req) {
            Err(_) => true,
            Ok((mut ws, _)) => {
                set_timeout(&ws, Duration::from_secs(2));
                // If the handshake raced through, the connection must still end without a Hello being served.
                !matches!(ws.read(), Ok(Message::Text(_)))
            }
        }
    });
    assert!(ninth.unwrap(), "a ninth client was served");
    assert_eq!(s.status()["clients"], 8);
    for ws in &mut clients {
        let _ = ws.close(None);
    }
    drop_srv(s);
}

// ------------------------------------------------------------------------------------ requests

#[test]
fn request_reaches_the_host_and_the_reply_reaches_the_client() {
    let s = Arc::new(Srv::running(json!({"port": 0})));
    let mut ws = identified(s.port(), None, None);
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "SetCurrentProgramScene", "requestId": "r1", "requestData": {"sceneName": "BRB"}}}),
    );
    let (id, call) = s
        .next_call(Duration::from_secs(3))
        .expect("the request is queued");
    assert_eq!(call["requestType"], "SetCurrentProgramScene");
    assert_eq!(call["requestData"]["sceneName"], "BRB");
    assert!(
        s.wakes.load(SeqCst) >= 2,
        "a queued request wakes the host (RUNNING was the first)"
    );
    assert_eq!(
        s.reply(id, json!({"ok": true, "data": {"sceneName": "BRB"}})),
        0
    );
    let r = read_json(&mut ws);
    assert_eq!(
        (r["op"].as_u64(), r["d"]["requestId"].as_str()),
        (Some(7), Some("r1"))
    );
    assert_eq!(
        r["d"]["requestStatus"],
        json!({"result": true, "code": 100})
    );
    assert_eq!(r["d"]["responseData"]["sceneName"], "BRB");

    // An error reply carries its code and comment.
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "StartStream", "requestId": "r2"}}),
    );
    let (id, call) = s.next_call(Duration::from_secs(3)).unwrap();
    assert_eq!(
        call["requestData"],
        json!({}),
        "a request without data gets {{}}"
    );
    assert_eq!(
        s.reply(
            id,
            json!({"ok": false, "code": 401, "comment": "not allowed"})
        ),
        0
    );
    let r = read_json(&mut ws);
    assert_eq!(
        r["d"]["requestStatus"],
        json!({"result": false, "code": 401, "comment": "not allowed"})
    );

    // "ok": true without data is a bare success.
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "SaveReplayBuffer", "requestId": "r3"}}),
    );
    let (id, _) = s.next_call(Duration::from_secs(3)).unwrap();
    assert_eq!(s.reply(id, json!({"ok": true})), 0);
    let r = read_json(&mut ws);
    assert_eq!(r["d"]["requestStatus"]["code"], 100);
    assert!(r["d"].get("responseData").is_none());
    drop(ws);
    drop_srv(Arc::try_unwrap(s).ok().unwrap());
}

#[test]
fn batches_are_served_one_call_at_a_time() {
    let s = Arc::new(Srv::running(json!({"port": 0})));
    let stop = Arc::new(AtomicBool::new(false));
    let host = s.host(
        stop.clone(),
        |call| json!({"ok": true, "data": {"echo": call["requestType"]}}),
    );
    let mut ws = identified(s.port(), None, None);
    send(
        &mut ws,
        json!({"op": 8, "d": {"requestId": "b", "requests": [
        {"requestType": "A"}, {"requestType": "B"}, {"requestType": "C"}]}}),
    );
    let r = read_json(&mut ws);
    let names: Vec<_> = r["d"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["responseData"]["echo"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["A", "B", "C"]);
    stop.store(true, SeqCst);
    host.join().unwrap();
    drop(ws);
    drop_srv(Arc::try_unwrap(s).ok().unwrap());
}

#[test]
fn many_clients_all_get_their_own_answers() {
    let s = Arc::new(Srv::running(json!({"port": 0})));
    let stop = Arc::new(AtomicBool::new(false));
    let host = s.host(
        stop.clone(),
        |call| json!({"ok": true, "data": {"n": call["requestData"]["n"]}}),
    );
    let port = s.port();
    let clients: Vec<_> = (0..4)
        .map(|k| {
            std::thread::spawn(move || {
                let mut ws = identified(port, None, None);
                for i in 0..20 {
                    let n = k * 100 + i;
                    let r = request(&mut ws, "Echo", &format!("{n}"), json!({"n": n}));
                    assert_eq!(r["d"]["requestId"], format!("{n}"));
                    assert_eq!(r["d"]["responseData"]["n"], n);
                }
            })
        })
        .collect();
    for c in clients {
        c.join().unwrap();
    }
    stop.store(true, SeqCst);
    host.join().unwrap();
    drop_srv(Arc::try_unwrap(s).ok().unwrap());
}

#[test]
fn an_unanswered_call_times_out_after_five_seconds_with_a_500() {
    let s = Srv::running(json!({"port": 0}));
    let mut ws = identified(s.port(), None, None);
    let t = Instant::now();
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "GetStats", "requestId": "slow"}}),
    );
    let (id, _) = s.next_call(Duration::from_secs(3)).expect("queued"); // the host takes it and goes quiet
    let r = read_json(&mut ws);
    let waited = t.elapsed();
    assert_eq!(r["d"]["requestId"], "slow");
    assert_eq!(r["d"]["requestStatus"]["code"], 500);
    assert_eq!(
        r["d"]["requestStatus"]["comment"],
        "the app did not handle the request"
    );
    assert!(
        waited >= Duration::from_millis(4900) && waited < Duration::from_secs(8),
        "answered after {waited:?}"
    );
    assert_eq!(
        s.reply(id, json!({"ok": true})),
        FERROUS_REMOTE_E_UNKNOWN_CALL,
        "too late"
    );
    assert_eq!(s.status()["pending_calls"], 0);
    // The connection is still usable.
    let host_stop = Arc::new(AtomicBool::new(false));
    let s = Arc::new(s);
    let h = s.host(host_stop.clone(), |_| json!({"ok": true}));
    assert_eq!(
        request(&mut ws, "GetStats", "again", json!({}))["d"]["requestStatus"]["code"],
        100
    );
    host_stop.store(true, SeqCst);
    h.join().unwrap();
    drop(ws);
    drop_srv(Arc::try_unwrap(s).ok().unwrap());
}

#[test]
fn replying_to_an_unknown_or_answered_call_is_an_error_not_a_panic() {
    let s = Srv::running(json!({"port": 0}));
    assert_eq!(
        s.reply(424242, json!({"ok": true})),
        FERROUS_REMOTE_E_UNKNOWN_CALL
    );
    assert_eq!(
        s.reply(0, json!({"ok": true})),
        FERROUS_REMOTE_E_UNKNOWN_CALL
    );
    assert_eq!(
        s.reply(u64::MAX, json!({"ok": true})),
        FERROUS_REMOTE_E_UNKNOWN_CALL
    );
    let mut ws = identified(s.port(), None, None);
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "X", "requestId": "1"}}),
    );
    let (id, _) = s.next_call(Duration::from_secs(3)).unwrap();
    assert_eq!(s.reply(id, json!({"ok": true})), 0);
    assert_eq!(
        s.reply(id, json!({"ok": true})),
        FERROUS_REMOTE_E_UNKNOWN_CALL,
        "answered twice"
    );
    assert!(last_error().contains("no pending call"));
    drop(ws);
    drop_srv(s);
}

#[test]
fn a_malformed_reply_is_refused_and_the_call_stays_pending() {
    let s = Srv::running(json!({"port": 0}));
    let mut ws = identified(s.port(), None, None);
    send(
        &mut ws,
        json!({"op": 6, "d": {"requestType": "X", "requestId": "1"}}),
    );
    let (id, _) = s.next_call(Duration::from_secs(3)).unwrap();
    for bad in [
        "not json",
        "[]",
        "{}",
        "{\"ok\":1}",
        "{\"ok\":false}",
        "{\"ok\":false,\"code\":100}",
        "{\"ok\":false,\"code\":99999}",
        "{\"ok\":false,\"code\":401,\"comment\":5}",
        "{\"ok\":true,\"extra\":1}",
        "{\"ok\":true,\"code\":401}",
    ] {
        let r = c(bad);
        assert_eq!(
            unsafe { ferrous_remote_reply(s.h, id, r.as_ptr()) },
            FERROUS_REMOTE_E_INVALID,
            "{bad}"
        );
    }
    assert_eq!(
        s.reply(id, json!({"ok": true, "data": 7})),
        0,
        "still pending after the bad attempts"
    );
    assert_eq!(read_json(&mut ws)["d"]["responseData"], 7);
    drop(ws);
    drop_srv(s);
}

#[test]
fn polling_bounds_and_struct_size() {
    let s = Srv::running(json!({"port": 0}));
    let mut one = [FerrousRemoteCall {
        struct_size: 0,
        reserved: 0,
        call_id: 0,
        request_json: std::ptr::null_mut(),
    }];
    unsafe {
        assert_eq!(
            ferrous_remote_poll_call(s.h, std::ptr::null_mut(), 1, std::ptr::null_mut()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_poll_call(s.h, one.as_mut_ptr(), 0, std::ptr::null_mut()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_poll_call(s.h, one.as_mut_ptr(), 65, std::ptr::null_mut()),
            FERROUS_REMOTE_E_INVALID
        );
        one[0].struct_size = 3;
        assert_eq!(
            ferrous_remote_poll_call(s.h, one.as_mut_ptr(), 1, std::ptr::null_mut()),
            FERROUS_REMOTE_E_INVALID
        );
        one[0].struct_size = std::mem::size_of::<FerrousRemoteCall>() as u32;
        let mut dropped = 99u64;
        assert_eq!(
            ferrous_remote_poll_call(s.h, one.as_mut_ptr(), 1, &mut dropped),
            0,
            "nothing waiting"
        );
        assert_eq!(dropped, 0);
    }
    drop_srv(s);
}

// -------------------------------------------------------------------------------------- events

#[test]
fn events_reach_only_subscribed_clients() {
    let s = Srv::running(json!({"port": 0}));
    let mut scenes = identified(s.port(), None, Some(intent::SCENES));
    let mut inputs = identified(s.port(), None, Some(intent::INPUTS));
    let mut all = identified(s.port(), None, None);
    std::thread::sleep(Duration::from_millis(150));

    assert_eq!(
        s.emit(
            "CurrentProgramSceneChanged",
            intent::SCENES,
            json!({"sceneName": "BRB"})
        ),
        0,
        "{}",
        last_error()
    );
    let e = read_json(&mut scenes);
    assert_eq!(
        (e["op"].as_u64(), e["d"]["eventType"].as_str()),
        (Some(5), Some("CurrentProgramSceneChanged"))
    );
    assert_eq!(e["d"]["eventIntent"], intent::SCENES);
    assert_eq!(e["d"]["eventData"]["sceneName"], "BRB");
    assert_eq!(
        read_json(&mut all)["d"]["eventType"],
        "CurrentProgramSceneChanged"
    );
    set_timeout(&inputs, Duration::from_millis(400));
    assert!(
        inputs.read().is_err(),
        "the inputs-only client got a scenes event"
    );

    assert_eq!(
        s.emit(
            "InputMuteStateChanged",
            intent::INPUTS,
            json!({"inputName": "Mic", "inputMuted": true})
        ),
        0
    );
    set_timeout(&inputs, Duration::from_secs(3));
    assert_eq!(
        read_json(&mut inputs)["d"]["eventType"],
        "InputMuteStateChanged"
    );
    assert_eq!(
        read_json(&mut all)["d"]["eventType"],
        "InputMuteStateChanged"
    );
    set_timeout(&scenes, Duration::from_millis(400));
    assert!(
        scenes.read().is_err(),
        "the scenes-only client got an inputs event"
    );
    drop_srv(s);
}

#[test]
fn emit_validates_its_arguments() {
    let s = Srv::running(json!({"port": 0}));
    let ok = c("{}");
    let name = c("Evt");
    let empty = c("");
    unsafe {
        assert_eq!(
            ferrous_remote_emit(s.h, std::ptr::null(), 1, ok.as_ptr()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_emit(s.h, empty.as_ptr(), 1, ok.as_ptr()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_emit(s.h, name.as_ptr(), 1, std::ptr::null()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_emit(s.h, name.as_ptr(), 1, empty.as_ptr()),
            FERROUS_REMOTE_E_INVALID
        );
    }
    for bad_intent in [0u64, 3, 2048, 1 << 20, u64::MAX] {
        assert_eq!(
            s.emit("Evt", bad_intent, json!({})),
            FERROUS_REMOTE_E_INVALID,
            "intent {bad_intent}"
        );
    }
    for good in [1u64, 4, 8, 64, 1024] {
        assert_eq!(s.emit("Evt", good, json!({})), 0, "intent {good}");
    }
    let bad = [c("not json"), c("[1]"), c("3"), c("\"x\"")];
    for b in &bad {
        assert_eq!(
            unsafe { ferrous_remote_emit(s.h, name.as_ptr(), 1, b.as_ptr()) },
            FERROUS_REMOTE_E_INVALID
        );
    }
    assert_eq!(s.emit("Evt", 1, Value::Null), 0, "null data is fine");
    let long = c(&"x".repeat(200));
    assert_eq!(
        unsafe { ferrous_remote_emit(s.h, long.as_ptr(), 1, ok.as_ptr()) },
        FERROUS_REMOTE_E_INVALID
    );
    let big = c(&json!({"blob": "a".repeat(70_000)}).to_string());
    assert_eq!(
        unsafe { ferrous_remote_emit(s.h, name.as_ptr(), 1, big.as_ptr()) },
        FERROUS_REMOTE_E_TOO_LARGE
    );
    drop_srv(s);
}

// -------------------------------------------------------------------------- malformed arguments

#[test]
fn start_rejects_bad_configs() {
    let bad = [
        "",
        "{",
        "[]",
        "3",
        "null",
        "\"x\"",
        "{\"port\":70000}",
        "{\"port\":-1}",
        "{\"port\":\"80\"}",
        "{\"port\":1.5}",
        "{\"password\":5}",
        "{\"password\":true}",
        "{\"allow_network\":\"yes\"}",
        "{\"allow_network\":1}",
        "{\"surprise\":1}",
    ];
    for b in bad {
        let cfg = c(b);
        let h = unsafe { ferrous_remote_start(cfg.as_ptr(), None, std::ptr::null_mut()) };
        assert!(h.is_null(), "{b:?} started");
        assert!(!last_error().is_empty());
    }
    assert!(
        unsafe { ferrous_remote_start(std::ptr::null(), None, std::ptr::null_mut()) }.is_null()
    );
    let bad_utf8 = CString::new(vec![0xff, 0xfe]).unwrap();
    assert!(
        unsafe { ferrous_remote_start(bad_utf8.as_ptr(), None, std::ptr::null_mut()) }.is_null()
    );
    let long = c(&json!({"password": "x".repeat(2000)}).to_string());
    assert!(unsafe { ferrous_remote_start(long.as_ptr(), None, std::ptr::null_mut()) }.is_null());
}

#[test]
fn empty_object_starts_with_defaults_and_a_null_wake_is_fine() {
    // Port 4455 may be taken on a developer machine; that is a FAILED state, not a bad config.
    let cfg = c("{}");
    let h = unsafe { ferrous_remote_start(cfg.as_ptr(), None, std::ptr::null_mut()) };
    assert!(!h.is_null());
    let t = Instant::now();
    while unsafe { ferrous_remote_poll_state(h) } == FERROUS_REMOTE_STATE_STARTING {
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    unsafe { ferrous_remote_free(h) };
}

#[test]
fn null_and_empty_arguments_everywhere() {
    let s = Srv::running(json!({"port": 0}));
    let empty = c("");
    let mut out: *mut c_char = std::ptr::null_mut();
    unsafe {
        assert_eq!(
            ferrous_remote_status_json(s.h, std::ptr::null_mut()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_status_json(std::ptr::null_mut(), &mut out),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_reply(s.h, 1, std::ptr::null()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_reply(s.h, 1, empty.as_ptr()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_reply(std::ptr::null_mut(), 1, empty.as_ptr()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_poll_call(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                std::ptr::null_mut()
            ),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_emit(std::ptr::null_mut(), empty.as_ptr(), 1, empty.as_ptr()),
            FERROUS_REMOTE_E_INVALID
        );
        assert_eq!(
            ferrous_remote_poll_state(std::ptr::null_mut()),
            FERROUS_REMOTE_E_INVALID
        );
        ferrous_remote_string_free(std::ptr::null_mut());
    }
    assert!(out.is_null());
    drop_srv(s);
}

#[test]
fn a_garbage_pointer_is_not_dereferenced() {
    let fake = 0x1000usize as *mut FerrousRemote;
    assert_eq!(
        unsafe { ferrous_remote_stop(fake) },
        FERROUS_REMOTE_E_INVALID
    );
    unsafe { ferrous_remote_free(fake) };
}
