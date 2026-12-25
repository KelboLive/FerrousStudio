# Encoder sharing: one encode, several consumers

> **Ported from `main` (`4262fc7`), 2026-12-09.** No longer a proposal. This tree has the packet hub
> (`crates/ferrous-nvenc/src/share.rs`: `ConfigHash`, `ConsumerHub`, bounded per-consumer queues,
> drain-before-close on stop), session groups (`session.rs`), the shared conversion ring
> (`fabric.rs`, B1) and the compositor-side group lookup (`EncoderGroupKey` in `gpu.rs`). Identical
> outputs share one session and receive byte-identical packets (P0-2 `a2eab59`, B1 `5be7f4d`,
> profiles `b878947`). So §1's "current topology" - every output its own session, device, video
> processor and slots - and §5's staging are history; the file it plans as `hub.rs` is `share.rs`
> here. §2, §4 and §6 remain the reasoning to read before changing any of it. Replay still keeps its
> own session because its recipe differs (P2-1), and Link shares only on an exact `ConfigHash`
> match. `AUDIT-OUTPUT.md` is authoritative for the packet path as built, `AUDIT-HANDLES.md` R7 for
> session bounds, `BEYOND-OBS.md` B1 for the status line.

Design note for branch `perf/obs-render`. No production code was changed for this
document.

> **Status.** The NVENC crate in this working tree already contains the session
> lifecycle work from concurrent edits: `Config::reconfigure_plan`,
> `GpuEncoder::reconfigure`, `EncoderOptions` (four canvas slots by default,
> split-frame policy, worker priority) and the related tests. The sharing layers
> described here — the packet hub, compositor lookup, replay attach and Link
> reuse — are not implemented yet. Line numbers are from this working tree and
> may move as that concurrent work lands.

## The short answer

Ferrous can encode once and feed several consumers **only when the consumers ask
for the same encoding**. The shareable thing is the compressed access unit
(`data`, `pts`, `dts`, `keyframe`), not the container. Each consumer still needs
its own muxer, because MPEG-TS continuity counters, PCR, PAT/PMT, FLV/RTMP
tagging and MP4 sample tables are per stream.

Concretely:

- **Two outputs with identical `ferrous_nvenc::Config`** can share one NVENC
  session, one D3D11 video processor, one set of canvas slots and one NV12
  picture pool. Every sink receives the same bytes. This is the only case where
  "quality unchanged" is a provable statement: the bitstream is not touched.
- **Replay can attach to the recording encoder**, but only after making the
  replay's encoding settings equal to the recording's (look-ahead, multipass,
  B-frame references, GOP). That changes what the replay buffer encodes today
  (usually for the better) and its file size, so it must be an explicit policy,
  not a silent optimisation.
- **Link can reuse a local encoder only when its `Config` matches exactly**,
  which is rare with today's defaults (Link uses VBR, p6, no B-frames, 2 s GOP).
  Sharing a 6 Mbit/s stream encoder with a 40 Mbit/s LAN Link would change Link
  quality, so it must not happen.
- **Different codec, resolution, fps, rate control, bitrate, preset,
  look-ahead, B-frames, multipass or GOP means a second encoder.** There is no
  free way to serve those from one encoder without decoding and re-encoding.
- **Vertical and program are different pictures.** They must never share an
  encoder, even when their sizes happen to match.

The main win is not CPU (muxing and audio remain per output). It is NVENC
sessions, D3D11 devices, VRAM and duplicate video-processor passes, plus a lower
risk of hitting a driver session limit.

---

## 1. Current topology

### 1.1 How an encoder is created

For a normal output:

1. `Engine::start_output*` calls `zero_copy_config()`
   (`crates/ferrous-engine/src/lib.rs:648`). It returns a
   `ferrous_nvenc::Config` and a container format (`h264`, `hevc`, `obu`) when
   the output is an NVIDIA encoder, zero-copy is on, the renderer is not CPU,
   and there are no custom FFmpeg arguments.
2. `start_zero_copy()` (`lib.rs:728`) builds a `Sink` closure and pushes an
   `EncoderRequest` (`lib.rs:627`) into `Shared::encoder_requests`.
3. The render thread takes the requests (`lib.rs:2306`) and calls
   `GpuCompositor::add_gpu_encoder_tagged()` (`crates/ferrous-render/src/gpu.rs:401`).
4. `GpuEncoder::new()` (`crates/ferrous-nvenc/src/encoder.rs:131`) creates:
   - a D3D11 device and immediate context on the compositor's adapter;
   - two shared fences and **4** shared BGRA canvas slots by default
     (`EncoderOptions::slots`, clamped 2–8; 3 was the previous value);
   - a D3D11 video processor for BGRA → NV12 (BT.709 limited) with scaling;
   - an NVENC session (`Session::open` + `initialize`);
   - an NV12 input pool of `4 + look-ahead depth + effective B-frames` textures,
     with a registered NVENC input and a bitstream buffer for each;
   - its own `gpu-encoder` thread (raised to `THREAD_PRIORITY_HIGHEST` by
     `EncoderOptions::priority`, unless set to normal).

So each encoder is not just an NVENC session. It is a D3D11 device, a video
processor, four full-canvas BGRA textures, an NV12 pool and a thread. Two
outputs with the same settings duplicate all of it.

For a Ferrous Link:

- `sync_links()` builds a `LinkGpuPlan` in `start_link_sender()`
  (`lib.rs:3604`) but creates no encoder yet.
- The render loop asks for one when the Link has its first client
  (`link_gpu_encoder_due`, `lib.rs:3425`; request at `lib.rs:2370`).
- It is created on the program compositor with `tag: Some(link_tag)`, so it can
  be dropped when that Link goes away (`retain_encoders`, `gpu.rs:536`).
- An enabled Hardware Link with nobody watching holds no NVENC session today.

### 1.2 How many encoders

| Consumer | Encoders today | Notes |
|---|---:|---|
| Main stream | 0 or 1 | zero-copy if `h264_nvenc`/`hevc_nvenc`/`av1_nvenc` and eligible |
| Recording | 0 or 1 | its own `GpuEncoder`, even when `record.same_as_stream` |
| Replay buffer | 0 or 1 | uses `effective_record_encoder()` but its own session |
| Vertical replay | 0 or 1 | on the vertical compositor, when `replay.vertical_too` |
| Extra destination | 1 per enabled destination | on the program or vertical compositor |
| Hardware Link | 1 per watched Program Hardware Link | created at first client, kept after clients leave |
| FFmpeg process (mux/audio) | 1 per output | encodes only when zero-copy was not used |

Two details that people often miss:

- A zero-copy output still has **one FFmpeg process** per output. FFmpeg only
  muxes (`-c:v copy`), but it exists for the container and audio.
- When zero-copy is not used, FFmpeg encodes and may itself open an NVENC
  session. The "session count" that matters is therefore:
  `zero-copy outputs + zero-copy Link encoders + FFmpeg-encoding outputs`.

With NVENC selected for stream and recording (the usual hardware-encoding
setup), that is three sessions (stream + recording + replay) even before
vertical replay, extra destinations or Links. Two extra destinations and two
watched Links reach seven. Consumer drivers have historically capped concurrent
NVENC sessions at a few (the exact number is driver/GPU specific and is not
exposed by the API used here); opening beyond the cap fails and falls back to
FFmpeg. Every duplicate is also a wasted video-processor pass and tens of MiB
of VRAM. (Out of the box the stream and recording encoders are `libx264`, so
none of this applies until the user picks an NVIDIA encoder.)

### 1.3 What differs between them

`Config` is defined at `crates/ferrous-nvenc/src/lib.rs:90`. The values are
chosen in `zero_copy_config()` and in `start_link_sender()`.

