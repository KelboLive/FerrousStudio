//! Wire format: `[u32 big-endian length][body]`. The body is
//! `[u8 type][payload]`, AEAD-sealed when the link has a PIN.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 2: lossless frames are LZ4-compressed in parallel chunks; REPEAT messages.
/// 3: whole-frame libjpeg-turbo JPEG; timestamps in microseconds; the
///    hardware codec carries NV12 end to end.
/// 4: SPAKE2 (pakery-spake2 ristretto255) replaces the PIN/SHA-256 handshake.
pub const PROTO_VERSION: u32 = 4;
/// Upper bound on one message (a lossless 4K keyframe is ~33 MB raw).
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;

pub mod kind {
    pub const AUTH: u8 = 1;
    pub const VIDEO: u8 = 2;
    pub const STREAM: u8 = 3;
    pub const AUDIO: u8 = 4;
    pub const PING: u8 = 5;
    pub const PONG: u8 = 6;
    /// The picture hasn't changed since the last frame: `[u64 timestamp_ms]`.
    pub const REPEAT: u8 = 7;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodecKind {
    Jpeg,
    Lossless,
    /// FFmpeg-encoded byte stream (H.264/HEVC in MPEG-TS).
    Stream,
}

impl CodecKind {
    /// Stable one-byte form for the lock-free `SenderStats` readout. **Not** the wire encoding:
    /// the handshake serializes the enum by name with serde. `0` is reserved for "not published yet",
    /// so a default `SenderStats` does not claim to be JPEG.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Jpeg => 1,
            Self::Lossless => 2,
            Self::Stream => 3,
        }
    }

    /// Inverse of [`CodecKind::as_u8`]; `None` for `0` and any unknown byte.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Jpeg),
            2 => Some(Self::Lossless),
            3 => Some(Self::Stream),
            _ => None,
        }
    }
}

/// First message, sent in the clear by the sender. The whole serialized message is the associated
/// data for the PAKE, so changing a field breaks the key confirmation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hello {
    pub proto: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: CodecKind,
    pub audio: bool,
    pub encrypted: bool,
}

/// Direction keys for the record layer, derived from the PAKE session key.
pub fn record_keys(session: &[u8]) -> ([u8; 32], [u8; 32]) {
    let derive = |label: &[u8]| -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"ferrous-link-v4/");
        h.update(label);
        h.update(b"|");
        h.update(session);
        h.finalize().into()
    };
    (derive(b"sender-to-receiver"), derive(b"receiver-to-sender"))
}

/// Per-direction AEAD with a counter nonce. `None` = plaintext link.
pub struct Cipher {
    aead: Option<ChaCha20Poly1305>,
    direction: u8,
    counter: u64,
}

