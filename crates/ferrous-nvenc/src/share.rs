//! Sharing one encoder session between several outputs.
//!
//! A stream and a recording with identical encoding settings should not open two NVENC sessions and
//! encode the picture twice. This module is the encoder-side half of that: a stable hash of the
//! encoding-relevant [`Config`] and a fan-out hub that gives each output its own bounded packet
//! queue. The Windows session wrapper is in [`crate::session`]; everything here is platform-neutral
//! and tested without a GPU.
//!
//! ## What can be shared, and what cannot (D5)
//!
//! [`crate::share::ConfigHash`] covers only settings that change the compressed pictures:
//!
//! * codec;
//! * input and output size;
//! * frame rate;
//! * rate control mode and its bitrate / quality / quantiser;
//! * preset;
//! * the B-frame count that is actually used (AV1 ignores B-frames);
//! * B-frames as references (`b_ref`);
//! * look-ahead on/off (the depth is process-wide, from `FERROUS_NVENC_LOOKAHEAD`);
//! * multipass;
//! * colour (fixed today: BT.709, limited range, as [`crate::encoder`] hard-codes it).
//!
//! Deliberately **excluded** from the hash, because they are per-consumer:
//!
//! * `keyframe_interval_frames` — a replay buffer needs a shorter GOP than a stream even when the
//!   pictures are otherwise identical. The hash ignores it, but [`crate::share::ConsumerHub::attach`] requires
//!   the consumer's cadence to equal the session's; the registry therefore keeps a separate
//!   session for a different cadence instead of reusing one it cannot serve.
//! * dynamic bitrate — it changes the rate controller while running, so it is not representable in
//!   [`Config`] and cannot be shared. [`crate::share::AttachOptions::dynamic_bitrate`] makes `attach` reject it;
//!   the engine must keep such an output on its own (legacy) encoder.
//!
//! `b_ref` is included conservatively even where the GPU or codec would ignore it: two configs that
//! differ only there may get separate sessions, which is safe. Over-sharing would not be.
//!
//! ## Threading and ownership
//!
//! * The encoder thread calls [`crate::share::ConsumerHub::publish`] from the NVENC sink. `publish` only copies
//!   the packet once (into an [`crate::share::OwnedPacket`] shared by every consumer) and appends to each queue
//!   under a short mutex; it **never waits for a consumer**, so a slow muxer cannot stall encoding.
//! * Each [`crate::share::Consumer`] may be drained from any thread (normally the output's muxer thread).
//! * `detach` is a control-path operation. It does not join the encoder thread; it asks the session
//!   to stop asynchronously. The last detach (or the idle grace expiring) does that, and the session
//!   is closed when its worker thread exits.
//! * Queues are bounded by [`crate::share::AttachOptions::queue_capacity`]. When full, the policy is to drop the
//!   oldest or the newest packet and count it; the queue length never grows past the bound.
//!
//! ## Stopping without losing the tail (E3)
//!
//! A stop must not close the queue before the encoder's end-of-stream flush has run: NVENC holds up
//! to `pool - 1` pictures (look-ahead plus B-frame reorder), and the flush is what collects them.
//! Closing first made `publish` refuse them, `collect_one` set `ended`, and `flush` stop — up to 12
//! pictures lost per stop, and bitstream buffers destroyed with a picture still in them.
//!
//! The order is therefore:
//!
//! 1. the output's lease asks the drain thread to stop (`AtomicBool`);
//! 2. the drain calls [`crate::share::Consumer::finish`], which asks the last consumer's session to flush
//!    **without closing this queue**, and keeps receiving;
//! 3. the flush's packets arrive through the still-open queue, in order;
//! 4. once the producer has ended — or [`crate::share::FLUSH_BOUND`] expires — the drain detaches, and only then
//!    is the queue closed.
//!
//! With several consumers on one session only the last one finishes it; the others stop as soon as
//! their queue is empty, because the session keeps running for the others.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::{Codec, Config, Packet, Rate};

/// How long a consumer keeps draining after its output asked to stop, so the encoder's
/// end-of-stream flush can still deliver what it holds (up to `pool - 1` pictures, e.g. 12).
///
/// Bounded on purpose: an encoder that never finishes must not keep the output's stop alive. The
/// flush is a dozen locked bitstreams on the encoder's own thread (single-digit milliseconds); this
/// is ~100× that. When it expires the consumer detaches without the tail, logs
/// [`DrainOutcome::TimedOut`], and the stop continues exactly as it did before this existed.
pub const FLUSH_BOUND: Duration = Duration::from_millis(1000);

/// How often a draining consumer wakes to re-check the stop flag and the producer.
pub const DRAIN_POLL: Duration = Duration::from_millis(25);

/// Bumped if the digest inputs ever change, so hashes from two builds are never mixed silently.
const HASH_VERSION: u8 = 1;

/// Colour handling is fixed in [`crate::encoder`]: BGRA sRGB full range in, NV12 BT.709 limited
/// range out, signalled in the stream. It is part of the encoding identity even though [`Config`]
/// has no colour field today; if one is added, hash it here too.
const COLOUR_BT709_LIMITED: u8 = 1;

/// Stable 64-bit hash of the encoding-relevant parts of [`Config`].
///
/// This is FNV-1a over a versioned little-endian encoding of the fields, not `DefaultHasher`, so the
/// same config hashes the same way across processes and Rust versions. It is used as a registry key
/// and printed in logs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConfigHash(u64);

impl ConfigHash {
    /// Stable hash of a config, for registry keys and logs.
    pub fn of(config: &Config) -> Self {
        let mut d = Digest::new();
        d.byte(HASH_VERSION);
        d.byte(match config.codec {
            Codec::H264 => 1,
            Codec::Hevc => 2,
            Codec::Av1 => 3,
        });
        d.u32(config.input.0);
        d.u32(config.input.1);
        d.u32(config.output.0);
        d.u32(config.output.1);
        d.u32(config.fps);
        match config.rate {
            Rate::Cbr(kbps) => {
                d.byte(1);
                d.u32(kbps);
            }
            Rate::Vbr(kbps) => {
                d.byte(2);
                d.u32(kbps);
            }
            Rate::Quality(q) => {
                d.byte(3);
                d.byte(q);
            }
            Rate::Cqp(q) => {
                d.byte(4);
                d.byte(q);
            }
        }
        d.byte(config.preset);
        // What the encoder actually uses, not what was asked for: AV1 ignore B-frames.
        d.u32(config.effective_bframes());
        d.byte(u8::from(config.lookahead));
        d.byte(u8::from(config.multipass));
        d.byte(u8::from(config.b_ref));
        d.byte(COLOUR_BT709_LIMITED);
        Self(d.0)
    }

    /// The hash's raw 64-bit value.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Debug for ConfigHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ConfigHash({:#018x})", self.0)
    }
}

impl fmt::Display for ConfigHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#018x}", self.0)
    }
}

struct Digest(u64);

impl Digest {
    const fn new() -> Self {
        // FNV-1a offset basis.
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn byte(&mut self, b: u8) {
        self.0 ^= u64::from(b);
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn u32(&mut self, v: u32) {
        for b in v.to_le_bytes() {
            self.byte(b);
        }
    }
}

/// What a fan-out hub needs from the thing that owns the session.
///
/// [`crate::session::SessionGroup`] implements this over its encoder thread; tests use a mock to
/// prove lifecycle behaviour without a GPU.
pub trait SessionControl: Send + Sync {
    /// Ask the encoder to flush, finish and close, without waiting for it. Must not block.
    fn stop_async(&self);
    /// Make the next picture an IDR.
    fn force_keyframe(&self);
    /// False once the encoder thread has ended (normally or after an error).
    fn is_alive(&self) -> bool;
}

/// Metadata a [`SessionRegistry`] needs to reuse a live group.
pub trait GroupMeta {
    fn config_hash(&self) -> ConfigHash;
    fn keyframe_interval_frames(&self) -> u32;
    fn is_alive(&self) -> bool;
    fn consumer_count(&self) -> usize;
}

/// What happens when a consumer's bounded queue is full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowPolicy {
    /// Keep the newest pictures; the oldest unsent packet is dropped. Best for a live stream where
    /// latency matters more than a missing intermediate frame.
    DropOldest,
    /// Keep the oldest unsent pictures; the new packet is dropped. Best for a recording that must
    /// not skip ahead.
    DropNewest,
}

/// Per-consumer attachment settings. These are not part of [`ConfigHash`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachOptions {
    /// Bound on the consumer's unsent packet queue. Clamped to
    /// [`MAX_QUEUE_CAPACITY`](AttachOptions::MAX_QUEUE_CAPACITY).
    pub queue_capacity: usize,
    pub overflow: OverflowPolicy,
    /// The output changes its bitrate while running. Such an output cannot share a session.
    pub dynamic_bitrate: bool,
}

