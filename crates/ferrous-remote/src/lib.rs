//! A remote-control server speaking the obs-websocket 5.x protocol
//! (RPC version 1), so Stream Deck, Touch Portal, TikFinity, Streamer.bot
//! and similar tools can drive Ferrous.
//!
//! The server only handles the protocol. Requests are forwarded as
//! [`RemoteCall`]s to whoever owns the app state (the UI thread), which
//! replies with data or an error status.
//!
//! Plain `ws://` is the default. When [`TlsConfig`] is passed to
//! [`RemoteServer::start_on_with_tls`], the listener speaks `wss://` instead: the TCP connection is
//! wrapped in TLS before the WebSocket handshake, so Hello, authentication and the client cap all
//! run inside the encrypted stream. There is no other change and no silent fallback: if the
//! certificate or key cannot be read, the start fails.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::Engine as _;
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tungstenite::handshake::server::{Request, Response};
use tungstenite::http::HeaderValue;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

/// Default port for the obs-websocket-compatible server.
pub const DEFAULT_PORT: u16 = 4455;
/// Protocol version reported to clients.
pub const RPC_VERSION: u64 = 1;

/// How long a new connection has to finish its TLS and WebSocket handshakes.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// TLS material for the listener: a PEM certificate chain and its PEM private key.
///
/// Both are file paths, read once when the server starts. A missing, unreadable or malformed file
/// makes [`RemoteServer::start_on_with_tls`] fail with an error naming the path, so the listener
/// never falls back to plain `ws://`. The certificate is the operator's: Ferrous does not generate,
/// renew or chain it, and does not check that clients trust it.
#[derive(Clone, Debug)]
pub struct TlsConfig {
    /// PEM file holding the server certificate first, then any intermediates.
    pub cert_pem: PathBuf,
    /// PEM file holding the private key (PKCS#8, PKCS#1 or SEC1).
    pub key_pem: PathBuf,
}

/// obs-websocket request status codes used here.
pub mod status {
    /// Request succeeded.
    pub const SUCCESS: u16 = 100;
    /// Request had no request type.
    pub const MISSING_REQUEST_TYPE: u16 = 203;
    /// Unknown request type.
    pub const UNKNOWN_REQUEST_TYPE: u16 = 204;
    /// Generic request error.
    pub const GENERIC_ERROR: u16 = 205;
    /// A required request field was missing.
    pub const MISSING_REQUEST_FIELD: u16 = 300;
    /// A request field was invalid.
    pub const INVALID_REQUEST_FIELD: u16 = 400;
    /// Output is already running.
    pub const OUTPUT_RUNNING: u16 = 500;
    /// Output is not running.
    pub const OUTPUT_NOT_RUNNING: u16 = 501;
    /// Studio Mode is not active.
    pub const STUDIO_MODE_NOT_ACTIVE: u16 = 506;
    /// Requested resource was not found.
    pub const RESOURCE_NOT_FOUND: u16 = 600;
}

/// Event subscription categories (obs-websocket `EventSubscription`).
pub mod intent {
    /// General events.
    pub const GENERAL: u64 = 1 << 0;
    /// Scene events.
    pub const SCENES: u64 = 1 << 2;
    /// Input (source) events.
    pub const INPUTS: u64 = 1 << 3;
    /// Transition events.
    pub const TRANSITIONS: u64 = 1 << 4;
    /// Output events.
    pub const OUTPUTS: u64 = 1 << 6;
    /// Scene item events.
    pub const SCENE_ITEMS: u64 = 1 << 7;
    /// User-interface events.
    pub const UI: u64 = 1 << 10;
    /// All event subscription categories.
    pub const ALL: u64 = (1 << 11) - 1;
}

/// A remote reply: JSON value, or a status code and message.
pub type Reply = Result<Value, (u16, String)>;

/// One request handed from the socket thread to the engine.
pub struct RemoteCall {
    pub request_type: String,
    pub data: Value,
    pub reply: Sender<Reply>,
}

/// `base64(sha256(base64(sha256(password + salt)) + challenge))`.
pub fn auth_response(password: &str, salt: &str, challenge: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    let secret = b64.encode(Sha256::digest(format!("{password}{salt}").as_bytes()));
    b64.encode(Sha256::digest(format!("{secret}{challenge}").as_bytes()))
}

/// Equal-length comparison that does not stop at the first difference.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Most remote clients connected at once; further connections are refused.
const MAX_CLIENTS: usize = 8;