| Field | Stream | Recording | Replay | Vertical replay | Extra destination | Hardware Link |
|---|---|---|---|---|---|---|
| Codec | stream encoder | record encoder | record encoder | record encoder | destination encoder | H.264/HEVC only |
| Encoder input | program canvas | program canvas | program canvas | vertical canvas | destination canvas | program canvas |
| Encoded size | global output size | `record.output_size` or global | global output size | vertical size | destination size | Link width/height |
| fps | global | global | global | global | global | Link fps, must equal global for the GPU path |
| Rate control | user | user | user | user | destination | always VBR |
| Bitrate / quality | user | user | user | user | destination | Link bitrate |
| Preset | user p1–p7 (default 5) | user | user | user | destination | Link preset (default 6) |
| Tuning | HQ | HQ | HQ | HQ | HQ | HQ |
| Look-ahead | **off** (live) | **on** for CQ/VBR | **off** (live) | off | off | off |
| Multipass | **off** | **on** | **off** | off | off | off |
| B-frames | user, ≤4 | user, ≤4 | user, ≤4 | user, ≤4 | user, ≤4 | **0** |
| B-frame refs | **off** | **on** (File only) | **off** | off | off | off |
| GOP | `keyint × fps` | `keyint × fps` | `min(keyint, 2) × fps` | same as replay | `keyint × fps` | `2 × fps` |

Additional facts:

- `Rate::Quality(q)` is NVENC VBR with `targetQuality = q`;
  `Rate::Cqp(q)` is `CONSTQP`; `Rate::Cbr` and `Rate::Vbr` set the average,
  maximum and VBV sizes (`encoder.rs:481`).
- `Session::initialize` always asks for
  `NV_ENC_TUNING_INFO_HIGH_QUALITY` (`encoder.rs`). Link's GPU path is meant
  to be low-latency, but the tuning is HQ; its latency comes only from no
  look-ahead, no B-frames and no multipass.
- `Config::lookahead_depth()` and `Config::effective_bframes()` are the
  canonical depth values (`lib.rs:127`/`136`); AV1 has no B-frames.
- `EncoderOptions` (`lib.rs:238`: slots, split-frame policy, worker priority)
  is not part of the bitstream recipe. It is chosen per encoder, not per
  consumer; see §2.1 for why it is outside the sharing key.
- `Stats.reconfigures` counts in-place rate-control changes (`lib.rs:289`).
- B-frame references are HEVC-only, need two or more B-frames, and need a GPU
  capability bit (`encoder.rs`); the request is only made for `Target::File`.
- Replay's GOP is shortened to the segment length so the segment muxer can cut
  on a keyframe: `keyint = min(keyint, segment_secs)` (`engine/lib.rs`).

**The important conclusion:** even with `record.same_as_stream` and identical
user settings, stream and recording differ (look-ahead, multipass, B-frame
refs); recording and replay differ (look-ahead, multipass, B-frame refs, GOP).
Today the only pairs that can produce the same `Config` are two identical extra
destinations, or — with `record.same_as_stream`, a non-CQ/VBR stream and a 2 s
keyframe — a stream and a replay. Stream+recording and recording+replay differ
in the target-driven fields. That is why sharing must start by defining one
canonical configuration per consumer group, not by deduplicating the UI.

### 1.4 Where packets are muxed

```
program canvas texture
  └─ one encoder per unique Config
       canvas copy -> D3D11 VP (BGRA -> NV12) -> NVENC
         └─ compressed packets (pts, dts, keyframe)
              ├─ Output A: EsMux(TS/IVF) -> FFmpeg stdin -> mkv/mp4/flv/mpegts
              ├─ Output B: EsMux(TS)    -> FFmpeg segment muxer -> replay dir
              └─ Link C:  EsMux(TS)     -> StreamPump -> Link wire
```

- Normal outputs: `PacketSink` → `output-video` thread → `EsMux` →
  `FFmpeg` (`-c:v copy`) (`crates/ferrous-output/src/lib.rs:701`). FFmpeg muxes
  video and audio, then writes or sends.
- Replay: same `Output` path, `Target::Replay` uses FFmpeg's `segment` muxer
  (`lib.rs:446`), with `-segment_time 2`, `-segment_wrap`, `-segment_format
  mpegts`. `save_replay()` concatenates the newest segment files
  (`lib.rs:1029`).
- Link: `link_encoder_sink()` (`crates/ferrous-engine/src/lib.rs:3658`) runs its
  **own** `EsMux` and pushes MPEG-TS chunks into `LinkSender`'s external stream
  input. The sender's `StreamPump` (`crates/ferrous-link/src/sender.rs:218`)
  scans TS packets, frames them with a timestamp, and builds a join message
  (PAT + PMT + keyframe) for late receivers.

Each consumer already has an independent muxer. The duplication is purely in the
encoder above it.

---

## 2. Shared-encoder design

### 2.1 Identity: the canonical `Config` is the key

Use `ferrous_nvenc::Config` itself as the sharing key. It contains every field
that changes the encoded bytes (codec, canvas size, encoded size, fps, rate
control, preset, GOP, look-ahead, multipass, B-frames, B-frame refs). The tuning
is currently a constant; if a low-latency tuning is added, it must become a
field and join the key.

`EncoderOptions` (slots, worker priority, split-frame policy) is deliberately
**outside** the key. Slots and priority do not change bytes, and split-frame
encoding is meant to change only how fast the picture is produced, not the
picture. Pick one set of options for the shared encoder. If a driver turns out
to produce different bytes under a forced split mode, either exclude forced
split from shared encoders or add the split policy to the key; do not assume it.

Required changes:

- Derive `Eq` for `Config` (and `Rate`); it is still only `PartialEq` in this
  tree.
- Add `Config::canonical()` and call it before a request. Canonicalisation must
  mirror what `Session::initialize` actually does:
  - fps at least 1;
  - even, non-zero output size;
  - preset clamped to 1–7;
  - B-frames via `effective_bframes()` (0–4, AV1 0);
  - look-ahead via `lookahead_depth()` (0 or 20);
  - B-frame refs only when HEVC and at least two B-frames;
  - keyframe interval at least 1;
  - rate values clamped the same way the encoder clamps them.
- Store the canonical config in `GpuEncoder` and expose it
  (`GpuEncoder.config` is already `pub`). Two requests that differ only in a
  field the encoder ignores must not create two sessions.

The compositor identity (program or vertical) is also part of the key in
practice, because the two `Renderer`s keep separate encoder lists. Never compare
across them: the pictures are different.

### 2.2 Ownership and lookup

Today `GpuCompositor` owns `Vec<AttachedEncoder>` and every request appends to
it. Change the entry to:

```rust
struct EncoderEntry {
    config: Config,                 // canonical, the sharing key
    enc: GpuEncoder,
    slots: Vec<wgpu::Texture>,      // the renderer's views of the shared slots
    hub: Arc<Mutex<Hub>>,           // packet fan-out
}
```

Replace `add_encoder_tagged` with `add_or_subscribe`:

```rust
pub fn add_or_subscribe(
    &mut self,
    owner: Owner,          // Output or Link(tag)
    config: Config,
    sink: OwnedSink,       // subscriber, not the encoder's only sink
    on_fail: FailHook,
) -> anyhow::Result<bool>   // true = joined an existing encoder
{
    // Drop entries whose encoder thread has already stopped.
    self.encoders.retain(|e| e.enc.is_alive());
    if let Some(e) = self.encoders.iter_mut().find(|e| e.config == config) {
        e.hub.lock().subscribe(owner, sink, on_fail);
        return Ok(true);
    }
    let hub = Arc::new(Mutex::new(Hub::new()));
    // Subscribe before the encoder thread can produce a packet; an empty hub
    // would otherwise read as "everyone left" and stop the new encoder.
    hub.lock().subscribe(owner, sink, on_fail);
    let encoder_sink: ferrous_nvenc::Sink = {
        let hub = hub.clone();
        Box::new(move |p| hub.lock().publish(p))
    };
    let enc = unsafe { GpuEncoder::new(hal.raw_device(), config.clone(), encoder_sink)? };
    let slots = /* as today: wrap enc.slot_resources() */;
    self.encoders.push(EncoderEntry { config, enc, slots, hub });
    Ok(false)
}
```