impl AttachOptions {
    /// Default per-consumer queue capacity.
    pub const DEFAULT_QUEUE_CAPACITY: usize = 8;
    /// Largest per-consumer queue capacity.
    pub const MAX_QUEUE_CAPACITY: usize = 1024;

    /// Default attach options.
    pub const fn new() -> Self {
        Self {
            queue_capacity: Self::DEFAULT_QUEUE_CAPACITY,
            overflow: OverflowPolicy::DropOldest,
            dynamic_bitrate: false,
        }
    }

    /// Sets the per-consumer queue capacity.
    pub const fn with_queue_capacity(mut self, capacity: usize) -> Self {
        self.queue_capacity = capacity;
        self
    }

    /// Sets what happens when a consumer queue is full.
    pub const fn with_overflow(mut self, overflow: OverflowPolicy) -> Self {
        self.overflow = overflow;
        self
    }

    /// Marks the output as changing bitrate while running (cannot share a session).
    pub const fn with_dynamic_bitrate(mut self, dynamic: bool) -> Self {
        self.dynamic_bitrate = dynamic;
        self
    }

    fn bounded_capacity(self) -> usize {
        self.queue_capacity.clamp(1, Self::MAX_QUEUE_CAPACITY)
    }
}

impl Default for AttachOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a consumer cannot attach to a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachError {
    /// The session is closing or has closed.
    Closed,
    /// The encoding-relevant configs differ; this session would produce different pictures.
    HashMismatch {
        session: ConfigHash,
        consumer: ConfigHash,
    },
    /// The session's GOP is not the GOP the consumer needs (for example a replay segment).
    KeyframeCadence { session: u32, consumer: u32 },
    /// The consumer changes bitrate at run time, so it cannot share a rate-controlled session.
    DynamicBitrate,
}

impl fmt::Display for AttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => write!(f, "the shared encoder session is closed"),
            Self::HashMismatch { session, consumer } => write!(
                f,
                "encoding settings differ (session {session}, consumer {consumer})"
            ),
            Self::KeyframeCadence { session, consumer } => write!(
                f,
                "keyframe cadence differs (session every {session} frames, consumer every {consumer})"
            ),
            Self::DynamicBitrate => {
                write!(f, "an output with dynamic bitrate cannot share a session")
            }
        }
    }
}

impl std::error::Error for AttachError {}

/// One compressed packet, owned by the fan-out hub and shared (one allocation) by every consumer.
#[derive(Debug)]
pub struct OwnedPacket {
    /// The packet's bytes. `Arc<[u8]>` so a consumer that must hold the packet past the sink call
    /// (a queue, the output's muxer channel) shares it with a refcount instead of copying it.
    data: Arc<[u8]>,
    pub pts: u64,
    pub dts: i64,
    pub keyframe: bool,
    /// When the picture was taken (not when its packet was ready).
    pub taken: Instant,
}

impl OwnedPacket {
    fn copy(p: Packet<'_>) -> Self {
        Self {
            data: Arc::from(p.data),
            pts: p.pts,
            dts: p.dts,
            keyframe: p.keyframe,
            taken: p.taken,
        }
    }

    /// The packet's encoded bytes.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The shared bytes, for a consumer that keeps the packet after the sink returns. Cloning this
    /// is a refcount increment; the bytes are freed when the hub and every consumer have dropped it.
    pub fn data_arc(&self) -> Arc<[u8]> {
        Arc::clone(&self.data)
    }

    /// Number of encoded bytes.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether the packet has no bytes.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

#[derive(Default)]
struct Queue {
    packets: std::collections::VecDeque<Arc<OwnedPacket>>,
    closed: bool,
    dropped: u64,
}

struct ConsumerSlot {
    id: u64,
    queue: Mutex<Queue>,
    ready: Condvar,
    capacity: usize,
    policy: OverflowPolicy,
    received: AtomicU64,
    /// This output asked the session to stop (its lease fired): no new pictures are owed to it.
    finished: AtomicBool,
}

impl ConsumerSlot {
    /// Append one packet. Returns false once this consumer is closed. Never blocks on the queue
    /// being full, and never lets the queue grow past `capacity`.
    fn push(&self, packet: Arc<OwnedPacket>) -> bool {
        let mut q = self.queue.lock();
        if q.closed {
            return false;
        }
        if q.packets.len() < self.capacity {
            q.packets.push_back(packet);
        } else {
            match self.policy {
                OverflowPolicy::DropOldest => {
                    q.packets.pop_front();
                    q.packets.push_back(packet);
                }
                OverflowPolicy::DropNewest => {}
            }
            q.dropped = q.dropped.saturating_add(1);
        }
        self.ready.notify_one();
        true
    }

    fn close(&self) {
        let mut q = self.queue.lock();
        q.closed = true;
        self.ready.notify_all();
    }

    fn is_closed(&self) -> bool {
        self.queue.lock().closed
    }

    fn try_recv(&self) -> Option<Arc<OwnedPacket>> {
        let mut q = self.queue.lock();
        q.packets.pop_front().inspect(|_| {
            self.received.fetch_add(1, Ordering::Relaxed);
        })
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Arc<OwnedPacket>, RecvError> {
        let deadline = Instant::now() + timeout;
        let mut q = self.queue.lock();
        loop {
            if let Some(p) = q.packets.pop_front() {
                self.received.fetch_add(1, Ordering::Relaxed);
                return Ok(p);
            }
            if q.closed {
                return Err(RecvError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvError::Timeout);
            }
            self.ready.wait_for(&mut q, deadline - now);
        }
    }

    fn dropped(&self) -> u64 {
        self.queue.lock().dropped
    }

    fn len(&self) -> usize {
        self.queue.lock().packets.len()
    }
}

/// Result of [`Consumer::recv_timeout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecvError {
    Timeout,
    Disconnected,
}

/// Why a draining consumer stopped (see [`Consumer::drain_until_end`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    /// The session ended and everything it produced was handed to the sink (the normal stop).
    Finished,
    /// This consumer was not the session's last one: its queue was drained and the session lives on
    /// for the other outputs.
    Detached,
    /// The sink refused a packet: the output is already gone (failed, or its muxer closed).
    SinkRefused,
    /// [`FLUSH_BOUND`] expired with the encoder still running: the pictures it held were not
    /// delivered. The stop continues without them.
    TimedOut,
    /// The queue was closed under us (the group was torn down).
    Closed,
}

/// One output's end of a shared session: a bounded packet queue plus a detach handle.
///
/// Dropping the `Consumer` also detaches it. `detach` is idempotent and does not block on the
/// encoder thread.
pub struct Consumer {
    hub: Arc<ConsumerHub>,
    slot: Arc<ConsumerSlot>,
    detached: bool,
}

impl fmt::Debug for Consumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Consumer")
            .field("id", &self.slot.id)
            .field("queued", &self.queue_len())
            .field("dropped", &self.dropped())
            .finish()
    }
}

impl Consumer {
    /// This consumer's id in the hub.
    pub fn id(&self) -> u64 {
        self.slot.id
    }