fn random_token() -> String {
    let mut bytes = [0u8; 24];
    if getrandom::fill(&mut bytes).is_ok() {
        return base64::engine::general_purpose::STANDARD.encode(bytes);
    }
    // The OS refused randomness (it practically never does): fall back to time and address entropy.
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let x = Box::new(0u8);
    let addr = &*x as *const u8 as usize;
    let digest = Sha256::digest(format!("{t}-{addr}-{}", std::process::id()).as_bytes());
    base64::engine::general_purpose::STANDARD.encode(&digest[..24])
}

struct Client {
    tx: Sender<(u64, String)>,
}

/// obs-websocket-compatible server on its own thread.
pub struct RemoteServer {
    port: u16,
    tls: bool,
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<Vec<Client>>>,
    connected: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl RemoteServer {
    /// Listens on this PC only (`127.0.0.1:port`; port 0 picks a free one). `wake` is called
    /// whenever a request is queued, so a sleeping UI can process it.
    pub fn start(
        port: u16,
        password: Option<String>,
        calls: Sender<RemoteCall>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> anyhow::Result<Self> {
        Self::start_on(false, port, password, calls, wake)
    }

    /// Like [`start`](Self::start), and with `allow_network` listens on every network interface so other
    /// PCs can connect. That needs a password: without one anybody on the network could take control.
    pub fn start_on(
        allow_network: bool,
        port: u16,
        password: Option<String>,
        calls: Sender<RemoteCall>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> anyhow::Result<Self> {
        Self::start_on_with_tls(allow_network, port, password, None, calls, wake)
    }

    /// Like [`start_on`](Self::start_on), with an optional TLS layer.
    ///
    /// With `tls: None` this is plain `ws://` and nothing changes. With `Some(config)` the
    /// certificate and key are read **before** the port is bound, and any problem (missing file,
    /// unreadable file, bad PEM, unusable key) fails the start with an error naming the file: the
    /// listener is not opened and there is no fallback to plain `ws://`. A TLS handshake failure
    /// afterwards closes that one connection before Hello, and frees its client slot.
    pub fn start_on_with_tls(
        allow_network: bool,
        port: u16,
        password: Option<String>,
        tls: Option<TlsConfig>,
        calls: Sender<RemoteCall>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> anyhow::Result<Self> {
        if allow_network && password.as_deref().is_none_or(str::is_empty) {
            anyhow::bail!("a password is required to let other PCs connect");
        }
        let tls = tls.map(|t| load_tls_config(&t)).transpose()?;
        let tls_enabled = tls.is_some();
        let listener = TcpListener::bind((
            if allow_network {
                "0.0.0.0"
            } else {
                "127.0.0.1"
            },
            port,
        ))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let clients: Arc<Mutex<Vec<Client>>> = Arc::default();
        let connected = Arc::new(AtomicUsize::new(0));
        let (s2, c2, n2) = (stop.clone(), clients.clone(), connected.clone());
        let password = password.filter(|p| !p.is_empty());
        let thread = thread::Builder::new().name("remote-accept".into()).spawn(move || {
            while !s2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, addr)) => {
                        if n2.load(Ordering::Relaxed) >= MAX_CLIENTS {
                            log::warn!("remote client from {addr} refused: {MAX_CLIENTS} already connected");
                            continue; // dropping the stream closes it
                        }
                        log::info!("remote client connected from {addr}");
                        // Forget clients that have gone (an empty message at intent 0 reaches nobody).
                        c2.lock().retain(|c| !matches!(c.tx.try_send((0, String::new())), Err(crossbeam_channel::TrySendError::Disconnected(_))));
                        n2.fetch_add(1, Ordering::Relaxed); // counted now, so a burst of connections can't slip past the limit
                        // Bounded per client: a stalled client drops updates instead of growing memory.
                        let (tx, rx) = crossbeam_channel::bounded(256);
                        c2.lock().push(Client { tx });
                        let (calls, wake, password, stop, n) = (calls.clone(), wake.clone(), password.clone(), s2.clone(), n2.clone());
                        let tls = tls.clone();
                        thread::spawn(move || {
                            // The slot is given back whether the TLS/WebSocket handshakes succeed
                            // or not, so a failed handshake never costs a client slot.
                            if let Err(e) = serve_client(stream, tls.as_ref(), password.as_deref(), &calls, &wake, &rx, &stop) {
                                log::info!("remote client: {e}");
                            }
                            n.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(50)),
                    Err(e) => {
                        log::warn!("remote accept: {e}");
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        })?;
        Ok(Self {
            port,
            tls: tls_enabled,
            stop,
            clients,
            connected,
            thread: Some(thread),
        })
    }

    /// Port the server is bound to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whether the bound listener speaks `wss://` (a [`TlsConfig`] was given) or plain `ws://`.
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// Number of connected clients.
    pub fn client_count(&self) -> usize {
        self.connected.load(Ordering::Relaxed)
    }

    /// Broadcasts an event (op 5) to subscribed clients.
    pub fn emit(&self, event_type: &str, event_intent: u64, data: Value) {
        let msg = json!({ "op": 5, "d": { "eventType": event_type, "eventIntent": event_intent, "eventData": data } }).to_string();
        self.clients.lock().retain(|c| {
            !matches!(
                c.tx.try_send((event_intent, msg.clone())),
                Err(crossbeam_channel::TrySendError::Disconnected(_))
            )
        });
    }
}

impl Drop for RemoteServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A server-side TLS stream: rustls drives the record layer over the plain socket.
type TlsStream = StreamOwned<ServerConnection, TcpStream>;

/// Everything above the transport needs from a client connection.
trait ClientStream: Read + Write {
    /// Sets (or clears) the timeout of the underlying socket; TLS does not change it.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
}

impl ClientStream for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
}

impl ClientStream for TlsStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.sock.set_read_timeout(timeout)
    }
}

fn read_certs(path: &Path) -> anyhow::Result<Vec<CertificateDer<'static>>> {
    let pem = std::fs::read(path).map_err(|e| {
        anyhow::anyhow!(
            "TLS is configured but the certificate file {} could not be read: {e}",
            path.display()
        )
    })?;
    let certs = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            anyhow::anyhow!(
                "TLS certificate file {} is not valid PEM: {e}",
                path.display()
            )
        })?;
    if certs.is_empty() {
        anyhow::bail!(
            "TLS certificate file {} contains no certificate",
            path.display()
        );
    }
    Ok(certs)
}