The engine's `EncoderRequest` changes only in the sink type and the reply:

```rust
struct EncoderRequest {
    vertical: bool,
    tag: Option<u64>,          // Link tag, None for an output
    config: Config,            // canonical
    sink: OwnedSink,
    on_fail: FailHook,
    reply: Sender<Result<EncoderStart, String>>, // started | joined
}
```

`start_zero_copy()` keeps its current order (ask the render thread for an
encoder, then start FFmpeg for muxing/audio). The difference is that a request
may join an existing encoder instead of creating one. The reply says whether it
joined, so the log and status can say "shared encoder" instead of pretending a
new session was created.

### 2.3 Packet fan-out

Put the hub in `ferrous-nvenc`, not in `ferrous-output`: it is about compressed
NVENC packets, it must work without a container, and `ferrous-output` must stay
free of a Windows/NVENC dependency.

```rust
pub struct OwnedPacket {
    pub data: Arc<[u8]>,
    pub pts: u64,
    pub dts: i64,
    pub keyframe: bool,
}

pub type OwnedSink = Box<dyn FnMut(&OwnedPacket) -> bool + Send>;
pub type FailHook = Box<dyn Fn(&str) + Send + Sync>;

pub struct Hub {
    subs: Vec<Subscriber>,
    next_id: u64,
    gop: VecDeque<OwnedPacket>,  // current GOP, for late joiners
    max_gop_bytes: usize,
}
```

`publish` is called on the encoder thread:

```rust
pub fn publish(&mut self, p: Packet<'_>) -> bool {
    if self.subs.is_empty() {
        return false; // stop the encoder; the compositor will prune it
    }
    if p.keyframe {
        self.gop.clear();
    }
    let packet = OwnedPacket {
        data: Arc::from(p.data),      // one copy per packet, not one per sink
        pts: p.pts,
        dts: p.dts,
        keyframe: p.keyframe,
    };
    self.gop.push_back(packet.clone());
    // Cap the cache by bytes as well as by "since the last keyframe".
    while self.gop_bytes() > self.max_gop_bytes && !self.gop.is_empty() {
        self.gop.pop_front();
    }
    for sub in &mut self.subs {
        sub.deliver(&packet);
    }
    self.subs.retain(|s| !s.dead);
    !self.subs.is_empty()
}
```

The one-copy-per-packet detail matters. Today each `Sink` does
`p.data.to_vec()`; with three outputs that is three copies of every encoded
frame. The hub allocates once and gives every subscriber the same `Arc<[u8]>`.
Subscribers that need an owned `EncodedFrame` clone the `Arc`, not the bytes.

Subscriber sinks must be non-blocking and must not call back into the hub:
`publish` holds the hub lock while it calls them, and unsubscribe happens
through the lease on another thread. `fail_all` takes the subscriber list out of
the lock before invoking `on_fail`, so an `on_fail` that drops a lease cannot
deadlock.

### 2.4 Per-sink state

Each subscriber owns:

```rust
struct Subscriber {
    id: u64,
    owner: Owner,                 // Output or Link(tag)
    sink: OwnedSink,
    on_fail: FailHook,
    need_keyframe: bool,          // start and every resume
    base_pts: Option<u64>,        // first accepted packet
    paused: bool,                 // Link with no clients
    join: JoinPolicy,             // Gop for replay; NextKeyframe for recording/live
    dead: bool,
}
```

Delivery is per-sink rebasing:

```rust
fn deliver(&mut self, p: &OwnedPacket) {
    if self.paused { return; }
    if self.need_keyframe && !p.keyframe { return; }
    if self.need_keyframe {
        self.need_keyframe = false;
        self.base_pts = Some(p.pts);
    }
    let base = self.base_pts.unwrap_or(p.pts);
    let out = OwnedPacket {
        data: p.data.clone(),
        pts: p.pts - base,
        dts: p.dts - base as i64,
        keyframe: p.keyframe,
    };
    if !(self.sink)(&out) {
        self.dead = true;
    }
}
```

`dts` is rebased by the same base, so the `dts <= pts` invariant and the
B-frame reorder delay are preserved.

Why per-sink bases are required:

- A replay that starts while a recording has been running for 30 minutes must
  not start its segment timestamps at 108 000 frames. The hub gives it 0.
- A Link that joins late must start at a keyframe and at a small timestamp; the
  receiver's demuxer and FFmpeg assume a stream that starts near zero.
- The recording itself keeps its own base, so adding a replay subscriber does
  not change the recording's timestamps or bytes.

### 2.5 Joining without changing the encoder's stream

Do **not** force an IDR on every subscribe by default. It would change the
existing consumers' bitstream (an extra keyframe and a bitrate pulse), and the
strict "same bytes at the same settings" guarantee would no longer hold for the
recording or stream that was already running.

Instead the hub keeps the current GOP in decode order (from the last keyframe).
A new replay subscriber (and any consumer that wants the recent past) can start
immediately from that GOP: the hub replays the cached keyframe and the access
units after it into the new sink, sets that sink's `base_pts` to the keyframe's
PTS, then continues live. A 2 s GOP at 60 fps is 120 packets; the output's file
queue is 240 packets, so it fits. The hub only replays the cache for
`JoinPolicy::Gop`; a `NextKeyframe` subscriber ignores the cache and waits.
A recording that must start at the button press uses `JoinPolicy::NextKeyframe`
(or its own encoder), not the history. For
a live Link subscriber, also use `NextKeyframe`: replaying two seconds of
history would add two seconds of latency to a receiver that is supposed to be
near-live. Link already accepts a join at the next keyframe (its `StreamPump`
builds the join message there).

If the GOP is long (or the cache is disabled), the subscriber waits for the next
natural keyframe. Shareable configurations should keep GOP ≤ 2 s anyway (replay
segments and Link join latency both want that), so the wait is bounded. The
cache is optional: enable it when the encoder can receive late subscribers
(recording, a stream that a Link may join) and skip it for a lone output, where
it is dead weight. Cap it by bytes and disable it for long GOPs.

Forced IDR remains useful as an explicit "start this sink now" option (for
example, a debug switch), but it is not the default and it must be documented as
a change to every consumer's stream.

**What joining means for start time.** A consumer that starts later begins at
the join keyframe, not at the wall-clock moment it was asked to start. For the
replay buffer this is fine: it wants the recent past and starts with the current
GOP. For a recording that must begin at the button press, joining a running
encoder can lose up to one GOP (2 s). Either start a separate encoder for that
recording, or force an IDR at the recording start (which changes every consumer's
stream for that instant). Extra destinations start together with the stream, so
they do not hit this. Attaching does **not** backfill the replay buffer from the
recording file: the replay starts with the current GOP and fills from there.
Backfilling from the recording is a separate feature, not part of sharing.

### 2.6 Start, stop and failure isolation

- **Start**: `start_zero_copy()` subscribes first, then starts FFmpeg. The
  existing `SinkState::Waiting` buffer becomes an `OwnedSink` adapter that holds
  packets until FFmpeg is ready. Because the hub only hands it packets starting
  at a keyframe, the waiting buffer is always decodable.
- **Stop**: an output stop unsubscribes its sink. Do this deterministically with
  a lease, not by polling:
  - `ferrous-output::Output` gets a small `add_stop_hook(Box<dyn FnOnce() + Send>)`
    (or a generic `Vec<StopHook>`). The engine puts an `EncoderLease` in it.
  - `EncoderLease::drop` calls `hub.unsubscribe(id)`.
  - A Link stores its lease in `ActiveLink`; replacing or removing the Link
    drops it.
  - If a stop races with an encoder failure, unsubscribe is idempotent.
- **Encoder stops when the last subscriber leaves**: `publish` returns false
  when `subs` is empty, the worker flushes and exits, and the compositor prunes
  the entry. An idle encoder with no packets also needs pruning:
  `encoders_prune()` should drop entries whose hub is empty.