    /// Next packet without waiting.
    pub fn try_recv(&self) -> Option<Arc<OwnedPacket>> {
        self.slot.try_recv()
    }

    /// Wait up to `timeout` for a packet. Safe to call from a muxer thread; the encoder never waits
    /// on this call.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Arc<OwnedPacket>, RecvError> {
        self.slot.recv_timeout(timeout)
    }

    /// Packets waiting in this consumer's queue.
    pub fn queue_len(&self) -> usize {
        self.slot.len()
    }

    /// Packets dropped because the queue was full (or because the consumer had already detached).
    pub fn dropped(&self) -> u64 {
        self.slot.dropped()
    }

    /// Packets this consumer has received.
    pub fn received(&self) -> u64 {
        self.slot.received.load(Ordering::Relaxed)
    }

    /// Whether this consumer has been detached.
    pub fn is_closed(&self) -> bool {
        self.slot.is_closed()
    }

    /// Whether this output has asked the session to stop (see [`Self::finish`]).
    pub fn is_finished(&self) -> bool {
        self.slot.finished.load(Ordering::Relaxed)
    }

    /// Whether the session has been asked to flush and finish (by any consumer). Its queues are
    /// still open while this is true.
    pub fn is_finishing(&self) -> bool {
        self.hub.is_finishing()
    }

    /// Whether the session's encoder thread is still running. False once it has exited, which is
    /// the signal that its end-of-stream flush has been collected.
    pub fn producer_alive(&self) -> bool {
        self.hub.producer_alive()
    }

    /// Ask the session to flush and finish **without closing this queue**, so the pictures NVENC
    /// still holds reach this output instead of being refused.
    ///
    /// Returns whether this call finished the session: with several consumers on one session only
    /// the last one may finish it, and a consumer that stops while others keep running gets `false`
    /// (it then just drains what is already queued — see [`Self::drain_until_end`]). Idempotent and
    /// safe from any thread.
    pub fn finish(&self) -> bool {
        self.slot.finished.store(true, Ordering::Relaxed);
        self.hub.finish(self.slot.id)
    }

    /// Drains packets until the session ends, the sink refuses one, or `bound` expires after
    /// `stop` was seen — the stop protocol described in the module docs (E3).
    ///
    /// This is the whole contract of an output's drain thread, kept here so it is tested without a
    /// GPU or an engine: `stop` is the output's lease, `sink` returns false when its muxer is gone.
    /// Returns why it stopped; the caller detaches afterwards, never before.
    pub fn drain_until_end(
        &self,
        stop: &AtomicBool,
        bound: Duration,
        sink: &mut dyn FnMut(&OwnedPacket) -> bool,
    ) -> DrainOutcome {
        // "The flush is over" is producer-dead **and** queue-empty: the producer publishes its last
        // pictures just before it reports itself dead, so liveness alone would drop the tail.
        let drained = || !self.producer_alive() && self.queue_len() == 0;
        let mut finishing = false;
        // Only meaningful once the session was asked to finish; unused for the "other consumers
        // keep it alive" case, which ends on an empty queue instead.
        let mut deadline = Instant::now() + bound;
        loop {
            let quiet = match self.recv_timeout(DRAIN_POLL) {
                Ok(packet) => {
                    if !sink(&packet) {
                        return DrainOutcome::SinkRefused;
                    }
                    false
                }
                Err(RecvError::Timeout) => true,
                Err(RecvError::Disconnected) => return DrainOutcome::Closed,
            };
            // Looked at after every picture, not only when none came: at 60 fps they arrive faster
            // than the poll, so a wait for a quiet moment never ends while the output records.
            if !finishing && stop.load(Ordering::Relaxed) {
                finishing = true;
                deadline = Instant::now() + bound;
                if !self.finish() && !self.is_finishing() {
                    // Another output is still feeding this session: it keeps producing, so
                    // nothing more is owed to us. Take what is queued and leave.
                    while let Some(packet) = self.try_recv() {
                        if !sink(&packet) {
                            return DrainOutcome::SinkRefused;
                        }
                    }
                    return DrainOutcome::Detached;
                }
                // Otherwise either this call finished the session, or another consumer did:
                // either way its flush is on the way and we wait for the producer to end.
            }
            if finishing {
                // The producer may have ended right after its last packet: do not sit out the
                // whole poll interval waiting for a disconnect that will not come.
                if drained() {
                    return DrainOutcome::Finished;
                }
                if quiet && Instant::now() >= deadline {
                    return DrainOutcome::TimedOut;
                }
            }
        }
    }

    /// Ask the session for an IDR, for example after a drop so the decoder can resynchronise.
    pub fn request_keyframe(&self) {
        self.hub.request_keyframe();
    }

    /// A cloneable handle to this session for keyframe requests from the output's control path.
    ///
    /// The [`Consumer`] itself is moved into the output's drain thread, where it cannot be reached
    /// when a recording/stream is restarted; the handle keeps only the session hub, so a restarted
    /// output can force an IDR immediately instead of waiting for the next natural keyframe. It is
    /// cheap to clone and safe to hold after the consumer detached (the request then finds no
    /// session and does nothing).
    pub fn keyframe_handle(&self) -> KeyframeHandle {
        KeyframeHandle {
            hub: Arc::clone(&self.hub),
        }
    }

    /// Leave the session. The last consumer to detach stops and closes it.
    pub fn detach(mut self) {
        self.detached = true;
        self.hub.detach(self.slot.id);
    }
}

impl Drop for Consumer {
    fn drop(&mut self) {
        if !self.detached {
            self.hub.detach(self.slot.id);
        }
    }
}

/// A cloneable handle to a shared session's keyframe control, for an output's restart path.
///
/// Obtained from [`Consumer::keyframe_handle`] before the consumer moves to the drain thread.
/// Requests go through the hub to the encoder's `force_keyframe` (NVENC `FORCEIDR`), so the next
/// encoded picture is an IDR. A session that has already closed ignores it.
#[derive(Clone)]
pub struct KeyframeHandle {
    hub: Arc<ConsumerHub>,
}

impl KeyframeHandle {
    /// Makes the next encoded picture of the session an IDR.
    pub fn request_keyframe(&self) {
        self.hub.request_keyframe();
    }
}

impl fmt::Debug for KeyframeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyframeHandle")
            .field("hash", &self.hub.hash)
            .field("closed", &self.hub.is_closed())
            .finish()
    }
}

struct HubState {
    consumers: Vec<Arc<ConsumerSlot>>,
    next_id: u64,
    closed: bool,
    idle_since: Option<Instant>,
    /// The last consumer asked the session to flush and finish (E3). The queues stay **open** so the
    /// flush's pictures are delivered; `closed` is what stops delivery, and that comes later.
    finishing: bool,
}

/// The encoder-facing fan-out core: owns the consumer list and their queues, not the session.
///
/// It holds a weak reference to [`SessionControl`] so a `SessionGroup -> hub -> control -> encoder`
/// chain cannot leak. `publish` is called by the encoder thread; `attach`/`detach` by the control
/// path.
pub struct ConsumerHub {
    hash: ConfigHash,
    config: Config,
    idle_grace: Option<Duration>,
    state: Mutex<HubState>,
    control: Mutex<Option<Weak<dyn SessionControl>>>,
    published: AtomicU64,
}

impl ConsumerHub {
    /// Creates a hub for one shared session config.
    pub fn new(config: Config, idle_grace: Option<Duration>) -> Self {
        Self {
            hash: ConfigHash::of(&config),
            config,
            idle_grace,
            state: Mutex::new(HubState {
                consumers: Vec::new(),
                next_id: 1,
                closed: false,
                idle_since: None,
                finishing: false,
            }),
            control: Mutex::new(None),
            published: AtomicU64::new(0),
        }
    }

    /// Called once by the group, after the encoder exists.
    pub fn set_control(&self, control: Weak<dyn SessionControl>) {
        *self.control.lock() = Some(control);
    }