fn read_key(path: &Path) -> anyhow::Result<PrivateKeyDer<'static>> {
    let pem = std::fs::read(path).map_err(|e| {
        anyhow::anyhow!(
            "TLS is configured but the key file {} could not be read: {e}",
            path.display()
        )
    })?;
    let mut keys = PrivateKeyDer::pem_slice_iter(&pem);
    match keys.next() {
        Some(Ok(key)) => Ok(key),
        Some(Err(e)) => Err(anyhow::anyhow!(
            "TLS key file {} is not valid PEM: {e}",
            path.display()
        )),
        None => Err(anyhow::anyhow!(
            "TLS key file {} contains no private key (PKCS#8, PKCS#1 or SEC1 PEM)",
            path.display()
        )),
    }
}

/// Reads the certificate chain and key and builds the rustls server configuration.
///
/// Called before the port is bound, so a bad file refuses the start instead of leaving a plain
/// listener up.
fn load_tls_config(tls: &TlsConfig) -> anyhow::Result<Arc<ServerConfig>> {
    let certs = read_certs(&tls.cert_pem)?;
    let key = read_key(&tls.key_pem)?;
    // The ring provider explicitly: it is the one already linked into this build, and naming it
    // keeps the server independent of any process-wide rustls default provider. rustls 0.23.48
    // deprecated `ring::default_provider` in favour of the post-quantum-capable aws-lc-rs provider,
    // but ring is still the linked provider here (the workspace enables only the `ring` feature) and
    // the call is unchanged, so the allow just silences the deprecation lint.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow::anyhow!("TLS could not be set up: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| {
            anyhow::anyhow!(
                "TLS certificate {} and key {} cannot be used together: {e}",
                tls.cert_pem.display(),
                tls.key_pem.display()
            )
        })?;
    Ok(Arc::new(config))
}

/// Runs the TLS handshake on a fresh connection, then hands the encrypted stream on.
///
/// A failure here returns before any WebSocket byte is exchanged: the caller drops the stream, so
/// the peer gets no Hello and no authentication challenge, and the slot reserved for the connection
/// is given back as soon as the thread ends.
fn tls_accept(config: &Arc<ServerConfig>, mut stream: TcpStream) -> anyhow::Result<TlsStream> {
    let mut conn = ServerConnection::new(config.clone())?;
    conn.complete_io(&mut stream)?;
    Ok(StreamOwned::new(conn, stream))
}

