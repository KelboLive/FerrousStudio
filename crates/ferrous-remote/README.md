# ferrous-remote

The obs-websocket v5 (RPC version 1) remote-control **transport** behind Ferrous Studio: the
listener, the WebSocket handshake, Hello/Identify and authentication, op 5/6/7/8/9 framing, the
8-client cap, and the per-client event queue. It knows nothing about scenes, inputs or outputs;
requests are handed to the app as `RemoteCall`s and answered by whoever owns the state.

The wire protocol is documented in `docs/REMOTE-PROTOCOL.md`. This crate is used through
`ferrous-remote-ffi` (the C ABI the Qt shell loads) and directly by the egui shell.

## API

| Call | Purpose |
|---|---|
| `RemoteServer::start(port, password, calls, wake)` | Listen on `127.0.0.1:port` (port 0 picks a free one). |
| `RemoteServer::start_on(allow_network, port, password, calls, wake)` | As above; `allow_network` binds `0.0.0.0` and requires a non-empty password. |
| `RemoteServer::start_on_with_tls(allow_network, port, password, tls, calls, wake)` | As `start_on`, with optional TLS (`wss://`). |
| `RemoteServer::port()` | The bound port (after a `0` request). |
| `RemoteServer::is_tls()` | Whether this listener speaks `wss://`. |
| `RemoteServer::client_count()` | Connections currently holding a slot (0–8). |
| `RemoteServer::emit(event, intent, data)` | Broadcast an op 5 event to subscribers. |
| `TlsConfig { cert_pem, key_pem }` | PEM paths for the certificate chain and private key. |

`wake` is called whenever a request is queued, so a sleeping UI can process it. Dropping the server
stops the accept thread; client threads notice within about 50 ms.

## Transport behaviour

- **Plain `ws://` is the default and unchanged.** Loopback only unless `allow_network`, which
  requires a password (`a password is required to let other PCs connect`).
- **8 concurrent connections**, identified or not. A ninth is accepted at TCP level and closed
  before the WebSocket handshake.
- Each connection gets a bounded event queue (256); a slow client drops events, it is not
  disconnected.
- A new connection has 10 s for its TLS and WebSocket handshakes; the serve loop then polls with a
  50 ms read timeout so a stalled client cannot hold a thread.
- The password, its challenge/salt and its hash are never logged and never appear in any status.

## TLS (`wss://`), opt-in

Pass `Some(TlsConfig { cert_pem, key_pem })` to `start_on_with_tls`; with `None` nothing changes.

```rust
let tls = TlsConfig {
    cert_pem: "C:\\certs\\remote.pem".into(), // leaf first, then intermediates
    key_pem: "C:\\certs\\remote-key.pem".into(), // PKCS#8, PKCS#1 or SEC1 PEM
};
let server = RemoteServer::start_on_with_tls(true, 4455, Some(pw), Some(tls), calls, wake)?;
```

- **Both files are read once, before the port is bound.** A missing path, an unreadable file, a
  file with no certificate, a file with no private key, or a certificate/key pair rustls refuses
  fails the start with an error that names the file. There is **no fallback to plain `ws://`**: a
  half-configured TLS server refuses to listen rather than quietly serving unencrypted.
- **The TLS handshake runs before anything else.** A peer that fails it (a plain `ws://` client, a
  port scanner) gets no Hello, no authentication challenge and no request processing, and its
  client slot is released as soon as its thread ends. The 8-client cap and the password check are
  unchanged and apply inside TLS.
- **TLS 1.2 and 1.3, server side only, no client certificates.** rustls with the `ring` provider:
  no `native-tls`, no OpenSSL, no system trust store is consulted at runtime. The certificate is
  the operator's: Ferrous does not generate, renew, chain or validate it, does not check the host
  name a client uses, and does not do OCSP/CRL. Clients must trust the issuing CA themselves.
- Changing the certificate or key needs a restart (the files are read at start).
- A failed TLS handshake is logged as `remote client: TLS handshake: …` (an address and a rustls
  error, never the password or any message content).

The rustls server configuration is built with `ServerConfig::builder_with_provider` and an explicit
`ring` provider, so it does not depend on a process-wide rustls default provider.

## Tests

```powershell
cargo test -p ferrous-remote
cargo clippy -p ferrous-remote --all-targets -- -D warnings
cargo fmt -p ferrous-remote -- --check
```

- Protocol: auth against the documented algorithm, Hello/Identify/requests/batches/events, wrong
  password (close 4009), Reidentify cannot skip authentication.
- Transport: password required for network access, random 32-character tokens.
- TLS: a self-signed CA and `localhost` leaf are generated with `rcgen` in a temp directory (never
  committed). A real rustls client handshakes over `wss://` and gets Hello, identifies with the
  password, sends a request and receives the reply, and a wrong password is refused with 4009. A
  plain `ws://` client is rejected on the TLS port (more times than the client cap, to prove the
  slots are given back) and a real TLS client still connects afterwards. Missing certificate,
  missing key, non-PEM certificate and a key file without a key all refuse to start with a message
  naming the file, and do so before the bind (tested against an occupied port). The plain listener
  reports `is_tls() == false` and still serves.