- **Independent failure**:
  - A sink that returns false is removed; the other subscribers continue.
  - An encoder failure (NVENC error, device removed) calls
    `hub.fail_all(error)`, which invokes every subscriber's `on_fail` with the
    encoder's error and then drops the entry. For an output, `on_fail` calls
    `OutputStats::fail`; `Output::is_running()` then reports the real reason
    instead of "FFmpeg exited successfully" on a truncated file. For a Link, it
    sends an `EngineEvent::Error` and closes the stream channel. A muxer/disk/
    network failure is a sink failure, not an encoder failure: it must fail only
    that sink.
  - Do not leave a hub holding `PacketSink` clones after the encoder dies:
    dropping the subscribers is what lets the output's video thread end and
    FFmpeg finalise.
- **Link tags/owners**:
  - An entry can have output subscribers (`Owner::Output`) and Link subscribers
    (`Owner::Link(tag)`).
  - `retain_encoders(keep)` must remove only the Link owners whose tag is gone,
    and keep the entry if any output subscriber remains. Today it drops the
    whole encoder by tag, which would kill a shared stream.
  - `LinkGpuState` gains a path for "shared, no session of its own"; clients
    dropping to zero pauses or unsubscribes the Link, and the encoder stops only
    if nobody else is attached.

### 2.7 Back-pressure

The current `PacketSink::send` blocks up to 750 ms (live) or 2 s (file) and then
fails the output (`crates/ferrous-output/src/lib.rs:570`). With one encoder and
several sinks, blocking on one sink delays all of them, so the hub must never
block.

Add a non-blocking offer:

```rust
pub enum Offer { Accepted, Full, Closed }

impl PacketSink {
    pub fn try_send(&self, p: EncodedFrame) -> Offer;
    pub fn is_closed(&self) -> bool;
}
```

Policy per subscriber:

| Sink | Queue | On `Full` | Rationale |
|---|---|---|---|
| Stream | 16 packets (existing) | drop until the next keyframe; count skipped; fail only after a sustained stall | A live stream must stay live; a dropped P-frame poisons the stream until an IDR |
| Link | 256 chunks (existing) | switch to `try_send`; drop until the next keyframe; the receiver recovers at an IDR | Never let a slow LAN receiver stall the render/encoder |
| Recording | 240 packets (existing, ~4 s) | fail **that output** after the queue stays full; never stall the encoder | A recording that silently drops frames is worse than a clear error |
| Replay | 240 packets | same as recording | The segment muxer must not receive a broken GOP |

Important: when a drop happens, the sink must drop **the whole rest of the GOP**
until a keyframe. Dropping a single P-frame makes every later P-frame that
references it undecodable. The `need_keyframe` gate does exactly this.

A full queue is not necessarily an encoder problem: FFmpeg can be slow because
the disk or network is slow. Isolating the failure to that sink is the point.

### 2.8 Timestamps and PTS

The current encoder worker subtracts the first picture's timestamp
(`Worker::collect_one`, `encoder.rs:980`) and computes
`dts = collected - bframes`. That is fine for a session that lives as long as its
output, but it breaks session reuse: a new NVENC session would restart at 0 and
existing subscribers would see timestamps jump backwards.

Change the contract:

- The encoder emits **absolute** `pts` (the render frame number it was given)
  and an absolute `dts`:
  `dts = first_output_pts + collected - bframes`.
- The hub subtracts each subscriber's `base_pts` from both `pts` and `dts`.
- A single-subscriber encoder still yields 0-based timestamps because its hub
  base is its first packet.

This makes a reinit or a session swap transparent to the muxers: the new
session's first output is at frame N, the hub's base is unchanged, and the sink
sees N − base, continuing the old sequence. The one thing a reinit does add is a
keyframe (NVENC forces the first picture to IDR), which is desirable and is a
normal access point for every consumer.

`EsMux` already maps frame counts to 90 kHz and adds a 0.5 s offset so negative
DTS values remain positive (`crates/ferrous-output/src/es_mux.rs:105`). Per-sink
rebasing happens before `EsMux`, so every muxer sees a clean sequence starting
at its own zero.

### 2.9 Replay attaching to the recording (or the stream)

This is the highest-value attach, and it is mostly a policy problem, not a
technical one.

Conditions:

1. Same compositor (program recording ↔ program replay; vertical replay can only
   share a vertical encoder, never the program one).
2. A recording encoder exists and its canonical `Config` is known. Store it in
   `Outputs` (`record_encoder: Option<Config>`) when recording starts, or
   recompute it from settings if the recording was started with the current
   settings.
3. The replay adopts the recording's `Config` rather than its own:
   - same codec, canvas, encoded size, fps, rate control, bitrate, preset;
   - same look-ahead, multipass, B-frames and B-frame references;
   - same GOP.
   This is what makes the keys equal. It also means the replay buffer now gets
   the recording's quality (look-ahead, multipass, B-frame refs) instead of its
   current low-latency encoding. That is a real change in replay output and file
   size; expose it as "Replay uses the recording encoder" or make it the default
   only when the user already configured the two identically. If the recording
   uses `record.output_size`, the replay adopts that encoded size too; otherwise
   the encoded-size field differs and the keys cannot match.
4. The recording GOP must divide the replay segment length in frames:
   `(segment_secs × fps) % keyint_frames == 0`.
   - record GOP 2 s, segment 2 s → share.
   - record GOP 1 s, segment 2 s → share (every 2 s boundary is a keyframe).
   - record GOP 3 s, segment 2 s → do **not** share: FFmpeg's segment muxer
     would cut at the next keyframe (3 s, 6 s), and `save_replay`'s segment
     count estimate would be wrong; the replay would also have 3 s segments.