impl Cipher {
    pub fn new(key: Option<[u8; 32]>, direction: u8) -> Self {
        Self {
            aead: key.map(|k| ChaCha20Poly1305::new(&Key::from(k))),
            direction,
            counter: 0,
        }
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[0] = self.direction;
        n[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        n
    }

    pub fn seal(&mut self, body: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        let n = self.nonce();
        match &self.aead {
            Some(a) => a
                .encrypt(&Nonce::from(n), body.as_slice())
                .map_err(|_| anyhow::anyhow!("encrypt failed")),
            None => Ok(body),
        }
    }

    pub fn open(&mut self, body: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        let n = self.nonce();
        match &self.aead {
            Some(a) => a
                .decrypt(&Nonce::from(n), body.as_slice())
                .map_err(|_| anyhow::anyhow!("wrong PIN or corrupted data")),
            None => Ok(body),
        }
    }
}

/// Socket tuning for a Link connection.
///
/// **The send/receive buffers are left to the OS** (AUDIT-LINK-FULL L1). This used to pin both at
/// 4 MB "because a 1080p JPEG is several hundred KB and some Windows defaults are 64 KB", but setting
/// `SO_SNDBUF`/`SO_RCVBUF` explicitly disables the stack's autotuning and turns the buffer into a
/// fixed amount of *stale video the application can never see or drop*: at 1080p60 q85 (9–15 MB/s) 4 MB
/// is **0.27–0.44 s**, at 40 Mbps 0.8 s, at 20 Mbps 1.6 s — more than the 250 ms bound the soak
/// enforces, and invisible to `queue_bytes` (which counts only what is still in the app's newest-wins
/// deque). Autotuning sizes the buffer to the path's bandwidth-delay product, which is what a
/// low-latency link wants; the app-level queue budget (`sender::queue_budget`) still bounds what the
/// app holds.
///
/// `FERROUS_LINK_SNDBUF` / `FERROUS_LINK_RCVBUF` (bytes) pin a size when a measurement needs a fixed
/// one; both are off by default. [`socket_buffers`] reports what the connection actually ended up
/// with, so a UI/soak can print the real bound instead of assuming it.
pub fn tune_socket(s: &std::net::TcpStream) {
    let sock = socket2::SockRef::from(s);
    let _ = s.set_nodelay(true);
    if let Some(bytes) = env_buffer("FERROUS_LINK_SNDBUF") {
        let _ = sock.set_send_buffer_size(bytes);
    }
    if let Some(bytes) = env_buffer("FERROUS_LINK_RCVBUF") {
        let _ = sock.set_recv_buffer_size(bytes);
    }
}

/// A buffer size from the environment, in bytes; `None` when unset, zero or unparsable.
fn env_buffer(name: &str) -> Option<usize> {
    parse_buffer(std::env::var_os(name).as_deref())
}

/// [`env_buffer`]'s parsing, split out so it can be tested without touching the process environment.
fn parse_buffer(value: Option<&std::ffi::OsStr>) -> Option<usize> {
    let v = value?.to_str()?.trim().parse().ok()?;
    (v > 0).then_some(v)
}

/// The connection's effective `(send, receive)` kernel buffer sizes in bytes, as the OS reports them
/// (`getsockopt(SO_SNDBUF/SO_RCVBUF)`); `(0, 0)` where the platform cannot say.
///
/// This is the **capacity**, not the occupancy: no TCP stack exposes "how many bytes are queued in
/// the kernel" portably, and Windows does not expose it at all. It matters because the honest
/// worst-case backlog of a Link is `queue_budget + SO_SNDBUF + peer SO_RCVBUF`, of which the app only
/// counts the first term — publishing the other two is what lets a UI stop pretending `queue_bytes`
/// is the whole story.
pub fn socket_buffers(s: &std::net::TcpStream) -> (u64, u64) {
    let sock = socket2::SockRef::from(s);
    match (sock.send_buffer_size(), sock.recv_buffer_size()) {
        (Ok(send), Ok(recv)) => (send as u64, recv as u64),
        _ => (0, 0),
    }
}

/// Writes length-prefixed messages, sealing them when the link has a PIN.
/// The length and body go out in one write (with no-delay on, two writes
/// sent a separate 4-byte packet per message), and plaintext bodies are
/// written straight from the shared buffer, without a copy.
pub struct MessageWriter<W: Write> {
    inner: std::io::BufWriter<W>,
}

impl<W: Write> MessageWriter<W> {
    pub fn new(w: W) -> Self {
        Self {
            inner: std::io::BufWriter::with_capacity(256 * 1024, w),
        }
    }

    pub fn send(&mut self, cipher: &mut Cipher, body: &[u8]) -> anyhow::Result<()> {
        if cipher.aead.is_some() {
            let sealed = cipher.seal(body.to_vec())?;
            write_raw(&mut self.inner, &sealed)?;
        } else {
            cipher.counter += 1; // keep nonce counters in step either way
            write_raw(&mut self.inner, body)?;
        }
        self.inner.flush()?;
        Ok(())
    }