fn serve_client(
    stream: TcpStream,
    tls: Option<&Arc<ServerConfig>>,
    password: Option<&str>,
    calls: &Sender<RemoteCall>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    events: &Receiver<(u64, String)>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    stream.set_nonblocking(false)?;
    // A peer that connects and says nothing must not hold a thread forever, handshake included.
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    match tls {
        None => serve(stream, password, calls, wake, events, stop),
        Some(config) => {
            let stream =
                tls_accept(config, stream).map_err(|e| anyhow::anyhow!("TLS handshake: {e}"))?;
            serve(stream, password, calls, wake, events, stop)
        }
    }
}

fn send<S: Read + Write>(ws: &mut WebSocket<S>, v: Value) -> anyhow::Result<()> {
    ws.send(Message::text(v.to_string()))?;
    Ok(())
}

fn close<S: Read + Write>(ws: &mut WebSocket<S>, code: u16, reason: &str) {
    let _ = ws.close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.to_string().into(),
    }));
    let _ = ws.flush();
}

fn call(
    calls: &Sender<RemoteCall>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    request_type: &str,
    data: Value,
) -> Reply {
    let (tx, rx) = crossbeam_channel::bounded(1);
    if calls
        .send(RemoteCall {
            request_type: request_type.to_string(),
            data,
            reply: tx,
        })
        .is_err()
    {
        return Err((status::GENERIC_ERROR, "app is shutting down".into()));
    }
    wake();
    rx.recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| Err((status::GENERIC_ERROR, "request timed out".into())))
}

fn response(request_type: &str, request_id: &Value, reply: Reply) -> Value {
    let mut d = json!({ "requestType": request_type, "requestId": request_id });
    match reply {
        Ok(data) => {
            d["requestStatus"] = json!({ "result": true, "code": status::SUCCESS });
            if !data.is_null() {
                d["responseData"] = data;
            }
        }
        Err((code, comment)) => {
            d["requestStatus"] = json!({ "result": false, "code": code, "comment": comment });
        }
    }
    d
}