5. The replay starts at the next keyframe (or from the hub's current GOP). Its
   PTS base is that keyframe; its segments are 2 s apart from there. The
   recording's timestamps and bytes are untouched. The first segment after
   attaching may be shorter than 2 s because it starts at the join keyframe;
   every later segment is 2 s.

If the replay starts first and the recording starts later, the recording's
natural config has look-ahead/multipass/B-frame refs and will not match the
replay's live config. Do not silently downgrade the recording; let them run as
two encoders, or restart the replay buffer (losing its history) when the user
explicitly chooses to share. Document this asymmetry.

Replay attaching to the **stream** encoder is technically the same operation but
changes the replay's quality to the stream's rate control and bitrate. Only do
it when the user explicitly enables it, or when the stream's config already
equals the replay's desired config.

If the recording stops while a replay is attached, the replay keeps the encoder
(it is the remaining subscriber). If the replay stops, the recording is
unaffected. That is the independent-lifecycle requirement.

### 2.10 When Link can reuse the local encoder

`start_link_sender()` already restricts the GPU path to:

- `LinkSourceTarget::Program`;
- zero-copy on and a GPU renderer;
- H.264 or HEVC (`h264_nvenc` / `hevc_nvenc`);
- Link fps equal to the canvas fps.

Add the key check: the Link's `Config` must equal a live encoder's canonical
`Config`. With today's Link defaults that means VBR at the Link bitrate, p6 (or
the user's preset), GOP 2 s, no look-ahead, no multipass, no B-frames, HQ tuning.
A local stream or recording will normally differ (CBR/CQ, p5, B-frames,
look-ahead), so the default is "no share".

If the user configures a stream to exactly those settings, the Link can join it:

- The Link's sink is an `OwnedSink` that runs its own `EsMux` and pushes TS into
  `LinkSender`.
- Its `JoinPolicy` is `NextKeyframe` (no GOP replay, to avoid adding latency).
- On first client, the render thread finds the stream's encoder and subscribes;
  `LinkGpuState` records "shared". No new NVENC session is created.
- When the last Link client leaves, pause or unsubscribe the Link. If the stream
  is still attached, the encoder keeps running; if the Link was the only
  subscriber, the encoder stops and a later client creates or joins one again.
- If the shared encoder has B-frames, the Link receiver path has to be validated
  with B-frames (today Link always encodes with 0). The TS carries PTS/DTS, so it
  should work, but `ts.rs`/`StreamPump` keyframe classification and the receiver's
  jitter buffer were only exercised with B-frames=0. Test it before allowing
  sharing; if it fails, require B-frames = 0 for a Link-compatible key.

Do **not** reuse for a Link that is meant to be higher quality than the local
output (a 40 Mbit/s LAN stream vs a 6 Mbit/s internet stream), a different
resolution, a vertical/scene/source target, or a lower fps. Those are distinct
pictures or distinct rate control, and sharing would change Link quality.

---

## 3. When sharing is impossible or a bad idea

| Difference | Share? | Why | Fallback |
|---|---|---|---|
| Same codec/size/fps/RC/preset/GOP/look-ahead/B-frames | **Yes** | Same `Config`; bitstream identical | One encoder, N sinks |
| Container only (mkv vs mp4 vs flv vs TS) | Yes | Container is per sink | N muxers, one encoder |
| Audio codec/track/bitrate only | Yes | Audio never goes through the video encoder | N FFmpeg processes, one encoder |
| Destination URL only | Yes | Same video bits, different muxer/network | One encoder, N senders |
| Bitrate or rate control | No | One encoder has one rate control; changing it changes quality for everyone | Separate encoder |
| Resolution or encoded size | No | The video processor and NVENC session are sized at init; scaling the decoded stream means decode + scale + re-encode | Separate encoder |
| fps | No | Dropping every other P-frame breaks references; temporal layers are not exposed here | Separate encoder |
| Codec | No | NVENC session codec is fixed at open | Separate encoder |
| Preset / look-ahead / multipass / B-frames / B-frame refs / GOP | No (unless one side adopts the other's) | These change the coding tools and reference structure; reconfiguring mid-stream is limited | Separate encoder, or adopt a common config on purpose |
| Program vs vertical | **Never** | Different composed pictures, even at the same size | Separate encoders on separate compositors |
| Link with a higher bitrate / preset / resolution | No | Would silently reduce Link quality | Link keeps its own encoder |
| TikTok / platform-specific tuning | No across the boundary | Live streams keep B-frame refs off (the known HEVC freeze); a recording has them on | Separate encoder; do not normalise `b_ref` away |
| One consumer only | Irrelevant | No duplicate to remove | One encoder |

A note on multi-engine GPUs: separate encoders can run on different NVENC
engines in parallel. Sharing identical work is still strictly better (the same
bytes, less work), but do not try to collapse *different* work into one session
just to reduce the session count; that can reduce throughput on a GPU that has
several engines. Query `NV_ENC_CAPS_NUM_ENCODER_ENGINES` when tuning this.

The fallback is always the current path: keep a separate `GpuEncoder`, or fall
back to `Output::start()` (FFmpeg) when the GPU path cannot start. Never
transcode one encoder's output to another bitrate/resolution to fake sharing.

---

## 4. Session lifecycle

### 4.1 Today

- One session per encoder, opened at start, closed when the encoder is dropped.
- The NVENC crate now has an in-place reconfigure path, but the engine does not
  use it yet:
  - `Config::reconfigure_plan()` (`crates/ferrous-nvenc/src/lib.rs:154`) says
    `InPlace` for rate-control-only changes and `NeedsReinit` for codec, canvas
    or encoded size, fps, preset, keyframe interval, B-frame references, or a
    deeper look-ahead/B-frame pipeline than the pool allocated at creation.
  - `GpuEncoder::reconfigure()` (`encoder.rs:391`) sends the new `Config` to the
    encoder thread, which owns the NVENC session; `Session::reconfigure()`
    (`encoder.rs:745`) checks dynamic-bitrate and dynamic-RC capabilities,
    rewrites rate control, sets `resetEncoder` and `forceIDR`, and returns
    `Reconfigured::NeedsReinit` instead of touching the session when the driver
    refuses. `Stats.reconfigures` counts successes.
  - `EncoderOptions` (`lib.rs:238`) gives four canvas slots by default (2–8),
    a split-frame policy (`Auto` by default) and a worker priority (`Auto` =
    high, `THREAD_PRIORITY_HIGHEST`). NVENC has no session-priority parameter;
    the worker thread is the lever that exists.
- The engine still starts the encoder with default options and never calls
  `reconfigure()`. Encoder-only changes (bitrate, preset, rate control) are not
  applied to a running output; they take effect on the next start.
  Video/audio-device changes restart the render pipeline and are refused while
  recording or streaming (`apply_settings`, `engine/lib.rs:1004`).
- A full engine reinit is still a stop/start, including a new FFmpeg muxer and a
  new file/stream.

### 4.2 Rules (matching the code that exists, plus the sharing swap)

| Change | Action | Keyframe / output impact |
|---|---|---|
| Bitrate (CBR/VBR average/max/VBV) | `nvEncReconfigureEncoder` in place | The current implementation sets `resetEncoder` + `forceIDR`, so one IDR |
| Rate-control mode (CBR ↔ VBR ↔ CQ ↔ CQP) | In place if `NV_ENC_CAPS_SUPPORT_DYN_RCMODE_CHANGE`; otherwise `NeedsReinit` | One IDR |
| AQ strength / target quality | In place | One IDR |
| Look-ahead / multipass / B-frame depth | In place if the new look-ahead + B-frame depth fits the pool allocated at creation; deeper → reinit | One IDR; a deeper pool needs a new session |
| GOP length / keyframe interval | `NeedsReinit` in the current plan (could be relaxed later) | New session; first picture is IDR |
| Preset | `NeedsReinit` | New session; first picture is IDR |
| Codec | `NeedsReinit` | New session; first picture is IDR |
| Resolution / encoded size | `NeedsReinit` + rebuild the video processor, views, NV12 pool and slots | New session; first picture is IDR |
| B-frame references | `NeedsReinit` | New session; first picture is IDR |
| fps | `NeedsReinit` | New session; first picture is IDR |
| Tuning | New session | First picture is IDR |
| Slots | New encoder (one texture per slot) | New session; brief gap |
| Worker priority | Set at worker start today; a live change would need a worker restart or a new encoder | None or brief gap |
| Split-frame policy | New session (it is an `NV_ENC_INITIALIZE_PARAMS` field) | New session; brief gap |

Implementation (already present in `ferrous-nvenc`):

```rust
// lib.rs
pub enum ReconfigurePlan { InPlace, NeedsReinit }
impl Config {
    pub fn reconfigure_plan(&self, new: &Config) -> ReconfigurePlan;
}

// encoder.rs
pub enum Reconfigured { Reconfigured, NeedsReinit }
impl GpuEncoder {
    pub fn reconfigure(&mut self, new: Config) -> anyhow::Result<Reconfigured>;
}
```

- `Session::reconfigure()` builds a fresh `NV_ENC_CONFIG` from the preset and
  the new `Config`, applies rate control, checks the dynamic-bitrate and
  dynamic-RC capabilities, and calls `nvEncReconfigureEncoder`. On
  `INVALID_PARAM`/`UNSUPPORTED_PARAM` it returns `NeedsReinit` with the live
  session untouched.
- The current implementation forces an IDR on every successful in-place change.
  That is deliberate (a VBV/rate-control reset should start at an access point),
  but it means a bitrate change is not byte-neutral for the stream. If a future
  use needs a bitrate change without an IDR, that is a separate, tested change.
- For a full reinit, keep the **same `Hub`** and swap the `GpuEncoder` behind
  it. Subscribers keep their sinks and PTS bases. The new session starts at the
  current render frame, and the absolute PTS change from §2.8 keeps timestamps
  continuous.
- `nvEncInitializeEncoder` is not a general reconfigure API. Treat a "reinit" as
  a new session; do not assume the old session can be re-initialised in place.
- If opening the new session fails (session limit, driver error), keep the old
  encoder if it is still alive; otherwise fail the subscribers and let the
  engine fall back to FFmpeg or reconnect the stream.
- During a reinit the output may miss a few frames. For recordings, either
  accept a timestamp gap and an IDR (the file remains valid) or restart the
  output; for live streams, the reconnect path already tolerates this. Be
  explicit in the UI: changing preset/resolution restarts the encoder.

### 4.3 Priority, engines and split-frame

- Ferrous already raises the process's GPU scheduling priority with
  `D3DKMTSetProcessSchedulingPriorityClass` (`engine/lib.rs:2138`), the same call
  OBS makes.
- The NVENC headers bound in this tree expose **no per-session priority field**
  (`NV_ENC_INITIALIZE_PARAMS` has no priority member). The crate does the next
  best thing: `EncoderOptions::priority` raises the `gpu-encoder` worker thread
  to `THREAD_PRIORITY_HIGHEST` (`Priority::Auto` resolves to high). Do not invent
  a session priority. The other levers are the process priority, fewer redundant
  sessions, the preset, and the driver's engine scheduling.
- `NV_ENC_CAPS_NUM_ENCODER_ENGINES` is read into `GpuEncoder.engines`. With
  several independent streams, the driver can use several engines; with one
  shared stream, one session uses one engine (or a split group).
- `EncoderOptions::split_encode` is `Auto` by default; `SplitEncode::On`/`Off`
  force it. `Session::initialize` calls `split_choice()` and sets
  `splitEncodeMode`; `GpuEncoder.split` reports `Off`, `Auto` or `Forced`.
  H.264 cannot be split. Forced split can help one high-resolution/high-fps
  encode, but the driver owns the strip layout and it may change output bytes;
  benchmark before forcing it. It is orthogonal to sharing: sharing removes
  duplicate work; split encoding makes one encode faster.

### 4.4 Slots and repeat behaviour

These do not change when encoders are shared, but they interact with the hub:

- `DEFAULT_SLOTS = 4` shared BGRA canvas slots (2–8). Three was the old value;
  four removes most repeats under a jittery encoder at 60 fps for one extra
  frame of latency, and six costs two more frames for a small further gain
  (`lib.rs:274`). The render thread scans for a free slot; if none is free,
  `begin()` returns `None`, the frame is skipped and `tick()` sends a `Repeat`
  so the encoder still emits one picture per tick (`encoder.rs:448`, `481`).
- `Worker::run` fills any missing PTS values with repeats, so audio/video stay in
  step even if the render thread skipped ticks.
- The NV12 input pool is `4 + lookahead_depth + effective_bframes`; bitstream
  buffers use the same count. That is why a deeper look-ahead or B-frame
  pipeline forces a full reinit when it changes.
- Repeats re-encode the last registered input; every subscriber receives the
  repeated packet. A slow subscriber does not cause the encoder to skip: the hub
  drops per sink, so the encoder's slot cadence and repeat count are unchanged.
- One encoder means one `feed_encoders` canvas copy and one video-processor pass
  per unique config. Today it is one per output. This is a direct GPU cost
  reduction, not just a session-count win.

---

## 5. Staged plan

Each stage is independently shippable. GPU tests skip when NVENC or an NVIDIA
adapter is absent; unit tests run everywhere.

### Stage 1 — Hub, canonical config, instrumentation (S/M)

**Ship:** `ferrous-nvenc` gains `hub.rs`, `Config: Eq`, `Config::canonical()`,
and a live-session counter. The reconfigure/options work is already in the
crate from concurrent edits; do not duplicate it. No engine behaviour changes
yet; the hub is not wired into the compositor.

**Why first:** it proves the packet-level guarantee without touching output
lifecycles, and it gives the later stages a tested primitive.

**Tests / evidence:**

- `cargo test -p ferrous-nvenc hub`:
  - three subscribers receive identical `(data, pts, dts, keyframe)` for every
    packet;
  - `Arc::ptr_eq` shows one packet allocation shared by all subscribers;
  - a late subscriber starts on a keyframe and its first PTS is 0;
  - a subscriber that returns false is removed and the others continue;
  - a paused subscriber resumes at the next keyframe;
  - empty hub returns false (the encoder should stop);
  - `fail_all` calls every subscriber once with the error.
- GPU-gated, ignored by default:
  `one_encoder_two_sinks_are_byte_identical` — one real `GpuEncoder`, a hub with
  two collectors, 30 upload frames plus repeats; assert both collectors saw the
  same sequence, and that it matches a single-collector run with the same
  `Config`.
- Session counter test: opening two encoders reports
  `ferrous_nvenc::live_sessions() == 2`; dropping one reports 1.

**Exit criteria:** no production path uses the hub yet; all existing tests pass;
the byte-identical hardware test passes on at least one NVIDIA machine.

### Stage 2 — Compositor lookup + replay attach + identical-output dedupe (M/L)

**Ship:** `add_or_subscribe`, `EncoderEntry { config, hub }`, `Owner`/tag-aware
retention, `PacketSink::try_send`, stop hooks, engine `EncoderRequest` changes,
`Engine::gpu_encoder_count()`, replay config normalisation. Any two zero-copy
outputs with the same canonical `Config` now share; a replay started after a
recording joins it when the GOP aligns.

**Tests / evidence:**

- `cargo test -p ferrous-output`: `try_send` returns Accepted/Full/Closed,
  `is_closed` follows `Output` shutdown, a stop hook runs exactly once.
- `cargo test -p ferrous-engine --test record_e2e` (GPU-gated):
  - `replay_shares_the_recording_encoder`: start recording, then replay, same
    settings; `gpu_encoder_count() == 1`; both files decode; saved replay
    duration is sane.
  - `replay_does_not_share_when_gop_does_not_align`: record GOP 3 s, replay
    segment 2 s; encoder count is 2; both work.
  - `stopping_replay_keeps_recording` and `stopping_recording_keeps_replay`:
    the survivor keeps running and the encoder count stays 1 while one
    subscriber remains.
  - `replay_starts_on_a_keyframe`: start recording, wait ~1.3 s, start replay;
    inspect the first complete replay segment with `ffprobe` and assert its
    first video frame is a keyframe.
  - `two_identical_destinations_share_one_encoder`: two extras with identical
    encoder/size; count 1; stop one; the other continues.
  - `recording_bytes_are_unchanged_by_a_replay_subscriber`: with a deterministic
    test pattern, record with and without a replay attached; compare the
    elementary video stream (extract with `-f h264`/`-f hevc`) or its packet
    hashes. Attach time must be controlled so the start frame matches.
- Byte-identical two-muxer test: one real encoder, two `Output::start_encoded`
  muxers (mkv and mp4), same packets; extract both elementary streams and
  compare SHA-256. The containers differ; the video packets do not.
- Session count: assert from the test's canonical configs, not a hard-coded
  number. Three distinct configs (stream CBR, recording CQ, replay) → 3; when
  recording+replay share → 2; two identical extras → one fewer than today; a
  stream and a replay with `same_as_stream` and an already-compatible CBR config
  may also collapse to 2. Log `live_sessions()` on start/stop.

**Exit criteria:** replay attaches without touching the recording's stream;
independent stop/failure; no regression in `record_e2e`, `replay_buffer_saves_clip`,
or `scaled_gpu_nv12_records_1440p_canvas_to_1080p`.

### Stage 3 — Link reuse (M)

**Ship:** Link requests go through `add_or_subscribe` with `Owner::Link(tag)`;
`LinkGpuState::Shared`; pause/unsubscribe when clients drop; the Link sink uses
`try_send` instead of a 500 ms blocking send. No wire change.

**Tests / evidence:**

- `link_reuses_the_stream_encoder_when_settings_match`: configure the stream as
  VBR, p6, 2 s GOP, 0 B-frames at the Link bitrate/size/fps; start the stream and
  a Hardware Link with the same values; connect a receiver; assert the Link adds
  no live session and the receiver decodes.
- `link_keeps_its_own_encoder_when_quality_differs`: different bitrate or preset;
  assert two sessions and both decode.
- `removing_the_link_keeps_the_stream`: start both, stop the Link; the stream
  keeps running and its session stays.
- `a_late_link_client_gets_a_keyframe`: connect a second receiver after 5 s;
  assert it receives a picture within one GOP.
- `shared_stream_with_bframes_decodes_on_link` (validation test): if it fails,
  gate Link sharing on `bframes == 0`.
- Existing `link_e2e` suite still passes, including
  `externally_fed_link_stops_while_its_encoder_still_runs` and
  `static_scene_repeats_and_late_joiners_get_the_picture`.

**Exit criteria:** Link wire v4 is unchanged; a Link with any non-matching
setting still gets its own encoder; a Link never downgrades its quality to share.

### Stage 4 — Wire the existing reconfigure into the engine (M)

**Ship:** the NVENC half already exists (`Config::reconfigure_plan`,
`GpuEncoder::reconfigure`, `EncoderOptions`, `Priority`, `SplitEncode`, the
hardware tests). Ship the engine half: call `reconfigure()` from
`apply_settings` instead of waiting for the next start, swap the `GpuEncoder`
behind the same hub on `NeedsReinit`, pass `EncoderOptions` explicitly, expose
`Stats.reconfigures`/`GpuEncoder.priority`/`GpuEncoder.split` in status, and
keep the FFmpeg fallback. No new NVENC API work is needed for bitrate/rate
control.

**Tests / evidence:**

- `Config::reconfigure_plan` unit tests (already partly covered):
  - bitrate/VBV, RC mode, AQ, multipass, look-ahead/B-frame depth within the
    allocated pool → `InPlace`;
  - deeper look-ahead/B-frames, preset, codec, size, fps, GOP, B-frame refs →
    `NeedsReinit`.
- The existing GPU test `reconfigure_bitrate_mid_stream` (`encoder.rs`) does the
  right thing; extend it to assert `Stats.reconfigures == 1`, the same session
  (no new `GpuEncoder` generation), a forced IDR, and a clean decode across the
  change.
- Engine test `bitrate_change_keeps_the_session`: start a stream, apply 6 → 8
  Mbit/s, assert the encoder object/session count does not change, the output
  bitrate rises, and the stream does not reconnect.
- Engine test `preset_change_replaces_the_session`: the plan returns
  `NeedsReinit`; assert a new encoder/session, a new IDR, and that the output
  continues (or restarts cleanly).
- `reconfigure_failure_falls_back`: inject a failing `nvEncReconfigureEncoder`
  (test hook) or an unsupported dynamic-RC cap; assert `NeedsReinit` and a
  full reinit/FFmpeg fallback rather than a dead output.
- Quality: `stream_settings.rs` encodes the same source with a single sink and
  with a hub + two sinks; assert identical packet count, sizes and hashes, and
  compare VMAF/PSNR of the shared run to the standalone run (expect identical
  video, not just similar).
- Session limit: set a test-only cap (for example
  `FERROUS_NVENC_MAX_SESSIONS=1`), start two different outputs; assert one uses
  the GPU, the other falls back to FFmpeg, and the engine reports which. With
  sharing enabled, identical outputs should collapse before the cap is reached.

**Exit criteria:** bitrate changes apply without a reconnect; structural changes
are clearly reported as a restart; no output is left waiting on a dead encoder.

---

## 6. Risks and mitigations

1. **Muxer independence.** Never share an `EsMux` or TS bytes between sinks.
   Each sink has its own continuity counters, PAT/PMT/PCR and keyframe state.
   Sharing only compressed access units avoids this entirely. Test: two muxers,
   same packets, different containers.
2. **Keyframe alignment.** Replay segments only work when the encoder GOP
   divides the segment length (`(segment_secs × fps) % keyint_frames == 0`). If
   it does not, do not share (or use a shorter recording GOP). Link late joins
   need a short GOP; do not share a 10 s-GOP encoder with a Link.
3. **PTS offsets.** A late subscriber must get a per-sink base; a session swap
   must not reset the encoder's timestamps (emit absolute PTS/DTS and let the
   hub rebase). `save_replay` assumes continuous timestamps across segments; a
   stall that skips a GOP creates a visible gap, which is why file sinks fail
   rather than skip.
4. **One sink stalling all.** The hub must never block. Use `try_send`,
   per-sink queues, drop-to-keyframe for live, fail-only-that-sink for files.
   The Link sink's current `send_timeout(500 ms)` must become non-blocking before
   it is attached to a shared encoder.
5. **Session reconfiguration limits.** NVENC supports dynamic bitrate/RC on most
   drivers, but not all changes are safe or supported. Preset/codec/resolution/
   B-frames/look-ahead/multipass need a new session and pipeline resources. A
   failed reconfigure must fall back to a reinit or FFmpeg, never leave the
   outputs without a producer.
6. **Link wire v4.** Sharing does not require a wire change: the Link keeps its
   own `EsMux`/`StreamPump`. But sharing a B-frame encoder with the Link, or
   sending a longer GOP, changes what the receiver sees. Validate with a real
   receiver; if in doubt, require `bframes == 0` and GOP ≤ 2 s for Link sharing.
   A future NAL-framed Link (instead of TS + re-scan) would be a new protocol
   version, not part of this work.
7. **Quality semantics.** Exact-key sharing is byte-preserving. Replay adopting
   the recording config is a deliberate change to the replay's encoding (usually
   better quality and larger files). Do not claim "quality unchanged" for that
   case; expose it as a choice and test the recording sink's bytes are unchanged.
