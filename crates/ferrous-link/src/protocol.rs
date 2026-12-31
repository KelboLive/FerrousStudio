//! Wire format: `[u32 big-endian length][body]`. The body is
//! `[u8 type][payload]`, AEAD-sealed when the link has a PIN.
//!
//! The record is built **in one buffer** (`[len][body]`, sealed in place) and a frame's worth of
//! records is handed to the socket in one `write_all`, so the length never travels as its own TCP
//! segment and the AEAD no longer copies the payload out of it.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{AeadInOut, KeyInit};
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
    /// Authentication message kind.
    pub const AUTH: u8 = 1;
    /// Video message kind.
    pub const VIDEO: u8 = 2;
    /// Encoded-stream message kind.
    pub const STREAM: u8 = 3;
    /// Audio message kind.
    pub const AUDIO: u8 = 4;
    /// Ping message kind.
    pub const PING: u8 = 5;
    /// Pong message kind.
    pub const PONG: u8 = 6;
    /// The picture hasn't changed since the last frame: `[u64 timestamp_ms]`.
    pub const REPEAT: u8 = 7;
    /// Receiver → sender, no payload: "the next picture must start a new chain".
    ///
    /// Sent when a receiver resumes from an idle period (C5(b)) or could not read a picture: it has
    /// not decoded the last one, so neither a delta nor "unchanged" means anything to it. An encoded
    /// stream is answered with its tables, its newest keyframe and all that followed. Additive to protocol 4 — a peer that does not know it falls into its
    /// "unknown kind" arm and ignores the message (the receiver's `_` match arm, the sender's
    /// `body.first() == Some(&kind::PING)` test), so no version bump is needed. A sender that
    /// ignores it still sends a keyframe every 120 pictures, and the receiver's key-wait deadline
    /// falls back to a reconnect (a fresh join always forces one).
    pub const WANT_KEY: u8 = 8;
}