    /// Stable hash of the hub's config.
    pub fn config_hash(&self) -> ConfigHash {
        self.hash
    }

    /// Number of consumers attached to the hub.
    pub fn consumer_count(&self) -> usize {
        self.state.lock().consumers.len()
    }

    /// Whether the hub has no live session.
    pub fn is_closed(&self) -> bool {
        self.state.lock().closed
    }

    /// Whether the session was asked to flush and finish (its queues are still open; see the module
    /// docs on stopping).
    pub fn is_finishing(&self) -> bool {
        self.state.lock().finishing
    }

    /// Whether the encoder thread behind this hub is still running. `false` also when no control is
    /// installed (a hub with no session can never publish again).
    pub fn producer_alive(&self) -> bool {
        match self.control.lock().as_ref().and_then(Weak::upgrade) {
            Some(control) => control.is_alive(),
            None => false,
        }
    }

    /// Packets fanned out (before per-consumer drops).
    pub fn published(&self) -> u64 {
        self.published.load(Ordering::Relaxed)
    }

    /// Attach an output. Checks the D5 exclusions before creating a queue.
    pub fn attach(
        self: &Arc<Self>,
        config: &Config,
        options: AttachOptions,
    ) -> Result<Consumer, AttachError> {
        if options.dynamic_bitrate {
            return Err(AttachError::DynamicBitrate);
        }
        let hash = ConfigHash::of(config);
        if hash != self.hash {
            return Err(AttachError::HashMismatch {
                session: self.hash,
                consumer: hash,
            });
        }
        if config.keyframe_interval_frames != self.config.keyframe_interval_frames {
            return Err(AttachError::KeyframeCadence {
                session: self.config.keyframe_interval_frames,
                consumer: config.keyframe_interval_frames,
            });
        }
        if !self.control_alive() {
            return Err(AttachError::Closed);
        }

        let mut state = self.state.lock();
        if state.closed {
            return Err(AttachError::Closed);
        }
        let id = state.next_id;
        state.next_id += 1;
        let slot = Arc::new(ConsumerSlot {
            id,
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
            capacity: options.bounded_capacity(),
            policy: options.overflow,
            received: AtomicU64::new(0),
            finished: AtomicBool::new(false),
        });
        state.consumers.push(slot.clone());
        // A consumer joined inside the idle grace: keep the session.
        state.idle_since = None;
        drop(state);
        Ok(Consumer {
            hub: Arc::clone(self),
            slot,
            detached: false,
        })
    }

    /// Fan one packet out. Returns false when the session has no consumers or has been closed,
    /// which is the sink's signal to stop the encoder.
    pub fn publish(&self, packet: Packet<'_>) -> bool {
        // Hold the hub lock while fanning out: no Vec is allocated per packet, and the per-queue
        // pushes never wait on a consumer. Attach/detach may wait for this short critical section.
        let state = self.state.lock();
        if state.closed {
            return false;
        }
        if state.consumers.is_empty() {
            // Inside an idle grace, keep the session alive and drop the packet: a consumer may
            // re-attach before the grace ends. With no grace the last detach already closed it.
            return state.idle_since.is_some();
        }
        if packet.data.is_empty() {
            return true;
        }
        // One copy per packet, shared by every consumer.
        let packet = Arc::new(OwnedPacket::copy(packet));
        self.published.fetch_add(1, Ordering::Relaxed);
        let mut any_open = false;
        for slot in &state.consumers {
            any_open |= slot.push(Arc::clone(&packet));
        }
        any_open
    }

    /// The last consumer asked to stop: flush and finish the session **without closing the queues**,
    /// so the pictures NVENC still holds are delivered (E3). Returns whether this call finished the
    /// session.
    ///
    /// A consumer that has already asked to stop (its `finished` flag) no longer counts as "still
    /// running": several outputs can stop at the same instant (`Engine::drop` releases every lease
    /// together), and the last one to get here must still take the flush instead of each waiting for
    /// the others. A consumer that has *not* asked to stop keeps the session alive for itself, in
    /// which case this returns false and nothing is flushed on its behalf.
    ///
    /// Safe to call repeatedly. The queues are closed later, by the detach that follows the drain.
    pub fn finish(&self, id: u64) -> bool {
        {
            let mut state = self.state.lock();
            if state.closed || state.finishing {
                return false;
            }
            let others_running = state
                .consumers
                .iter()
                .any(|c| c.id != id && !c.finished.load(Ordering::Relaxed));
            if others_running {
                // Another output still reads this session: nothing may be flushed on its behalf.
                return false;
            }
            state.finishing = true;
        }
        self.stop_control();
        true
    }

    fn detach(&self, id: u64) {
        let should_stop = {
            let mut state = self.state.lock();
            let before = state.consumers.len();
            state.consumers.retain(|c| c.id != id);
            let removed = before != state.consumers.len();
            if !removed {
                return;
            }
            if !state.consumers.is_empty() {
                return;
            }
            if state.closed {
                return;
            }
            if self.idle_grace.is_some() {
                state.idle_since = Some(Instant::now());
                false
            } else {
                state.closed = true;
                true
            }
        };
        if should_stop {
            self.stop_control();
        }
    }

    /// Close after an idle grace has elapsed with no consumers. Returns true when this call is
    /// what closed the session (the caller should then stop the encoder).
    pub fn expire_idle(&self, now: Instant) -> bool {
        let should_stop = {
            let mut state = self.state.lock();
            if state.closed || !state.consumers.is_empty() {
                return false;
            }
            let Some(since) = state.idle_since else {
                return false;
            };
            let Some(grace) = self.idle_grace else {
                return false;
            };
            if now.saturating_duration_since(since) < grace {
                return false;
            }
            state.closed = true;
            state.idle_since = None;
            true
        };
        if should_stop {
            self.stop_control();
        }
        should_stop
    }

    /// Close every consumer queue and mark the hub closed. Used when the group itself goes away.
    pub fn close_all(&self) {
        let consumers = {
            let mut state = self.state.lock();
            state.closed = true;
            state.idle_since = None;
            std::mem::take(&mut state.consumers)
        };
        for c in consumers {
            c.close();
        }
    }

    fn request_keyframe(&self) {
        // A closed session has no encoder left to ask (its last consumer detached and the session
        // is stopping). Checking keeps a late restart from poking a stopped encoder.
        if self.state.lock().closed {
            return;
        }
        if let Some(control) = self.control.lock().as_ref().and_then(Weak::upgrade) {
            control.force_keyframe();
        }
    }

    fn control_alive(&self) -> bool {
        match self.control.lock().as_ref().and_then(Weak::upgrade) {
            Some(control) => control.is_alive(),
            // Tests may use a hub without a control; a real group installs one in its constructor.
            None => true,
        }
    }

    fn stop_control(&self) {
        let control = self.control.lock().as_ref().and_then(Weak::upgrade);
        if let Some(control) = control {
            control.stop_async();
        }
    }
}

/// A registry of live shared sessions keyed by [`ConfigHash`].
///
/// A hash collision is not enough to share: groups with the same hash but a different keyframe
/// cadence are kept as separate entries, because the hash deliberately excludes the cadence. The
/// generic parameter lets tests use a mock group; the product uses
/// [`crate::session::SessionGroup`].
pub struct SessionRegistry<G: GroupMeta> {
    groups: Mutex<HashMap<ConfigHash, Vec<Arc<G>>>>,
}

impl<G: GroupMeta> Default for SessionRegistry<G> {
    fn default() -> Self {
        Self::new()
    }
}

impl<G: GroupMeta> SessionRegistry<G> {
    /// Creates an empty session registry.
    pub fn new() -> Self {
        Self {
            groups: Mutex::new(HashMap::new()),
        }
    }

    /// An existing live group that can serve `config`, if any. A different keyframe cadence is not
    /// a match even though it hashes the same.
    pub fn get(&self, config: &Config) -> Option<Arc<G>> {
        let hash = ConfigHash::of(config);
        let mut groups = self.groups.lock();
        let list = groups.get_mut(&hash)?;
        list.retain(|g| g.is_alive() || g.consumer_count() > 0);
        list.iter()
            .find(|g| {
                g.is_alive() && g.keyframe_interval_frames() == config.keyframe_interval_frames
            })
            .cloned()
    }