8. **Failure attribution.** If the encoder dies, dropping the `PacketSink`
   silently lets FFmpeg finish a truncated file and report success. Call
   `on_fail` for every subscriber so the engine shows "GPU encoder stopped:
   <reason>", not "FFmpeg exited".
9. **Lifetime and tags.** A Link and an output can share an entry. Retention
   must remove subscriptions, not whole encoders, and must keep the entry while
   any output subscriber remains. A stale tag must not kill a stream.
10. **Start-up ordering and audio.** Joining a running encoder can leave FFmpeg
    waiting for video while its audio inputs connect. The hub's GOP cache makes
    a replay subscriber start immediately; a live Link waits for the next
    keyframe. Do not force an IDR by default, because it changes every existing
    consumer's stream.
11. **Memory.** Sharing saves memory, but the hub's GOP cache costs one GOP per
    shared encoder (roughly bitrate × GOP seconds; e.g. 6 Mbit/s × 2 s ≈ 1.5 MB,
    40 Mbit/s × 2 s ≈ 10 MB). Cap it by bytes and disable it for very long GOPs.
12. **Multi-engine GPUs.** Collapsing different work into one session can reduce
    parallelism. Only share identical work; measure `NUM_ENCODER_ENGINES` and
    split-encode before changing defaults.