    /// The underlying writer (anything unflushed is discarded).
    pub fn into_inner(self) -> W {
        self.inner.into_parts().0
    }
}

/// Upper bound on a handshake message (the Hello or its reply): the Hello is a small JSON object.
pub const MAX_HANDSHAKE: usize = 64 * 1024;

pub fn write_raw(w: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(body)
}

pub fn read_raw(r: &mut impl Read) -> anyhow::Result<Vec<u8>> {
    read_raw_limited(r, MAX_MESSAGE)
}

/// Like [`read_raw`], but stops waiting when `stop` is set. The stream must have a read timeout:
/// timeouts are retried and the partial length/body is kept, so a timeout cannot lose framing. With
/// a `deadline`, a peer that never answers is given up on instead of pinning the thread.
pub fn read_raw_interruptible(
    r: &mut impl Read,
    max: usize,
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> anyhow::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    read_exact_interruptible(r, &mut len, stop, deadline)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        anyhow::bail!("message too large ({len} bytes, limit {max})");
    }
    let mut body = vec![0u8; len];
    read_exact_interruptible(r, &mut body, stop, deadline)?;
    Ok(body)
}

fn read_exact_interruptible(
    r: &mut impl Read,
    buf: &mut [u8],
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> anyhow::Result<()> {
    use std::io::ErrorKind;
    let mut filled = 0;
    while filled < buf.len() {
        if stop.load(Ordering::Relaxed) {
            anyhow::bail!("stopped");
        }
        match r.read(&mut buf[filled..]) {
            Ok(0) => return Err(std::io::Error::from(ErrorKind::UnexpectedEof).into()),
            Ok(n) => filled += n,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if deadline.is_some_and(|at| Instant::now() >= at) {
                    anyhow::bail!("the other side stopped responding");
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Like [`read_raw`], but refuses a length above `max` before allocating. Handshake messages are
/// read before either side is authenticated, so a stranger must not be able to ask for 64 MB.
pub fn read_raw_limited(r: &mut impl Read, max: usize) -> anyhow::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        anyhow::bail!("message too large ({len} bytes, limit {max})");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(body)
}

pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(payload.len() + 1);
    v.push(kind);
    v.extend_from_slice(payload);
    v
}

/// Wall-clock microseconds (frame timestamps, latency and pacing).
pub fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// Cryptographically random bytes as lowercase hex. Fails rather than returning zeroes: a salt of
/// zeroes would reuse a key (and its nonces) on every connection.
pub fn random_hex(bytes: usize) -> anyhow::Result<String> {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b)
        .map_err(|e| anyhow::anyhow!("the OS random number generator failed: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_roundtrip_and_wrong_pin() {
        let key = [7u8; 32];
        let mut tx = Cipher::new(Some(key), 1);
        let mut rx = Cipher::new(Some(key), 1);
        let mut bad = Cipher::new(Some([9u8; 32]), 1);
        let sealed = tx.seal(frame(kind::PING, b"hello")).unwrap();
        assert_ne!(&sealed[1..6], b"hello", "ciphertext isn't plaintext");
        assert!(bad.open(sealed.clone()).is_err());
        assert_eq!(rx.open(sealed).unwrap(), frame(kind::PING, b"hello"));
        // Counters advance in lockstep.
        let s2 = tx.seal(vec![9]).unwrap();
        assert_eq!(rx.open(s2).unwrap(), vec![9]);
    }

    #[test]
    fn receive_timing_does_not_change_the_wire_protocol() {
        // B11 stamps are local to the receiver. The version, message kinds and Hello shape stay as
        // they were: adding a timestamp to the wire would need a protocol revision.
        assert_eq!(PROTO_VERSION, 4);
        assert_eq!(
            [
                kind::AUTH,
                kind::VIDEO,
                kind::STREAM,
                kind::AUDIO,
                kind::PING,
                kind::PONG,
                kind::REPEAT,
            ],
            [1, 2, 3, 4, 5, 6, 7]
        );
        let hello = Hello {
            proto: PROTO_VERSION,
            name: "x".into(),
            width: 320,
            height: 180,
            fps: 60,
            codec: CodecKind::Jpeg,
            audio: true,
            encrypted: false,
        };
        let value = serde_json::to_value(hello).unwrap();
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "audio",
                "codec",
                "encrypted",
                "fps",
                "height",
                "name",
                "proto",
                "width"
            ]
        );
    }

    #[test]
    fn handshake_reads_are_bounded_before_allocating() {
        let mut too_big = Vec::new();
        write_raw(&mut too_big, &[0u8; 4096]).unwrap();
        assert!(read_raw_limited(&mut too_big.as_slice(), 1024).is_err());

        let mut exact = Vec::new();
        write_raw(&mut exact, &[7u8; 1024]).unwrap();
        assert_eq!(
            read_raw_limited(&mut exact.as_slice(), 1024).unwrap(),
            vec![7u8; 1024]
        );
    }

    #[test]
    fn random_hex_is_not_zero_and_fails_closed() {
        let salt = random_hex(16).expect("salt");
        assert_eq!(salt.len(), 32);
        assert_ne!(salt, "0".repeat(32));
    }

    /// AUDIT-LINK-FULL L1: the buffers are the OS's, not a 4 MB pin, and the connection can report
    /// what it actually got (that is what the sender publishes instead of pretending `queue_bytes`
    /// is the whole backlog).
    #[test]
    fn tuning_leaves_the_buffers_to_the_os_and_reports_them() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _peer = listener.accept().unwrap().0;
        tune_socket(&stream);
        let (send, recv) = socket_buffers(&stream);
        eprintln!("loopback kernel buffers after tune_socket: {send} / {recv} bytes");
        assert!(send > 0 && recv > 0, "the OS reports {send}/{recv}");
        assert!(
            send < 4 * 1024 * 1024 && recv < 4 * 1024 * 1024,
            "no 4 MB pin: {send}/{recv}"
        );
        // 1080p60 q85 is 9-15 MB/s, so a 4 MB buffer was 0.27-0.44 s of stale video; the OS default
        // here is a fraction of one frame's worth and grows with the path instead.
        assert!(
            send <= 1024 * 1024,
            "a small default, grown by autotuning: {send}"
        );
    }

    #[test]
    fn buffer_overrides_parse_and_reject_junk() {
        use std::ffi::OsStr;
        assert_eq!(parse_buffer(Some(OsStr::new("524288"))), Some(512 * 1024));
        assert_eq!(parse_buffer(Some(OsStr::new(" 65536 "))), Some(65536));
        assert_eq!(parse_buffer(Some(OsStr::new("0"))), None);
        assert_eq!(parse_buffer(Some(OsStr::new("-1"))), None);
        assert_eq!(parse_buffer(Some(OsStr::new("big"))), None);
        assert_eq!(parse_buffer(None), None);
    }

    struct Flaky {
        data: Vec<u8>,
        timeouts: usize,
    }

    impl std::io::Read for Flaky {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.timeouts > 0 {
                self.timeouts -= 1;
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            let n = buf.len().min(self.data.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data.drain(..n);
            Ok(n)
        }
    }

    #[test]
    fn interruptible_read_retries_timeouts_and_honours_stop() {
        let body = frame(kind::PING, b"hi");
        let mut wire = Vec::new();
        write_raw(&mut wire, &body).unwrap();
        let mut flaky = Flaky {
            data: wire,
            timeouts: 3,
        };
        let stop = AtomicBool::new(false);
        assert_eq!(
            read_raw_interruptible(&mut flaky, 1024, &stop, None).unwrap(),
            body
        );

        let mut stalled = Flaky {
            data: Vec::new(),
            timeouts: 1000,
        };
        let stop = AtomicBool::new(false);
        assert!(read_raw_interruptible(&mut stalled, 1024, &stop, Some(Instant::now())).is_err());

        let stop = AtomicBool::new(true);
        assert!(read_raw_interruptible(&mut stalled, 1024, &stop, None).is_err());
    }

    #[test]
    fn malformed_handshake_and_frame_bytes_never_panic() {
        let mut seed = 0x9E37_79B9u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        };
        for _ in 0..2000 {
            let len = (next() % 256) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let mut cursor = bytes.as_slice();
            let _ = read_raw_limited(&mut cursor, 1024);
            let _ = serde_json::from_slice::<Hello>(&bytes);
            let mut cipher = Cipher::new(Some([7u8; 32]), 1);
            let _ = cipher.open(bytes.clone());
            let _ = crate::codec::parse_header(&bytes);
        }
    }
}