    /// Reuse a compatible live group or create one with `create`. `dynamic_bitrate` outputs are
    /// refused: they must keep their own encoder.
    pub fn acquire<F>(
        &self,
        config: &Config,
        dynamic_bitrate: bool,
        create: F,
    ) -> anyhow::Result<Arc<G>>
    where
        F: FnOnce() -> anyhow::Result<G>,
    {
        if dynamic_bitrate {
            anyhow::bail!("an output with dynamic bitrate cannot share an encoder session");
        }
        let mut groups = self.groups.lock();
        let hash = ConfigHash::of(config);
        let list = groups.entry(hash).or_default();
        list.retain(|g| g.is_alive() || g.consumer_count() > 0);
        if let Some(group) = list
            .iter()
            .find(|g| {
                g.is_alive() && g.keyframe_interval_frames() == config.keyframe_interval_frames
            })
            .cloned()
        {
            return Ok(group);
        }
        // Create while holding the lock so two outputs cannot open duplicate sessions for the same
        // settings. This is control-path work, not the render hot path.
        let group = Arc::new(create()?);
        list.push(group.clone());
        Ok(group)
    }

    /// Drop groups whose encoder has ended and that have no consumers left. Returns how many were
    /// removed.
    pub fn sweep(&self) -> usize {
        let mut removed = 0;
        let mut groups = self.groups.lock();
        groups.retain(|_, list| {
            let before = list.len();
            list.retain(|g| g.is_alive() || g.consumer_count() > 0);
            removed += before - list.len();
            !list.is_empty()
        });
        removed
    }

    /// Number of groups in the registry.
    pub fn len(&self) -> usize {
        self.groups.lock().values().map(Vec::len).sum()
    }

    /// Whether the registry has no groups.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Codec, Config, Packet, Rate};
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    fn config() -> Config {
        Config {
            codec: Codec::H264,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: Rate::Cbr(6000),
            preset: 6,
            keyframe_interval_frames: 120,
            lookahead: false,
            multipass: true,
            bframes: 2,
            b_ref: false,
        }
    }