---

## 7. File-by-file work list

`S` ≈ under ~100 lines / one file; `M` ≈ contained feature + tests; `L` ≈
cross-crate wiring and lifecycle work.

| File | Change | Size | Stage / depends on |
|---|---|---|---|
| `crates/ferrous-nvenc/src/hub.rs` **(new)** | `OwnedPacket`, `Hub`, `Subscriber`, GOP cache, keyframe gate, PTS rebase, pause/resume, `fail_all`; unit tests | M | 1; none |
| `crates/ferrous-nvenc/src/lib.rs` | **Already present:** `EncoderOptions` (4 slots default), `Reconfigured`/`ReconfigurePlan`, `Priority`, `SplitEncode`, `Stats.reconfigures`. **Still needed:** `pub mod hub`; `Config: Eq` + `canonical()`; live-session counter; export `OwnedSink`/`FailHook` | S | 1; none |
| `crates/ferrous-nvenc/src/encoder.rs` | **Already present:** reconfigure, worker priority, split choice, 4 default slots. **Still needed:** use the canonical config; absolute PTS/DTS contract (the worker still subtracts `first_pts`); hub sink; session counter; optional `force_keyframe` | M | 1; hub. Stage 4 wires reconfigure |
| `crates/ferrous-render/src/gpu.rs` | `EncoderEntry { config, enc, slots, hub }`; `add_or_subscribe`; `Owner`; tag-aware `retain_encoders`; prune empty hubs; fail subscribers on encoder death | M | 2; nvenc hub |
| `crates/ferrous-render/src/lib.rs` | Pass-through `add_gpu_encoder_tagged` → `add_or_subscribe`; expose `gpu_encoder_count` | S | 2; gpu.rs |
| `crates/ferrous-output/src/lib.rs` | `PacketSink::try_send`/`Offer`/`is_closed`; `EncodedFrame.data: Arc<[u8]>`; `Output` stop hooks; tests | M | 2; none (but `es_mux` uses the deref) |
| `crates/ferrous-output/src/es_mux.rs` | Accept `Arc<[u8]>` (usually no code change), keep the byte-for-byte tests | S | 2; output |
| `crates/ferrous-output/src/encoder_sink.rs` **(new, optional)** | The `Waiting`/`Ready`/`Cancelled` adapter, back-pressure policy, `on_fail`; keeps engine code smaller | S/M | 2; output |
| `crates/ferrous-engine/src/lib.rs` | Canonical `EncoderRequest`; `start_zero_copy` subscribe/join; replay config adoption; Link owner/pause; `gpu_encoder_count`; failure messages; pass `EncoderOptions`; call the existing `GpuEncoder::reconfigure` from `apply_settings` | L | 2 (replay/dedupe), 3 (Link), 4 (reconfig) |
| `crates/ferrous-engine/src/encoders.rs` **(new, optional)** | `EncoderKey` helpers, `ReconfigurePlan`, replay/GOP alignment predicates; unit tests | M | 2/4; nvenc Config |
| `crates/ferrous-link/src/sender.rs` | Non-blocking external-stream send; pause/resume hooks; keep wire v4 unchanged | S/M | 3; engine owner |
| `crates/ferrous-link/src/ts.rs` | Verify keyframe classification with B-frames (test only unless a bug is found) | S | 3; sender |
| `crates/ferrous-core/src/settings.rs` | Optional `share_encoders` / `reuse_local_encoder`; validation for replay GOP alignment | S | 2/3; none |
| `crates/ferrous-engine/tests/record_e2e.rs` | Replay attach, independent stop, identical destinations, two-muxer bytes, reconfig e2e | M | 2/4; engine |
| `crates/ferrous-link/tests/link_e2e.rs` | Shared external stream, late join, pause/resume, B-frame validation | M | 3; link |
| `crates/ferrous-engine/tests/link_share_e2e.rs` **(new)** | End-to-end Link reuse and session count with a real engine | M | 3; engine/link |
| `crates/ferrous-nvenc/tests/stream_settings.rs` | Shared vs standalone quality case; session count/limits | S/M | 1/4; hub |
| `docs/archive/ENCODER-SHARING.md` | This document | S | — |