/// Wire codec: JPEG, lossless, or encoded stream.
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
    /// Creates a cipher; `None` key means plaintext.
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

    /// Seals `body` and returns the wire bytes.
    pub fn seal(&mut self, body: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        let mut buf = body;
        self.seal_region(&mut buf, 0)?;
        Ok(buf)
    }

    /// Seals `buf[start..]` **in place** and appends the 16-byte tag, so the wire bytes are exactly
    /// `ciphertext || tag` — the same bytes [`chacha20poly1305::aead::Aead::encrypt`] returned.
    ///
    /// Ownership: the plaintext lives in a `Vec` the caller hands over at an offset (the record
    /// layer's staging buffer, past the 4-byte length), and ChaCha20 XORs the keystream into that
    /// same slice, so nothing aliases it while the seal runs — the borrow checker is what proves it
    /// (`&mut Vec<u8>` for the call, `&mut Cipher` for the nonce). No ciphertext buffer is
    /// allocated and the plaintext is not kept.
    fn seal_region(&mut self, buf: &mut Vec<u8>, start: usize) -> anyhow::Result<()> {
        let n = self.nonce();
        let Some(a) = &self.aead else {
            return Ok(());
        };
        let tag = a
            .encrypt_inout_detached(&Nonce::from(n), b"", (&mut buf[start..]).into())
            .map_err(|_| anyhow::anyhow!("encrypt failed"))?;
        buf.extend_from_slice(tag.as_slice());
        Ok(())
    }

    /// Opens a sealed body **in place**: the tag is verified against `body[..len-16]`, that region
    /// is decrypted where it lies, and the tag is truncated off. The allocation the caller already
    /// made is the one that is returned — the old version decrypted into a second `Vec` per message,
    /// which is a whole payload copy on every received frame.
    pub fn open(&mut self, body: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        let n = self.nonce();
        let Some(a) = &self.aead else {
            return Ok(body);
        };
        let mut buf = body;
        a.decrypt_in_place(&Nonce::from(n), b"", &mut buf)
            .map_err(|_| anyhow::anyhow!("wrong PIN or corrupted data"))?;
        Ok(buf)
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

/// Bytes of staged records that force a write even without a picture behind the audio that staged
/// them (a burst, or a link whose video has stopped): 64 KB is ~34 audio chunks (~340 ms).
const BATCH_MAX_BYTES: usize = 64 * 1024;
/// How long the oldest staged record may wait for the frame boundary that would carry it out.
/// Slightly over one 60 fps period; a 30 fps link flushes audio at this bound instead.
const BATCH_MAX_HOLD: Duration = Duration::from_millis(20);

/// Writes length-prefixed messages, sealing them when the link has a PIN.
///
/// One record is built as `[len][body]` in a reused buffer — the body is AEAD-sealed **in place**
/// in that buffer, then the length is filled in — and records are handed to the socket in **one**
/// `write_all` per batch:
///
/// * the 4-byte length is never its own TCP segment. The old `BufWriter` only buffered writes under
///   its 256 KB capacity, so every 1080p q92 picture (300–600 KB) bypassed it and `write_raw` sent
///   the length as a separate 4-byte write — with `TCP_NODELAY`, its own segment;
/// * a frame's worth of messages costs one write, not one per message. The old code flushed after
///   every `send`, so its `BufWriter` coalesced nothing;
/// * the seal no longer allocates: the old path did `body.to_vec()` (copy) → `encrypt` (second
///   copy + allocation) per message.
///
/// The batch boundary is the picture record (`VIDEO`/`STREAM`/`REPEAT`), which is what makes a
/// frame one write. Audio is the only record that waits for it — bounded by `BATCH_MAX_BYTES` and
/// `BATCH_MAX_HOLD` so audio-only stretches still leave the buffer on their own. Order is never
/// changed: staged records are written in the order they were sent.
pub struct MessageWriter<W: Write> {
    inner: W,
    /// Complete records — `[u32 len][body]` repeated — not yet written.
    staged: Vec<u8>,
    /// When the oldest staged record was staged; `None` while `staged` is empty.
    since: Option<Instant>,
    /// `write_all` calls made: one per batch, which is the per-frame cost this layer pays.
    writes: u64,
    /// Payload bytes accepted by `send` (not framing, not the tag).
    bytes: u64,
}

impl<W: Write> MessageWriter<W> {
    /// Creates a batched writer over `w`.
    pub fn new(w: W) -> Self {
        Self {
            inner: w,
            staged: Vec::with_capacity(BATCH_MAX_BYTES),
            since: None,
            writes: 0,
            bytes: 0,
        }
    }

    /// Seals and stages one message.
    pub fn send(&mut self, cipher: &mut Cipher, body: &[u8]) -> anyhow::Result<()> {
        // One record, in place: reserve the length, copy the body in once (it arrives borrowed, so
        // this is the single copy that makes `[len][body]` contiguous), seal over it, fill the len.
        let start = self.staged.len();
        self.staged.extend_from_slice(&[0u8; 4]);
        self.staged.extend_from_slice(body);
        cipher.seal_region(&mut self.staged, start + 4)?;
        let len = (self.staged.len() - start - 4) as u32;
        self.staged[start..start + 4].copy_from_slice(&len.to_be_bytes());
        self.bytes += body.len() as u64;
        self.since.get_or_insert_with(Instant::now);
        if self.staged.len() >= BATCH_MAX_BYTES || ends_batch(body) || self.held_too_long() {
            self.flush()?;
        }
        Ok(())
    }

    /// Writes everything staged in one `write_all`. This is the only place the record layer touches
    /// the socket; idempotent, so a caller may flush eagerly.
    pub fn flush(&mut self) -> anyhow::Result<()> {
        if self.staged.is_empty() {
            return Ok(());
        }
        self.inner.write_all(&self.staged)?;
        self.inner.flush()?;
        self.staged.clear(); // keeps the capacity for the next batch
        self.since = None;
        self.writes += 1;
        Ok(())
    }

    /// `write_all` calls made so far (the segment count this layer costs, per frame or in total).
    pub fn writes(&self) -> u64 {
        self.writes
    }

    /// Bytes staged but not yet written.
    pub fn staged_len(&self) -> usize {
        self.staged.len()
    }

    /// Capacity of the reused record buffer (it grows to the largest batch and stops there).
    pub fn staged_capacity(&self) -> usize {
        self.staged.capacity()
    }

    fn held_too_long(&self) -> bool {
        self.since.is_some_and(|t| t.elapsed() >= BATCH_MAX_HOLD)
    }

    /// The underlying writer. Anything staged is written first (best effort): a staged record is
    /// one the far end is still waiting for.
    pub fn into_inner(mut self) -> W {
        let _ = self.flush();
        self.inner
    }
}

/// Whether the record just staged closes a batch. Only audio rides along with the next picture;
/// everything else (a picture, a PONG, a record this layer does not know) is written at once.
fn ends_batch(body: &[u8]) -> bool {
    !matches!(body.first(), Some(&kind::AUDIO))
}

/// Upper bound on a handshake message (the Hello or its reply): the Hello is a small JSON object.
pub const MAX_HANDSHAKE: usize = 64 * 1024;

/// One handshake/`Hello` record, `[len][body]`, in a single write.
///
/// Handshake messages are a handful per connection, so the small buffer here is free; what it buys
/// is the same guarantee as [`MessageWriter`] — the 4-byte length is never a segment of its own.
pub fn write_raw(w: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    let mut record = Vec::with_capacity(4 + body.len());
    record.extend_from_slice(&(body.len() as u32).to_be_bytes());
    record.extend_from_slice(body);
    w.write_all(&record)
}

/// Reads one length-prefixed raw record.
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

/// Prefixes `payload` with its `kind` byte.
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
        // C5(b) added `WANT_KEY` **without** a version bump, because both parse paths ignore a kind
        // they do not know: the receiver's dispatch has a `_` arm and the sender only reacts to
        // PING/WANT_KEY. An old peer therefore drops the message instead of erroring or
        // disconnecting, which is what makes the addition safe inside protocol 4.
        assert_eq!(
            [
                kind::AUTH,
                kind::VIDEO,
                kind::STREAM,
                kind::AUDIO,
                kind::PING,
                kind::PONG,
                kind::REPEAT,
                kind::WANT_KEY,
            ],
            [1, 2, 3, 4, 5, 6, 7, 8]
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

    /// A writer that counts `write` calls: each call is one place this layer hands the socket bytes,
    /// i.e. the segmentation it decides and the `flush` count the old code paid per message.
    #[derive(Default)]
    struct Segments {
        data: Vec<u8>,
        writes: usize,
    }

    impl Write for Segments {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            self.data.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The pre-change record bytes: `[len][Aead::encrypt(nonce, body)]`, built the slow way so the
    /// test pins the wire format rather than the implementation that produces it.
    fn reference_record(key: [u8; 32], counter: u64, direction: u8, body: &[u8]) -> Vec<u8> {
        use chacha20poly1305::aead::Aead;
        let a = ChaCha20Poly1305::new(&Key::from(key));
        let mut n = [0u8; 12];
        n[0] = direction;
        n[4..].copy_from_slice(&counter.to_be_bytes());
        let sealed = a.encrypt(&Nonce::from(n), body).unwrap();
        let mut rec = Vec::with_capacity(4 + sealed.len());
        rec.extend_from_slice(&(sealed.len() as u32).to_be_bytes());
        rec.extend_from_slice(&sealed);
        rec
    }

    /// L2/C7: a record over the old 256 KB `BufWriter` capacity used to bypass it, so its 4-byte
    /// length went out as its own segment and the body as another. It is now one write, and the
    /// bytes on the wire are exactly what the old `[len][encrypt]` produced.
    #[test]
    fn a_large_sealed_record_goes_out_whole_in_one_write_and_unchanged() {
        let key = [7u8; 32];
        // 1080p q92 is 300-600 KB; 300 KB is over the old buffer capacity.
        let body: Vec<u8> = (0..300 * 1024).map(|i| (i % 251) as u8).collect();
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(Some(key), 1);
        w.send(&mut tx, &body).unwrap();
        assert_eq!(w.writes(), 1, "one write for a >256 KB record");
        assert_eq!(w.staged_len(), 0, "nothing left buffered");
        let sink = w.into_inner();
        assert_eq!(sink.writes, 1);
        assert_eq!(
            sink.data,
            reference_record(key, 0, 1, &body),
            "the wire bytes did not change"
        );
        // ...and it arrives intact.
        let mut cursor = sink.data.as_slice();
        let mut rx = Cipher::new(Some(key), 1);
        assert_eq!(rx.open(read_raw(&mut cursor).unwrap()).unwrap(), body);
    }

    /// L2: the batch boundary is the picture, so a frame's worth of messages (audio chunks, then
    /// the picture record) is **one** write, for a real 200 KB picture and for a 9-byte REPEAT.
    #[test]
    fn one_frame_of_messages_costs_one_write() {
        let audio = frame(kind::AUDIO, &[0u8; 1920]);
        let picture = frame(kind::VIDEO, &[1u8; 200 * 1024]);
        let repeat = frame(kind::REPEAT, &[0u8; 8]);
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(None, 1);
        for _ in 0..10 {
            w.send(&mut tx, &audio).unwrap();
            w.send(&mut tx, &audio).unwrap();
            w.send(&mut tx, &picture).unwrap();
        }
        assert_eq!(w.writes(), 10, "one write per frame with a picture");
        for _ in 0..10 {
            w.send(&mut tx, &audio).unwrap();
            w.send(&mut tx, &audio).unwrap();
            w.send(&mut tx, &repeat).unwrap();
        }
        assert_eq!(
            w.writes(),
            20,
            "a REPEAT closes the batch like any other picture"
        );
        // The order the receiver sees is the order they were sent: audio, audio, picture, repeated.
        let sink = w.into_inner();
        let mut cursor = sink.data.as_slice();
        let mut kinds = Vec::new();
        while !cursor.is_empty() {
            let body = read_raw(&mut cursor).unwrap();
            kinds.push(body[0]);
        }
        assert_eq!(kinds.len(), 60);
        for (i, k) in kinds.iter().enumerate() {
            let expected = match i % 3 {
                2 if i < 30 => kind::VIDEO,
                2 => kind::REPEAT,
                _ => kind::AUDIO,
            };
            assert_eq!(*k, expected, "message {i}");
        }
    }

    /// Audio is the only record that waits for the picture, and never past the byte or time bound.
    #[test]
    fn audio_is_held_only_until_the_size_or_time_bound() {
        let audio = frame(kind::AUDIO, &[0u8; 4096]);
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(None, 2);
        w.send(&mut tx, &audio).unwrap();
        assert_eq!(w.writes(), 0, "one audio record waits for the picture");
        assert_eq!(w.staged_len(), audio.len() + 4);
        // A staged record older than the hold gets its own write.
        w.since = Some(Instant::now() - BATCH_MAX_HOLD);
        w.send(&mut tx, &audio).unwrap();
        assert_eq!(w.writes(), 1, "the hold times out");
        assert_eq!(w.staged_len(), 0);

        // ...and so does a batch that reaches the byte bound, with no picture in sight.
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(None, 2);
        let mut sent = 0;
        while w.writes() == 0 {
            w.send(&mut tx, &audio).unwrap();
            sent += 1;
            assert!(sent < 64, "the byte bound never fired");
        }
        assert_eq!(w.writes(), 1);
        assert!(sent >= BATCH_MAX_BYTES / audio.len(), "flushed at {sent}");
        assert_eq!(w.staged_len(), 0);
    }

    /// The plaintext path takes the same single-buffer framing (and, unlike the old code, does not
    /// emit the length as a separate write).
    #[test]
    fn plaintext_records_are_framed_and_written_once() {
        let body = vec![9u8; 300 * 1024];
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(None, 1);
        w.send(&mut tx, &body).unwrap();
        assert_eq!(w.writes(), 1);
        let sink = w.into_inner();
        let mut expect = Vec::new();
        write_raw(&mut expect, &body).unwrap();
        assert_eq!(sink.data, expect);
        let mut cursor = sink.data.as_slice();
        assert_eq!(read_raw(&mut cursor).unwrap(), body);
    }

    /// The record buffer is reused: after the first large frame its capacity stops growing, and it
    /// is empty between frames (so a frame is one write, not one write per message).
    #[test]
    fn the_record_buffer_is_reused_across_frames() {
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(Some([1u8; 32]), 1);
        let audio = frame(kind::AUDIO, &[0u8; 1920]);
        let video = frame(kind::VIDEO, &[2u8; 120 * 1024]);
        let mut grown = 0;
        for i in 0..100 {
            w.send(&mut tx, &audio).unwrap();
            w.send(&mut tx, &video).unwrap();
            if i == 0 {
                grown = w.staged_capacity();
                assert!(grown >= video.len() + 4, "grew to {grown}");
            }
            assert_eq!(
                w.staged_capacity(),
                grown,
                "capacity is reused, not reallocated"
            );
            assert_eq!(w.staged_len(), 0);
            assert_eq!(w.writes(), i + 1);
        }
    }

    /// Both ends seal and open **in the buffer they were given** — the tag is appended/truncated in
    /// place — and a short or corrupted record is refused rather than panicking.
    #[test]
    fn seal_and_open_happen_in_place_and_refuse_short_records() {
        let key = [3u8; 32];
        let body = frame(kind::AUDIO, &[5u8; 4096]);
        let mut tx = Cipher::new(Some(key), 1);
        let sealed = tx.seal(body.clone()).unwrap();
        assert_eq!(sealed.len(), body.len() + 16, "ciphertext then tag");
        let reference = reference_record(key, 0, 1, &body);
        assert_eq!(sealed.as_slice(), &reference[4..]);
        assert!(!sealed.starts_with(&body), "the body is not on the wire");

        let mut rx = Cipher::new(Some(key), 1);
        let opened = rx.open(sealed).unwrap();
        assert_eq!(opened.len(), body.len(), "the tag is truncated off");
        assert_eq!(opened, body);

        // Shorter than a tag, and a flipped tag byte: an error, never a panic or a short read.
        let mut rx = Cipher::new(Some(key), 1);
        assert!(rx.open(vec![0u8; 12]).is_err());
        let mut rx = Cipher::new(Some(key), 1);
        let mut bad = reference_record(key, 0, 1, &body);
        let last = bad.len() - 1;
        bad[last] ^= 0xFF;
        assert!(rx.open(bad[4..].to_vec()).is_err());
    }

    /// The nonce counter still advances once per message on an open link, so a PIN added mid-session
    /// (or a handshake record) cannot desynchronise the two ends.
    #[test]
    fn the_nonce_counter_keeps_step_for_plaintext_links() {
        let mut w = MessageWriter::new(Segments::default());
        let mut tx = Cipher::new(None, 1);
        for _ in 0..3 {
            w.send(&mut tx, &frame(kind::PING, b"x")).unwrap();
        }
        assert_eq!(tx.counter, 3);
    }
}