    fn packet(pts: u64, keyframe: bool) -> Packet<'static> {
        // Leaked on purpose: the test packet type borrows, and these are tiny and process-lifetime.
        let data: &'static [u8] = Box::leak(vec![0xaa, pts as u8].into_boxed_slice());
        Packet {
            data,
            pts,
            dts: pts as i64,
            keyframe,
            taken: Instant::now(),
        }
    }

    struct MockControl {
        stops: AtomicUsize,
        keys: AtomicUsize,
        alive: AtomicBool,
    }

    impl MockControl {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                stops: AtomicUsize::new(0),
                keys: AtomicUsize::new(0),
                alive: AtomicBool::new(true),
            })
        }
    }

    impl SessionControl for MockControl {
        fn stop_async(&self) {
            self.stops.fetch_add(1, Ordering::Relaxed);
            self.alive.store(false, Ordering::Relaxed);
        }

        fn force_keyframe(&self) {
            self.keys.fetch_add(1, Ordering::Relaxed);
        }

        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::Relaxed)
        }
    }

    fn hub_with(
        control: &Arc<MockControl>,
        config: Config,
        grace: Option<Duration>,
    ) -> Arc<ConsumerHub> {
        let hub = Arc::new(ConsumerHub::new(config, grace));
        hub.set_control(Arc::downgrade(control) as Weak<dyn SessionControl>);
        hub
    }

    fn base() -> Config {
        config()
    }

    #[test]
    fn identical_encoding_settings_hash_equal() {
        assert_eq!(ConfigHash::of(&base()), ConfigHash::of(&base()));
        // A fresh clone, to be explicit that nothing instance-specific is hashed.
        assert_eq!(ConfigHash::of(&base()), ConfigHash::of(&base().clone()));
    }

    #[test]
    fn each_encoding_field_changes_the_hash() {
        let base = base();
        let h = ConfigHash::of(&base);
        let mut variants = Vec::new();

        let mut c = base.clone();
        c.codec = Codec::Hevc;
        variants.push(("codec", c));
        let mut c = base.clone();
        c.codec = Codec::Av1;
        variants.push(("codec av1", c));
        let mut c = base.clone();
        c.input = (1280, 720);
        variants.push(("input", c));
        let mut c = base.clone();
        c.output = (1280, 720);
        variants.push(("output", c));
        let mut c = base.clone();
        c.fps = 30;
        variants.push(("fps", c));
        let mut c = base.clone();
        c.rate = Rate::Vbr(6000);
        variants.push(("rate mode", c));
        let mut c = base.clone();
        c.rate = Rate::Cbr(7000);
        variants.push(("bitrate", c));
        let mut c = base.clone();
        c.rate = Rate::Quality(20);
        variants.push(("quality", c));
        let mut c = base.clone();
        c.rate = Rate::Cqp(20);
        variants.push(("cqp", c));
        let mut c = base.clone();
        c.preset = 7;
        variants.push(("preset", c));
        let mut c = base.clone();
        c.bframes = 3;
        variants.push(("bframes", c));
        let mut c = base.clone();
        c.lookahead = true;
        variants.push(("lookahead", c));
        let mut c = base.clone();
        c.multipass = false;
        variants.push(("multipass", c));
        let mut c = base.clone();
        c.b_ref = true;
        variants.push(("b_ref", c));

        for (name, c) in variants {
            assert_ne!(h, ConfigHash::of(&c), "{name} must change the hash");
        }
    }

    #[test]
    fn per_consumer_settings_are_excluded_from_the_hash() {
        let base = base();
        let mut c = base.clone();
        // Replay segments shorten the GOP; that must not force a second encoding identity.
        c.keyframe_interval_frames = 30;
        assert_eq!(ConfigHash::of(&base), ConfigHash::of(&c));
    }

    #[test]
    fn av1_b_frames_do_not_split_the_hash_because_they_are_ignored() {
        let mut a = base();
        a.codec = Codec::Av1;
        a.bframes = 0;
        let mut b = a.clone();
        b.bframes = 3;
        assert_eq!(ConfigHash::of(&a), ConfigHash::of(&b));
    }

    #[test]
    fn quality_and_cqp_with_the_same_number_differ() {
        let mut a = base();
        a.rate = Rate::Quality(20);
        let mut b = base();
        b.rate = Rate::Cqp(20);
        assert_ne!(ConfigHash::of(&a), ConfigHash::of(&b));
    }

    #[test]
    fn fanout_reaches_two_consumers_with_one_shared_copy() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let a = hub.attach(&base(), AttachOptions::new()).unwrap();
        let b = hub.attach(&base(), AttachOptions::new()).unwrap();
        assert_eq!(hub.consumer_count(), 2);

        assert!(hub.publish(packet(7, true)));
        let pa = a.try_recv().expect("consumer a");
        let pb = b.try_recv().expect("consumer b");
        assert_eq!(pa.pts, 7);
        assert_eq!(pb.pts, 7);
        assert_eq!(pa.data(), pb.data());
        assert!(pa.keyframe && pb.keyframe);
        // The packet bytes are allocated once and shared, not copied per consumer.
        assert!(Arc::ptr_eq(&pa, &pb));
        // O2: the *payload* is shared too, not just the packet wrapper around it.
        assert!(Arc::ptr_eq(&pa.data_arc(), &pb.data_arc()));
        assert_eq!(hub.published(), 1);
    }

    #[test]
    fn a_queued_packet_holds_its_bytes_after_the_publish_call_returns() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let c = hub.attach(&base(), AttachOptions::new()).unwrap();
        assert!(hub.publish(packet(9, false)));
        // The publisher has returned and its borrowed `Packet` is gone. The queued bytes are still
        // owned by the hub's `Arc`, which is what a consumer that queues (the output's packet
        // channel, the pre-muxer `Waiting` list) relies on: the bytes outlive the call.
        let p = c.try_recv().expect("queued packet");
        assert_eq!(p.pts, 9);
        assert_eq!(p.data(), &[0xaa, 9][..]);
        let shared = p.data_arc();
        drop(p);
        assert_eq!(
            &shared[..],
            &[0xaa, 9][..],
            "the bytes outlive the packet wrapper"
        );
    }

    #[test]
    fn slow_consumer_drop_oldest_is_bounded_and_counts_drops() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let c = hub
            .attach(
                &base(),
                AttachOptions::new()
                    .with_queue_capacity(2)
                    .with_overflow(OverflowPolicy::DropOldest),
            )
            .unwrap();
        for pts in 0..5 {
            assert!(hub.publish(packet(pts, false)));
        }
        assert_eq!(c.queue_len(), 2);
        assert_eq!(c.dropped(), 3);
        assert_eq!(c.try_recv().unwrap().pts, 3);
        assert_eq!(c.try_recv().unwrap().pts, 4);
        assert!(c.try_recv().is_none());
    }

    #[test]
    fn slow_consumer_drop_newest_keeps_the_oldest_packets() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let c = hub
            .attach(
                &base(),
                AttachOptions::new()
                    .with_queue_capacity(2)
                    .with_overflow(OverflowPolicy::DropNewest),
            )
            .unwrap();
        for pts in 0..5 {
            assert!(hub.publish(packet(pts, false)));
        }
        assert_eq!(c.queue_len(), 2);
        assert_eq!(c.dropped(), 3);
        assert_eq!(c.try_recv().unwrap().pts, 0);
        assert_eq!(c.try_recv().unwrap().pts, 1);
    }

    #[test]
    fn no_unbounded_growth_under_a_flood() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let c = hub
            .attach(&base(), AttachOptions::new().with_queue_capacity(4))
            .unwrap();
        for pts in 0..10_000 {
            assert!(hub.publish(packet(pts, false)));
            assert!(c.queue_len() <= 4);
        }
        assert_eq!(c.queue_len(), 4);
        assert_eq!(c.dropped(), 10_000 - 4);
    }

    #[test]
    fn one_consumer_stopping_leaves_the_other_running() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let a = hub.attach(&base(), AttachOptions::new()).unwrap();
        let b = hub.attach(&base(), AttachOptions::new()).unwrap();

        a.detach();
        assert_eq!(hub.consumer_count(), 1);
        assert_eq!(control.stops.load(Ordering::Relaxed), 0);
        assert!(hub.publish(packet(1, false)));
        assert_eq!(b.try_recv().unwrap().pts, 1);
        assert_eq!(control.stops.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn last_detach_closes_the_session() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let a = hub.attach(&base(), AttachOptions::new()).unwrap();
        let b = hub.attach(&base(), AttachOptions::new()).unwrap();

        a.detach();
        assert_eq!(control.stops.load(Ordering::Relaxed), 0);
        b.detach();
        assert_eq!(control.stops.load(Ordering::Relaxed), 1);
        assert!(hub.is_closed());
        assert_eq!(
            hub.attach(&base(), AttachOptions::new()).unwrap_err(),
            AttachError::Closed
        );
        // Publishing after close tells the sink to stop (if it had not already).
        assert!(!hub.publish(packet(2, false)));
    }

    #[test]
    fn publishing_with_no_consumers_stops_the_session() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        assert!(!hub.publish(packet(0, false)));
    }

    #[test]
    fn idle_grace_delays_the_close_and_reattach_cancels_it() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), Some(Duration::from_secs(30)));
        let a = hub.attach(&base(), AttachOptions::new()).unwrap();
        let t0 = Instant::now();
        a.detach();
        assert_eq!(control.stops.load(Ordering::Relaxed), 0);
        // A straggling frame during the grace is dropped, not treated as a reason to stop.
        assert!(hub.publish(packet(99, false)));

        // Still inside the grace: a new output can reuse the session.
        let b = hub.attach(&base(), AttachOptions::new()).unwrap();
        assert_eq!(hub.consumer_count(), 1);
        assert!(!hub.expire_idle(t0 + Duration::from_secs(60)));

        b.detach();
        assert_eq!(control.stops.load(Ordering::Relaxed), 0);
        // Not yet.
        assert!(!hub.expire_idle(Instant::now()));
        // After the grace, the close happens exactly once.
        assert!(hub.expire_idle(Instant::now() + Duration::from_secs(31)));
        assert_eq!(control.stops.load(Ordering::Relaxed), 1);
        assert!(!hub.expire_idle(Instant::now() + Duration::from_secs(60)));
    }

    #[test]
    fn attach_rejects_dynamic_bitrate_keyframe_cadence_and_other_settings() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);

        assert_eq!(
            hub.attach(&base(), AttachOptions::new().with_dynamic_bitrate(true))
                .unwrap_err(),
            AttachError::DynamicBitrate
        );

        let mut replay = base();
        replay.keyframe_interval_frames = 30;
        assert_eq!(
            hub.attach(&replay, AttachOptions::new()).unwrap_err(),
            AttachError::KeyframeCadence {
                session: 120,
                consumer: 30
            }
        );

        let mut other = base();
        other.output = (1280, 720);
        assert!(matches!(
            hub.attach(&other, AttachOptions::new()).unwrap_err(),
            AttachError::HashMismatch { .. }
        ));
        // None of the rejected attachments left a queue behind.
        assert_eq!(hub.consumer_count(), 0);
    }

    #[test]
    fn request_keyframe_reaches_the_session() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let c = hub.attach(&base(), AttachOptions::new()).unwrap();
        c.request_keyframe();
        assert_eq!(control.keys.load(Ordering::Relaxed), 1);
    }

    /// A restarted output keeps only this handle: the consumer itself lives in the old drain
    /// thread. The request must still reach the session's encoder (`force_keyframe` → FORCEIDR).
    #[test]
    fn keyframe_handle_reaches_the_session_after_the_consumer_is_moved() {
        use std::sync::mpsc;

        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        let consumer = hub.attach(&base(), AttachOptions::new()).unwrap();
        let handle = consumer.keyframe_handle();
        // The output's drain thread owns the consumer; the output's control path owns the handle.
        let (moved_tx, moved_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let drain = std::thread::spawn(move || {
            let _consumer = consumer;
            moved_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        moved_rx.recv().unwrap();

        handle.request_keyframe();
        assert_eq!(control.keys.load(Ordering::Relaxed), 1);
        // The clone is independent of the consumer's lifetime.
        let second = handle.clone();
        second.request_keyframe();
        assert_eq!(control.keys.load(Ordering::Relaxed), 2);
        // The session is still attached to the moved consumer, so requests were not dropped.
        assert_eq!(hub.consumer_count(), 1);

        let _ = release_tx.send(());
        drain.join().unwrap();
        // After the last consumer detached, a request is a no-op instead of a use-after-free.
        handle.request_keyframe();
        assert_eq!(control.keys.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn consumer_drop_detaches_too() {
        let control = MockControl::new();
        let hub = hub_with(&control, base(), None);
        {
            let _a = hub.attach(&base(), AttachOptions::new()).unwrap();
            assert_eq!(hub.consumer_count(), 1);
        }
        assert_eq!(hub.consumer_count(), 0);
        assert_eq!(control.stops.load(Ordering::Relaxed), 1);
    }

    struct MockGroup {
        hash: ConfigHash,
        gop: u32,
        alive: Arc<AtomicBool>,
        consumers: Arc<AtomicUsize>,
    }

    impl MockGroup {
        fn new(config: &Config, alive: &Arc<AtomicBool>, consumers: &Arc<AtomicUsize>) -> Self {
            Self {
                hash: ConfigHash::of(config),
                gop: config.keyframe_interval_frames,
                alive: alive.clone(),
                consumers: consumers.clone(),
            }
        }
    }

    impl GroupMeta for MockGroup {
        fn config_hash(&self) -> ConfigHash {
            self.hash
        }

        fn keyframe_interval_frames(&self) -> u32 {
            self.gop
        }

        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::Relaxed)
        }

        fn consumer_count(&self) -> usize {
            self.consumers.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn registry_reuses_by_hash_and_splits_by_keyframe_cadence() {
        let alive = Arc::new(AtomicBool::new(true));
        let consumers = Arc::new(AtomicUsize::new(0));
        let registry: SessionRegistry<MockGroup> = SessionRegistry::new();
        let mut created = 0;

        let a = registry
            .acquire(&base(), false, || {
                created += 1;
                Ok(MockGroup::new(&base(), &alive, &consumers))
            })
            .unwrap();
        let b = registry
            .acquire(&base(), false, || {
                created += 1;
                Ok(MockGroup::new(&base(), &alive, &consumers))
            })
            .unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(created, 1);

        let mut replay = base();
        replay.keyframe_interval_frames = 30;
        let c = registry
            .acquire(&replay, false, || {
                created += 1;
                Ok(MockGroup::new(&replay, &alive, &consumers))
            })
            .unwrap();
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(created, 2);
        assert_eq!(registry.len(), 2);

        let mut other = base();
        other.codec = Codec::Hevc;
        let _d = registry
            .acquire(&other, false, || {
                created += 1;
                Ok(MockGroup::new(&other, &alive, &consumers))
            })
            .unwrap();
        assert_eq!(created, 3);
    }

    #[test]
    fn registry_refuses_dynamic_bitrate() {
        let alive = Arc::new(AtomicBool::new(true));
        let consumers = Arc::new(AtomicUsize::new(0));
        let registry: SessionRegistry<MockGroup> = SessionRegistry::new();
        assert!(registry
            .acquire(&base(), true, || Ok(MockGroup::new(
                &base(),
                &alive,
                &consumers
            )))
            .is_err());
        assert!(registry.is_empty());
    }

    #[test]
    fn registry_sweeps_dead_groups_without_consumers() {
        let alive = Arc::new(AtomicBool::new(true));
        let consumers = Arc::new(AtomicUsize::new(0));
        let registry: SessionRegistry<MockGroup> = SessionRegistry::new();
        registry
            .acquire(&base(), false, || {
                Ok(MockGroup::new(&base(), &alive, &consumers))
            })
            .unwrap();
        assert_eq!(registry.sweep(), 0);
        alive.store(false, Ordering::Relaxed);
        assert_eq!(registry.sweep(), 1);
        assert!(registry.is_empty());

        // A dead group that still has a consumer is not swept; the consumer's detach will end it.
        alive.store(true, Ordering::Relaxed);
        registry
            .acquire(&base(), false, || {
                Ok(MockGroup::new(&base(), &alive, &consumers))
            })
            .unwrap();
        alive.store(false, Ordering::Relaxed);
        consumers.store(1, Ordering::Relaxed);
        assert_eq!(registry.sweep(), 0);
        assert_eq!(registry.len(), 1);
    }

    // ---- E3: a stop must take the encoder's end-of-stream flush before it tears the consumer down.

    /// A synthetic encoder: it holds `held` pictures back (what NVENC's look-ahead and B-frame
    /// reorder do), produces them on `stop_async` from its own thread — the end-of-stream flush —
    /// and only then reports itself dead. `stalled` models an encoder that never finishes.
    struct FlushingEncoder {
        me: Mutex<Weak<FlushingEncoder>>,
        hub: Mutex<Weak<ConsumerHub>>,
        alive: AtomicBool,
        stops: AtomicUsize,
        held: u64,
        first_pts: u64,
        published: AtomicUsize,
        refused: AtomicUsize,
        stalled: bool,
        delay: Duration,
    }

    impl FlushingEncoder {
        fn new(held: u64, first_pts: u64, stalled: bool, delay: Duration) -> Arc<Self> {
            let me = Arc::new(Self {
                me: Mutex::new(Weak::new()),
                hub: Mutex::new(Weak::new()),
                alive: AtomicBool::new(true),
                stops: AtomicUsize::new(0),
                held,
                first_pts,
                published: AtomicUsize::new(0),
                refused: AtomicUsize::new(0),
                stalled,
                delay,
            });
            *me.me.lock() = Arc::downgrade(&me);
            me
        }

        fn bind(&self, hub: &Arc<ConsumerHub>) {
            *self.hub.lock() = Arc::downgrade(hub);
            let me = self.me.lock().upgrade().expect("the test holds the Arc");
            hub.set_control(Arc::downgrade(&me) as Weak<dyn SessionControl>);
        }
    }

    impl SessionControl for FlushingEncoder {
        fn stop_async(&self) {
            self.stops.fetch_add(1, Ordering::Relaxed);
            if self.stalled {
                return; // a wedged encoder: no flush, never ends
            }
            let Some(me) = self.me.lock().upgrade() else {
                return;
            };
            let hub = self.hub.lock().clone();
            // The flush runs on the encoder's own thread, not inside this call, exactly like
            // `Worker::flush`; the drain has to wait for the producer to end.
            std::thread::spawn(move || {
                std::thread::sleep(me.delay);
                let Some(hub) = hub.upgrade() else {
                    me.alive.store(false, Ordering::Relaxed);
                    return;
                };
                for i in 0..me.held {
                    let pts = me.first_pts + i;
                    let ok = hub.publish(Packet {
                        data: &[0x5a, i as u8],
                        pts,
                        dts: pts as i64,
                        keyframe: i == 0,
                        taken: Instant::now(),
                    });
                    if ok {
                        me.published.fetch_add(1, Ordering::Relaxed);
                    } else {
                        // The queue was closed under the flush: exactly the E3 bug.
                        me.refused.fetch_add(1, Ordering::Relaxed);
                    }
                }
                me.alive.store(false, Ordering::Relaxed);
            });
        }

        fn force_keyframe(&self) {}

        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::Relaxed)
        }
    }

    fn drain_hub(encoder: &Arc<FlushingEncoder>, config: Config) -> (Arc<ConsumerHub>, Consumer) {
        let hub = Arc::new(ConsumerHub::new(config.clone(), None));
        encoder.bind(&hub);
        let consumer = hub
            .attach(&config, AttachOptions::new().with_queue_capacity(64))
            .expect("consumer");
        (hub, consumer)
    }

    /// The pictures NVENC holds when the output stops must reach the muxer: the queue stays open
    /// until the flush has arrived, and the drain detaches only afterwards.
    #[test]
    fn a_stop_takes_the_encoders_flush_before_it_detaches() {
        const HELD: u64 = 12; // pool - 1 for the record profile: look-ahead 8 + 3 B-frames
        const HELD_FROM: u64 = 100;
        let encoder = FlushingEncoder::new(HELD, HELD_FROM, false, Duration::from_millis(20));
        let (hub, consumer) = drain_hub(&encoder, base());

        // Two pictures already in flight when the stop arrives.
        for pts in 0..2 {
            assert!(hub.publish(packet(pts, pts == 0)));
        }

        let stop = AtomicBool::new(true); // the lease fired while those two were queued
        let mut seen: Vec<u64> = Vec::new();
        let outcome = consumer.drain_until_end(&stop, FLUSH_BOUND, &mut |p| {
            seen.push(p.pts);
            true
        });

        assert_eq!(
            outcome,
            DrainOutcome::Finished,
            "the session ended: the flush completed"
        );
        let mut expected: Vec<u64> = (0..2).collect();
        expected.extend(HELD_FROM..HELD_FROM + HELD);
        assert_eq!(
            seen, expected,
            "every picture arrived, in order, including the flushed tail"
        );
        assert_eq!(
            encoder.refused.load(Ordering::Relaxed),
            0,
            "the hub was closed before the flush: the tail would have been refused"
        );
        assert_eq!(encoder.published.load(Ordering::Relaxed), HELD as usize);
        assert_eq!(consumer.received(), 2 + HELD);
        assert_eq!(
            encoder.stops.load(Ordering::Relaxed),
            1,
            "the session was asked to flush once"
        );

        consumer.detach();
        assert_eq!(hub.consumer_count(), 0);
        assert!(hub.is_closed(), "the last detach closed the session");
    }

    /// Pictures keep arriving faster than [`DRAIN_POLL`] while an output records, so the poll never
    /// runs out: the stop has to be seen between two pictures. Seen only on an empty poll, it was
    /// missed for as long as the encoder was fed, and the pictures it still held were lost.
    #[test]
    fn a_stop_is_seen_while_pictures_keep_arriving() {
        const HELD: u64 = 12;
        const HELD_FROM: u64 = 1_000_000;
        let encoder = FlushingEncoder::new(HELD, HELD_FROM, false, Duration::from_millis(20));
        let (hub, consumer) = drain_hub(&encoder, base());
        let stop = Arc::new(AtomicBool::new(false));

        // The encoder's live pictures, until it is asked to finish (bounded, so a miss fails below).
        let live = {
            let (hub, encoder) = (Arc::clone(&hub), Arc::clone(&encoder));
            std::thread::spawn(move || {
                let until = Instant::now() + 2 * FLUSH_BOUND;
                let mut pts = 0;
                while encoder.stops.load(Ordering::Relaxed) == 0 && Instant::now() < until {
                    hub.publish(packet(pts, pts == 0));
                    pts += 1;
                    std::thread::sleep(DRAIN_POLL / 10);
                }
            })
        };
        let asked = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                stop.store(true, Ordering::Relaxed);
                Instant::now()
            })
        };
        let mut held = 0;
        let outcome = consumer.drain_until_end(&stop, FLUSH_BOUND, &mut |p| {
            held += u64::from(p.pts >= HELD_FROM);
            true
        });
        let ended = Instant::now();
        let took = ended.duration_since(asked.join().expect("the stop"));
        live.join().expect("the live pictures");

        assert_eq!(outcome, DrainOutcome::Finished);
        assert_eq!(held, HELD, "every picture the encoder held is delivered");
        assert!(took < FLUSH_BOUND, "the stop waited {took:?} to be seen");
        consumer.detach();
    }

    /// A stopped consumer that is not the session's last one must not flush the session for the
    /// others (a stream and a recording share one session): it takes what is queued and leaves.
    #[test]
    fn a_consumer_that_is_not_the_last_does_not_finish_the_session() {
        let encoder = FlushingEncoder::new(4, 500, false, Duration::from_millis(10));
        let (hub, first) = drain_hub(&encoder, base());
        let second = hub
            .attach(&base(), AttachOptions::new())
            .expect("second consumer");

        assert!(!first.finish(), "another consumer still reads the session");
        assert_eq!(
            encoder.stops.load(Ordering::Relaxed),
            0,
            "the session must keep running"
        );
        assert!(!hub.is_finishing());

        let stop = AtomicBool::new(true);
        let outcome = first.drain_until_end(&stop, FLUSH_BOUND, &mut |_| true);
        assert_eq!(outcome, DrainOutcome::Detached);
        first.detach();
        assert_eq!(
            hub.consumer_count(),
            1,
            "the other output keeps the session open"
        );
        assert!(!hub.is_closed());

        // The last one does finish it, and the flush reaches it.
        let mut tail = 0;
        let outcome = second.drain_until_end(&stop, FLUSH_BOUND, &mut |_| {
            tail += 1;
            true
        });
        assert_eq!(outcome, DrainOutcome::Finished);
        assert_eq!(tail, 4, "the last consumer got the flushed pictures");
        assert_eq!(encoder.stops.load(Ordering::Relaxed), 1);
        second.detach();
        assert!(hub.is_closed());
    }

    /// Both consumers stop at the same instant (`Engine::drop` releases every lease together). The
    /// first one must decline while the other still reads the session, the second must take the
    /// flush, and both drains — still attached while it runs — must receive the tail.
    #[test]
    fn two_consumers_stopping_together_still_flush_once_and_both_get_the_tail() {
        let encoder = FlushingEncoder::new(4, 700, false, Duration::from_millis(10));
        let (hub, first) = drain_hub(&encoder, base());
        let second = hub
            .attach(&base(), AttachOptions::new())
            .expect("second consumer");

        assert!(
            !first.finish(),
            "the second output had not asked to stop yet"
        );
        assert!(
            second.finish(),
            "the last consumer takes the flush for the session"
        );
        assert_eq!(
            encoder.stops.load(Ordering::Relaxed),
            1,
            "one flush, not two"
        );

        let stop = AtomicBool::new(true);
        let (mut a, mut b) = (0, 0);
        let out_first = first.drain_until_end(&stop, FLUSH_BOUND, &mut |_| {
            a += 1;
            true
        });
        let out_second = second.drain_until_end(&stop, FLUSH_BOUND, &mut |_| {
            b += 1;
            true
        });
        assert_eq!(out_first, DrainOutcome::Finished);
        assert_eq!(out_second, DrainOutcome::Finished);
        assert_eq!(
            (a, b),
            (4, 4),
            "both outputs of the shared session got the flushed pictures"
        );
        first.detach();
        assert!(
            !hub.is_closed(),
            "one output leaving keeps the session for the other"
        );
        second.detach();
        assert!(hub.is_closed());
    }

    /// A wedged encoder must not hold the stop: the drain gives up at its bound and the stop
    /// continues without the tail.
    #[test]
    fn a_stalled_encoder_still_lets_the_stop_return_inside_the_bound() {
        let bound = Duration::from_millis(150);
        let encoder = FlushingEncoder::new(0, 0, true, Duration::ZERO);
        let (hub, consumer) = drain_hub(&encoder, base());
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        let outcome = consumer.drain_until_end(&stop, bound, &mut |_| true);
        let took = started.elapsed();
        assert_eq!(outcome, DrainOutcome::TimedOut);
        assert!(
            took >= bound,
            "it must wait for the flush, not give up early ({took:?})"
        );
        assert!(
            took < Duration::from_secs(1),
            "a wedged encoder must not hold the stop past its bound ({took:?})"
        );
        consumer.detach();
        assert!(hub.is_closed(), "the stop still closes the session");
    }

    /// A stop on a session that is already dead ends at once (no waiting, no detach loop).
    #[test]
    fn a_stop_after_the_producer_ended_returns_at_once() {
        let encoder = FlushingEncoder::new(0, 0, false, Duration::ZERO);
        let (hub, consumer) = drain_hub(&encoder, base());
        encoder.alive.store(false, Ordering::Relaxed);
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        let outcome = consumer.drain_until_end(&stop, FLUSH_BOUND, &mut |_| true);
        assert_eq!(outcome, DrainOutcome::Finished);
        assert!(
            started.elapsed() < DRAIN_POLL + Duration::from_millis(100),
            "a dead producer must not cost the flush bound"
        );
        consumer.detach();
        assert!(hub.is_closed());
    }

    /// A sink that refuses a packet (the output died, e.g. FFmpeg exited) ends the drain at once:
    /// the stop must not then wait out the flush bound for pictures nobody will take.
    #[test]
    fn a_refusing_sink_ends_the_drain_without_waiting_for_the_bound() {
        let encoder = FlushingEncoder::new(4, 200, false, Duration::from_millis(50));
        let (hub, consumer) = drain_hub(&encoder, base());
        assert!(hub.publish(packet(0, true)));
        let stop = AtomicBool::new(false); // no stop yet: the sink alone must end it
        let started = Instant::now();
        let outcome = consumer.drain_until_end(&stop, FLUSH_BOUND, &mut |_| false);
        assert_eq!(outcome, DrainOutcome::SinkRefused);
        assert!(
            started.elapsed() < DRAIN_POLL + Duration::from_millis(100),
            "a gone output must not wait for the flush"
        );
        consumer.detach();
        assert!(hub.is_closed());
    }
}