Dependency order: `hub` → `add_or_subscribe` → engine request/replay → Link →
reconfigure. The reconfigure work can proceed in parallel after stage 2 because
it only needs the canonical `Config` diff and the hub swap, not the Link work.

---

## 8. What is easy, what is large, what is not worth doing

**Easy (days):**

- Fan-out the compressed packets to N sinks. The packet is already immutable for
  the duration of a sink call; the hub is a `Vec` and an `Arc`.
- Deduplicate identical `Config`s. The config is already a value type; add `Eq`,
  canonicalise, scan the compositor's short list.
- Replay attaching to a recording, if the user accepts the recording's encoding
  settings. The only real policy is GOP alignment; the rest is config copying.
- Non-blocking `PacketSink::try_send` and per-sink drop-to-keyframe.
- The byte-identical proof: one real encoder, two collectors, compare hashes.

**Large (weeks, cross-crate):**

- Wiring the compositor, engine, output and Link lifecycle changes without
  regressing stream reconnect, replay segment saving or Link late joins.
- Session lifecycle: `nvEncReconfigureEncoder` capability handling, full-reinit
  swap behind a live hub, timestamps continuous across the swap, fallback on
  failure.
- Link reuse: validating B-frames and long GOPs on the receiver path; keeping
  the Link's quality promise; pause/resume without leaking sessions.
- Any sharing across different settings. That is not planned, because it means
  either changing quality for one consumer or decoding/re-encoding, which is
  exactly what this design avoids.

**Not worth doing / wrong:**

- Sharing the program and vertical pictures because their sizes match.
- Sharing a 6 Mbit/s stream with a 40 Mbit/s Link.
- Dropping every other frame for a lower-fps consumer (breaks P-frames).
- Forcing an IDR on every subscribe by default (changes every existing stream's
  bytes and bitrate).
- Re-encoding one encoder's output to feed a second bitrate/resolution.

---

## Appendix A — Why the savings are real

At 1080p, one encoder's shared resources are roughly:

- 4 × BGRA 1920×1080 ≈ 4 × 7.9 MiB = 31.6 MiB (three was the old default);
- NV12 1920×1080 ≈ 2.97 MiB each; pool 6 (no look-ahead, 2 B-frames) ≈ 17.8 MiB,
  or pool 26 (look-ahead 20 + 2 B-frames) ≈ 77 MiB;
- driver-sized bitstream buffers for each pool entry;
- one D3D11 device/context and one video processor.

At 1440p the BGRA slots are ≈ 56 MiB and an NV12 picture is ≈ 5.3 MiB; a
recording encoder's 26-entry pool is ≈ 137 MiB. Sharing the recording encoder
with replay saves the replay's own slots, pool and bitstream buffers, and (more
importantly) one NVENC session and one video-processor pass per frame. The exact
numbers are estimates; the order of magnitude is why two or three 1440p encoders
are measurable.

The render thread also wins: `feed_encoders` copies the canvas once per encoder
(`gpu.rs:629`). Two identical encoders are two copies and two VP passes; one
shared encoder is one.

## Appendix B — What must stay per consumer

- `EsMux` instance (TS continuity/PCR, IVF header).
- FFmpeg process (container, audio, network) and its queue.
- `OutputStats` and the output's start/stop lifecycle.
- Keyframe gate, PTS base, pause state.
- Link `StreamPump`, sender queue and join message state.

That list is the contract: share the compressed frame, never the muxing state.

## Appendix C — References

- `crates/ferrous-engine/src/lib.rs`: `zero_copy_config` (648), `EncoderRequest`
  (628), `start_zero_copy` (728), request handling (2306), Link plan (3604),
  Link sink (3658), replay (1595), record start (1348), extras (1418).
- `crates/ferrous-render/src/gpu.rs`: `add_encoder_tagged` (454),
  `encoders_tick` (527), `retain_encoders` (592), `feed_encoders` (629).
- `crates/ferrous-nvenc/src/encoder.rs`: `GpuEncoder::new` (131),
  `begin`/`tick` (448/481), repeat (1245), encode (1308), collect/PTS (1355),
  reconfigure (391/745).
- `crates/ferrous-nvenc/src/lib.rs`: `Config` (90), `Rate` (78),
  `EncoderOptions` (238), `DEFAULT_SLOTS` (274), `Packet` (307).
- `crates/ferrous-output/src/lib.rs`: `EncodedFrame`/`PacketSink` (548/557),
  `start_encoded` (614), `build_args_for` (305), replay segment args (446),
  `save_replay` (1029).
- `crates/ferrous-link/src/sender.rs`: external stream channel (683),
  `StreamPump` (218), `stream_input` (1088), drop (1133).
- `docs/archive/OBS-RENDERING.md` §9–10 is the closest existing topology audit.
  `docs/STREAM-PATH.md` does not exist in this tree.