fn serve<S: ClientStream>(
    stream: S,
    password: Option<&str>,
    calls: &Sender<RemoteCall>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    events: &Receiver<(u64, String)>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    // The handshake timeout is set by the caller (and again here for direct callers). The serve
    // loop itself only polls, so a client that stalls cannot hold its thread.
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    // obs-websocket clients negotiate the `obswebsocket.json` subprotocol.
    // (The callback's error type is fixed by tungstenite.)
    #[allow(clippy::result_large_err)]
    let mut ws = tungstenite::accept_hdr(stream, |req: &Request, mut resp: Response| {
        if let Some(p) = req
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|v| v.to_str().ok())
        {
            if p.split(',').any(|s| s.trim() == "obswebsocket.json") {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static("obswebsocket.json"),
                );
            }
        }
        Ok(resp)
    })
    .map_err(|e| anyhow::anyhow!("handshake: {e}"))?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))?;

    let (challenge, salt) = (random_token(), random_token());
    let mut hello = json!({ "obsWebSocketVersion": "5.5.0", "rpcVersion": RPC_VERSION });
    if password.is_some() {
        hello["authentication"] = json!({ "challenge": challenge, "salt": salt });
    }
    send(&mut ws, json!({ "op": 0, "d": hello }))?;

    let started = std::time::Instant::now();
    let mut identified = false;
    let mut subscriptions = intent::ALL;
    while !stop.load(Ordering::Relaxed) {
        // Events queue per connection from the moment it connects; an unidentified client must not let them pile up.
        while let Ok((intent, msg)) = events.try_recv() {
            if identified && subscriptions & intent != 0 {
                ws.send(Message::text(msg))?;
            }
        }
        if !identified && started.elapsed() > Duration::from_secs(10) {
            close(&mut ws, 4007, "not identified in time");
            return Ok(());
        }
        let msg = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(tungstenite::Error::ConnectionClosed) | Err(tungstenite::Error::AlreadyClosed) => {
                return Ok(())
            }
            Err(e) => return Err(e.into()),
        };
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => return Ok(()),
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            close(&mut ws, 4002, "message is not valid JSON");
            return Ok(());
        };
        let op = v["op"].as_u64().unwrap_or(u64::MAX);
        let d = &v["d"];
        match op {
            // Reidentify only updates an identified session. Accepting it first would skip the password.
            3 if !identified => {
                close(&mut ws, 4007, "not identified");
                return Ok(());
            }
            1 | 3 => {
                // Identify / Reidentify
                if op == 1 {
                    if d["rpcVersion"].as_u64().unwrap_or(0) != RPC_VERSION {
                        close(&mut ws, 4010, "unsupported RPC version");
                        return Ok(());
                    }
                    if let Some(pw) = password {
                        let expected = auth_response(pw, &salt, &challenge);
                        if !constant_time_eq(
                            d["authentication"].as_str().unwrap_or("").as_bytes(),
                            expected.as_bytes(),
                        ) {
                            close(&mut ws, 4009, "authentication failed");
                            return Ok(());
                        }
                    }
                }
                if let Some(s) = d["eventSubscriptions"].as_u64() {
                    subscriptions = s;
                }
                identified = true;
                send(
                    &mut ws,
                    json!({ "op": 2, "d": { "negotiatedRpcVersion": RPC_VERSION } }),
                )?;
            }
            _ if !identified => {
                close(&mut ws, 4007, "not identified");
                return Ok(());
            }
            6 => {
                let Some(rt) = d["requestType"].as_str() else {
                    let r = response(
                        "",
                        &d["requestId"],
                        Err((status::MISSING_REQUEST_TYPE, "missing requestType".into())),
                    );
                    send(&mut ws, json!({ "op": 7, "d": r }))?;
                    continue;
                };
                let reply = call(
                    calls,
                    wake,
                    rt,
                    d.get("requestData").cloned().unwrap_or(json!({})),
                );
                send(
                    &mut ws,
                    json!({ "op": 7, "d": response(rt, &d["requestId"], reply) }),
                )?;
            }
            8 => {
                // RequestBatch, executed serially.
                let halt = d["haltOnFailure"].as_bool().unwrap_or(false);
                let mut results = Vec::new();
                for r in d["requests"].as_array().cloned().unwrap_or_default() {
                    let rt = r["requestType"].as_str().unwrap_or_default().to_string();
                    let reply = if rt == "Sleep" {
                        thread::sleep(Duration::from_millis(
                            r["requestData"]["sleepMillis"]
                                .as_u64()
                                .unwrap_or(0)
                                .min(50_000),
                        ));
                        Ok(Value::Null)
                    } else {
                        call(
                            calls,
                            wake,
                            &rt,
                            r.get("requestData").cloned().unwrap_or(json!({})),
                        )
                    };
                    let failed = reply.is_err();
                    results.push(response(&rt, &r["requestId"], reply));
                    if failed && halt {
                        break;
                    }
                }
                send(
                    &mut ws,
                    json!({ "op": 9, "d": { "requestId": d["requestId"], "results": results } }),
                )?;
            }
            _ => {
                close(&mut ws, 4004, "unknown op code");
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::ServerName;
    use rustls::{ClientConfig, ClientConnection, RootCertStore};
    use tungstenite::client::IntoClientRequest;

    fn responder() -> (Sender<RemoteCall>, std::thread::JoinHandle<()>) {
        let (tx, rx) = crossbeam_channel::unbounded::<RemoteCall>();
        let h = std::thread::spawn(move || {
            for c in rx {
                let reply = match c.request_type.as_str() {
                    "GetCurrentProgramScene" => {
                        Ok(json!({ "sceneName": "Main", "currentProgramSceneName": "Main" }))
                    }
                    "SetCurrentProgramScene" => match c.data["sceneName"].as_str() {
                        Some(_) => Ok(Value::Null),
                        None => Err((status::MISSING_REQUEST_FIELD, "sceneName".into())),
                    },
                    _ => Err((status::UNKNOWN_REQUEST_TYPE, "unknown".into())),
                };
                let _ = c.reply.send(reply);
            }
        });
        (tx, h)
    }

    fn connect(port: u16) -> WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>> {
        let mut req = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static("obswebsocket.json"),
        );
        let (ws, resp) = tungstenite::connect(req).unwrap();
        assert_eq!(
            resp.headers().get("Sec-WebSocket-Protocol").unwrap(),
            "obswebsocket.json"
        );
        ws
    }

    fn read_json<S: Read + Write>(ws: &mut WebSocket<S>) -> Value {
        loop {
            if let Message::Text(t) = ws.read().unwrap() {
                return serde_json::from_str(&t).unwrap();
            }
        }
    }

    #[test]
    fn auth_matches_reference_algorithm() {
        // Independent computation of the documented algorithm.
        let b64 = base64::engine::general_purpose::STANDARD;
        let secret = b64.encode(Sha256::digest(b"supersecretsalt"));
        let expected = b64.encode(Sha256::digest(format!("{secret}challenge").as_bytes()));
        assert_eq!(auth_response("supersecret", "salt", "challenge"), expected);
    }

    #[test]
    fn handshake_auth_requests_batches_and_events() {
        let (calls, _h) = responder();
        let server =
            RemoteServer::start(0, Some("hunter2".into()), calls, Arc::new(|| {})).unwrap();
        let mut ws = connect(server.port());
        let hello = read_json(&mut ws);
        assert_eq!(hello["op"], 0);
        let auth = &hello["d"]["authentication"];
        let token = auth_response(
            "hunter2",
            auth["salt"].as_str().unwrap(),
            auth["challenge"].as_str().unwrap(),
        );
        ws.send(Message::text(
            json!({ "op": 1, "d": { "rpcVersion": 1, "authentication": token } }).to_string(),
        ))
        .unwrap();
        assert_eq!(read_json(&mut ws)["op"], 2);

        ws.send(Message::text(
            json!({ "op": 6, "d": { "requestType": "GetCurrentProgramScene", "requestId": "a" } })
                .to_string(),
        ))
        .unwrap();
        let r = read_json(&mut ws);
        assert_eq!(r["op"], 7);
        assert_eq!(r["d"]["requestId"], "a");
        assert_eq!(r["d"]["requestStatus"]["code"], 100);
        assert_eq!(r["d"]["responseData"]["sceneName"], "Main");

        ws.send(Message::text(
            json!({ "op": 6, "d": { "requestType": "Nope", "requestId": "b" } }).to_string(),
        ))
        .unwrap();
        assert_eq!(read_json(&mut ws)["d"]["requestStatus"]["code"], 204);

        ws.send(Message::text(
            json!({ "op": 8, "d": { "requestId": "batch", "requests": [
            { "requestType": "SetCurrentProgramScene", "requestData": { "sceneName": "BRB" } },
            { "requestType": "Sleep", "requestData": { "sleepMillis": 10 } },
            { "requestType": "SetCurrentProgramScene", "requestData": {} }
        ] } })
            .to_string(),
        ))
        .unwrap();
        let b = read_json(&mut ws);
        assert_eq!(b["op"], 9);
        let res = b["d"]["results"].as_array().unwrap();
        assert_eq!(res.len(), 3);
        assert_eq!(res[2]["requestStatus"]["code"], 300);

        // Events reach identified clients.
        std::thread::sleep(Duration::from_millis(100));
        server.emit(
            "CurrentProgramSceneChanged",
            intent::SCENES,
            json!({ "sceneName": "BRB" }),
        );
        let e = read_json(&mut ws);
        assert_eq!(e["op"], 5);
        assert_eq!(e["d"]["eventType"], "CurrentProgramSceneChanged");
    }

    #[test]
    fn network_access_needs_a_password() {
        let (calls, _h) = responder();
        assert!(RemoteServer::start_on(true, 0, None, calls.clone(), Arc::new(|| {})).is_err());
        assert!(RemoteServer::start_on(
            true,
            0,
            Some(String::new()),
            calls.clone(),
            Arc::new(|| {})
        )
        .is_err());
        assert!(
            RemoteServer::start_on(true, 0, Some("pw".into()), calls.clone(), Arc::new(|| {}))
                .is_ok()
        );
        assert!(RemoteServer::start(0, None, calls, Arc::new(|| {})).is_ok());
    }

    #[test]
    fn tokens_are_random_and_long() {
        let (a, b) = (random_token(), random_token());
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
    }

    #[test]
    fn wrong_password_is_rejected() {
        let (calls, _h) = responder();
        let server = RemoteServer::start(0, Some("right".into()), calls, Arc::new(|| {})).unwrap();
        let mut ws = connect(server.port());
        let _hello = read_json(&mut ws);
        ws.send(Message::text(
            json!({ "op": 1, "d": { "rpcVersion": 1, "authentication": "wrong" } }).to_string(),
        ))
        .unwrap();
        loop {
            match ws.read() {
                Ok(Message::Close(Some(f))) => {
                    assert_eq!(u16::from(f.code), 4009);
                    break;
                }
                Ok(_) => continue,
                Err(e) => panic!("expected close frame, got {e}"),
            }
        }
    }

    /// Reidentify (op 3) must not be a way around the password: before the
    /// first successful Identify the server has to refuse it.
    #[test]
    fn reidentify_cannot_skip_authentication() {
        let (calls, _h) = responder();
        let server = RemoteServer::start(0, Some("right".into()), calls, Arc::new(|| {})).unwrap();
        let mut ws = connect(server.port());
        let _hello = read_json(&mut ws);
        ws.send(Message::text(json!({ "op": 3, "d": {} }).to_string()))
            .unwrap();
        ws.send(Message::text(
            json!({ "op": 6, "d": { "requestType": "GetCurrentProgramScene", "requestId": "x" } })
                .to_string(),
        ))
        .unwrap();
        loop {
            match ws.read() {
                Ok(Message::Close(_)) | Err(_) => break, // refused: good
                Ok(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    assert_ne!(
                        v["op"], 7,
                        "an unauthenticated client got a request response: {v}"
                    );
                    assert_ne!(
                        v["op"], 2,
                        "Reidentify identified an unauthenticated client"
                    );
                }
                Ok(_) => continue,
            }
        }
    }

    // ------------------------------------------------------------------ TLS (wss://)

    /// A CA and a `localhost` leaf signed by it, generated into a fresh temp directory for one
    /// test. Nothing is committed; the directory is removed when the struct drops.
    struct TlsFiles {
        dir: std::path::PathBuf,
        cert_pem: std::path::PathBuf,
        key_pem: std::path::PathBuf,
        /// DER of the CA, which the test client trusts.
        ca: CertificateDer<'static>,
    }

    impl TlsFiles {
        fn generate(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("ferrous-remote-tls-{}-{tag}", std::process::id()));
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

            let (cert_pem, key_pem) = (dir.join("cert.pem"), dir.join("key.pem"));
            std::fs::write(&cert_pem, cert.pem()).unwrap();
            std::fs::write(&key_pem, key.serialize_pem()).unwrap();
            std::fs::write(dir.join("ca.pem"), ca.as_ref().pem()).unwrap();
            Self {
                dir,
                cert_pem,
                key_pem,
                ca: ca.as_ref().der().clone(),
            }
        }

        fn config(&self) -> TlsConfig {
            TlsConfig {
                cert_pem: self.cert_pem.clone(),
                key_pem: self.key_pem.clone(),
            }
        }
    }

    impl Drop for TlsFiles {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    type TlsClient = WebSocket<StreamOwned<ClientConnection, TcpStream>>;

    /// A real wss:// client: rustls validates the server against the test CA, then tungstenite does
    /// the WebSocket handshake over the encrypted stream.
    fn tls_client(port: u16, ca: &CertificateDer<'static>) -> TlsClient {
        let mut roots = RootCertStore::empty();
        roots.add(ca.clone()).unwrap();
        // Same ring-provider reason as load_tls_config: rustls 0.23.48 deprecated
        // `ring::default_provider`, but ring is still the linked provider here.
        #[allow(deprecated)]
        let config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
        let name = ServerName::try_from("localhost").unwrap();
        let mut conn = ClientConnection::new(Arc::new(config), name).unwrap();
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        conn.complete_io(&mut sock).expect("TLS client handshake");
        let stream = StreamOwned::new(conn, sock);
        let mut req = format!("wss://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static("obswebsocket.json"),
        );
        let (ws, resp) =
            tungstenite::client::client(req, stream).expect("WebSocket handshake over TLS");
        assert_eq!(
            resp.headers().get("Sec-WebSocket-Protocol").unwrap(),
            "obswebsocket.json"
        );
        ws
    }

    /// A slot is given back by the failed connection's own thread, so it can lag the client
    /// seeing the failure by a few milliseconds.
    fn wait_for_client_count(server: &RemoteServer, want: usize) {
        let t = std::time::Instant::now();
        while server.client_count() != want {
            assert!(
                t.elapsed() < Duration::from_secs(5),
                "clients stuck at {} (wanted {want})",
                server.client_count()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn tls_client_gets_hello_and_the_same_auth_and_requests() {
        let files = TlsFiles::generate("serve");
        let (calls, _h) = responder();
        let server = RemoteServer::start_on_with_tls(
            false,
            0,
            Some("hunter2".into()),
            Some(files.config()),
            calls,
            Arc::new(|| {}),
        )
        .unwrap();
        assert!(server.is_tls());

        let mut ws = tls_client(server.port(), &files.ca);
        let hello = read_json(&mut ws);
        assert_eq!(hello["op"], 0, "Hello arrives over wss://");
        assert_eq!(hello["d"]["obsWebSocketVersion"], "5.5.0");
        let auth = &hello["d"]["authentication"];
        assert!(
            auth["challenge"].is_string(),
            "auth still applies after TLS"
        );

        // Identify with the password over TLS.
        let token = auth_response(
            "hunter2",
            auth["salt"].as_str().unwrap(),
            auth["challenge"].as_str().unwrap(),
        );
        ws.send(Message::text(
            json!({ "op": 1, "d": { "rpcVersion": 1, "authentication": token } }).to_string(),
        ))
        .unwrap();
        assert_eq!(read_json(&mut ws)["op"], 2);

        // And a normal request still reaches the host and comes back.
        ws.send(Message::text(
            json!({ "op": 6, "d": { "requestType": "GetCurrentProgramScene", "requestId": "tls" } })
                .to_string(),
        ))
        .unwrap();
        let r = read_json(&mut ws);
        assert_eq!(r["d"]["requestStatus"]["code"], 100);
        assert_eq!(r["d"]["responseData"]["sceneName"], "Main");

        // A wrong password is refused inside TLS exactly as on plain ws.
        let mut bad = tls_client(server.port(), &files.ca);
        let _hello = read_json(&mut bad);
        bad.send(Message::text(
            json!({ "op": 1, "d": { "rpcVersion": 1, "authentication": "wrong" } }).to_string(),
        ))
        .unwrap();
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
    }

    #[test]
    fn plain_ws_is_rejected_on_the_tls_port_without_costing_a_slot() {
        let files = TlsFiles::generate("plain");
        let (calls, _h) = responder();
        let server = RemoteServer::start_on_with_tls(
            false,
            0,
            None,
            Some(files.config()),
            calls,
            Arc::new(|| {}),
        )
        .unwrap();

        // More refused connections than the client cap: each one fails its TLS handshake and must
        // give its slot back.
        for _ in 0..(MAX_CLIENTS + 2) {
            let req = format!("ws://127.0.0.1:{}", server.port())
                .into_client_request()
                .unwrap();
            match tungstenite::connect(req) {
                Err(_) => {}
                Ok((mut ws, _)) => {
                    let got = ws.read();
                    panic!("a plain ws:// client was accepted on the TLS port (read {got:?})");
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
        wait_for_client_count(&server, 0);

        // The port is still usable by a real TLS client.
        let mut ws = tls_client(server.port(), &files.ca);
        assert_eq!(read_json(&mut ws)["op"], 0);
    }

    #[test]
    fn missing_or_bad_tls_files_refuse_to_start_before_binding() {
        let files = TlsFiles::generate("bad");
        let (calls, _h) = responder();
        // Hold the port so a bind would fail: the TLS error must come first, proving no listener.
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();

        let start = |tls: TlsConfig| {
            RemoteServer::start_on_with_tls(
                false,
                port,
                None,
                Some(tls),
                calls.clone(),
                Arc::new(|| {}),
            )
            .err()
            .map(|e| format!("{e:#}"))
            .expect("a bad TLS file must refuse the start")
        };

        // The certificate file does not exist.
        let missing = files.dir.join("missing-cert.pem");
        let err = start(TlsConfig {
            cert_pem: missing.clone(),
            key_pem: files.key_pem.clone(),
        });
        assert!(
            err.contains("TLS") && err.contains(&missing.display().to_string()),
            "the message names TLS and the file: {err}"
        );

        // The key file does not exist.
        let missing = files.dir.join("missing-key.pem");
        let err = start(TlsConfig {
            cert_pem: files.cert_pem.clone(),
            key_pem: missing.clone(),
        });
        assert!(
            err.contains("key file") && err.contains("missing-key.pem"),
            "{err}"
        );

        // The certificate file is not PEM at all.
        let garbage = files.dir.join("garbage.pem");
        std::fs::write(&garbage, b"not a certificate\n").unwrap();
        let err = start(TlsConfig {
            cert_pem: garbage,
            key_pem: files.key_pem.clone(),
        });
        assert!(
            err.contains("not valid PEM") || err.contains("no certificate"),
            "{err}"
        );

        // A certificate with no private key.
        let empty_key = files.dir.join("empty-key.pem");
        std::fs::write(&empty_key, b"").unwrap();
        let err = start(TlsConfig {
            cert_pem: files.cert_pem.clone(),
            key_pem: empty_key,
        });
        assert!(err.contains("no private key"), "{err}");

        assert!(
            !err.contains("password"),
            "a TLS failure never mentions the password"
        );
    }

    #[test]
    fn plain_listener_stays_plain() {
        let (calls, _h) = responder();
        let server = RemoteServer::start(0, None, calls, Arc::new(|| {})).unwrap();
        assert!(!server.is_tls());
        let mut ws = connect(server.port());
        assert_eq!(read_json(&mut ws)["op"], 0);
    }
}
