# Audio path audit: allocations and locks in the real-time path

**Scope:** `crates/ferrous-audio` (mixer, device streams, meters, soundboard, filters, loudness),
the app's mixer wiring (`app/src/mixer.rs`, `app/src/app/mixer_dock.rs`, the Stats dock's meter
reads), and the Link receive-side audio path (`crates/ferrous-link/src/receiver.rs`, read only — a
lane is in that file).

**Date:** 2026-12-08. **Audit plus five fixes.** F1/F2 (capture callback), F3 (monitor queue), F4
(error-callback logging) and F5 (mix-thread allocations) were fixed in
`crates/ferrous-audio/src/lib.rs`; F6–F10 remain findings. The fixes are verified by
`cargo check -p ferrous-audio`, `cargo test -p ferrous-audio` (81 lib passed plus the integration
tests, including `handle_cycles` at +0.000 handles/cycle), clippy `--tests` and rustfmt.

**Not run:** no app launch, no real audio device session, no release build. The callback code was
read; the allocation claims were measured with a counting allocator on the same functions the
callbacks call, and with the existing counters. The device callback itself cannot be driven in a
unit test without a sound card, so its lock/allocation claims are from the code path it executes.

---

## 0. Verdict: can the audio callback be proved allocation-free and lock-free?

**Both device callbacks are now lock-free and allocation-free by construction, and the stream error
callbacks no longer log on the stream thread. The 10 ms mix thread allocates nothing per tick in
steady state and takes one fewer lock (F5).**

| callback | lock-free? | allocation-free? |
|---|---|---|
| Capture (input) — `typed`, `lib.rs` | **Yes.** `SampleRing::push` touches only atomics; no mutex. | **Yes.** A fixed `Vec<AtomicU32>` of `CAPTURE_RING_SAMPLES` (1 s = 96,000 samples = 384 kB) is allocated when the channel is created; the callback's scratch is bounded and processed in 4,096-frame slices. Overflow drops the newest samples and counts them. |
| Monitor (output) — `open_monitor`, `lib.rs` | **Yes.** `rx.try_recv()` on a crossbeam channel; no mutex. | **Yes, by bound.** The queue is trimmed after every chunk, so a 50-chunk burst stays ≤ 9,600 + 960 samples, inside its 19,200 capacity. |
| Stream error callbacks — `lib.rs` | n/a | **Yes.** The callback only sets a flag and increments an `AtomicU64`; the device thread's 50 ms tick logs once per failure episode with the suppressed count (F4). |

The 10 ms mix thread (`mix_loop`, `lib.rs`) is not a device callback, but it is the producer for
every output with a 10 ms deadline. **It now allocates 0 per tick in steady state** (measured 0/100
with three tracks, the limiter engaged and a subscriber keeping up): the channel snapshot is
refilled in place (`channels_into`) and a held chunk is parked while the tick mixes into the track's
spare buffer (`acquire_chunk`), so `Arc::make_mut` no longer copies. It takes `channels`,
`subscribers`, `monitor`, `delay` and `filters` locks every tick, but only the channel snapshot lock
was reducible (the old `retain` + `channels()` pair is now one lock); the rest protect state a
writer mutates and are uncontended in steady state (§F5).

What **is** proved: the capture ring's steady state allocates **0**, the mix tick allocates **0** in
steady state and **0** while a chunk is held, the monitor queue cannot grow, and the
meter/loudness/soundboard paths are event- or pool-driven (§4). F1–F5 are fixed; F6–F10 remain.

---

## 1. The callback inventory

### 1.1 Device callbacks (hard real-time)

| operation | where | allocation? | lock? | cost |
|---|---|---|---|---|
| Capture: map device channels to stereo | `typed`, `lib.rs` | `stereo.push` into a pre-reserved `Vec`; the callback processes 4,096-frame slices, so it cannot grow | no | 2 `to_sample` + 2 pushes per frame |
| Capture: resample to 48 kHz | `typed`, `resample.rs:22-51` | `resampled` is reserved for the worst-case ratio of one slice | no | linear interpolation, 2 mul/frame; passthrough is a memcpy |
| Capture: enqueue for the mixer | `SampleRing::push`, `lib.rs` | **no**: fixed ring, 96,000 samples (384 kB) allocated once | **no**: atomics only | one relaxed atomic store per sample; overflow drops the newest samples, counted |
| Monitor: drain queued chunks | `open_monitor`, `lib.rs` | no (trimmed after every chunk) | no (`try_recv`) | per chunk: resample into `tmp`, copy into `queue`, trim |
| Monitor: trim to 100 ms | `trim_monitor_queue`, `lib.rs` | no | no | `pop_front` until ≤ 9,600 samples |
| Monitor: write the device block | `open_monitor`, `lib.rs` | no | no | 2 `pop_front` + channel map per frame |
| Error callbacks | `lib.rs` | **no**: sets a flag and bumps an `AtomicU64` (F4) | no | two atomics per report; the device thread logs once per episode |

### 1.2 The 10 ms mix thread (soft real-time)

| operation | where | allocation? | lock? | cost |
|---|---|---|---|---|
| Drop dead channels + channel snapshot | `channels_into`, `lib.rs` | **no**: the reusable buffer is cleared and refilled; only `Arc` refcounts (F5) | `channels` mutex (one, was two) | per tick |
| Subscriber set | `mix_once`, `lib.rs` | no | `subscribers` mutex ×2 | per tick |
| Monitor sender | `mix_once`, `lib.rs` | no | `monitor` mutex ×2 | per tick |
| Mix one tick | `MixPass::tick`, `lib.rs` | **no**: a held chunk is parked and the tick writes into the track's spare buffer (`acquire_chunk`), so `Arc::make_mut` never copies (measured 0/100; 0 with a held chunk) | per-channel `delay` and `filters` mutexes | per sample: gain, peak, balance, track sends |
| Channel meter tap | `ch.levels.feed`, `lib.rs:2004` → `:240-256` | no | no | per sample: abs/max + square/sum |
| Master meter tap | `lib.rs:2120` | no | no | per sample |
| Loudness tap | `lib.rs:2126-2136` → `loudness.rs:308-330` | no (pool of `QUEUE` recycled buffers; drops when full) | no | one `try_recv`/`try_send` per track per tick |
| Deliver to an output | `deliver`, `lib.rs:1766`, called at `:1863` | no (`Arc` clone) | no | `try_send` per subscriber |
| Damage report | `lib.rs:1890` | `format!` + log | logger lock | rate-limited to 10 s |

### 1.3 The rest of the path

| path | per-chunk work | allocation / lock |
|---|---|---|
| Soundboard | one 10 ms thread: `mix.fill(0)`, mix every voice, `channel.push(&mix)` (`soundboard.rs:220-222`) | buffers allocated once (`:196`); `channel.push` is the same lock-free ring (drop-newest on overflow, counted); the `playing` list is only rebuilt when the audible set changes (`:225-233`, deliberately skipped on the idle path); while ducking, `mixer.channel(id)` locks the channel list and clones an `Arc` per ducked channel per tick (`:241-245`) |
| Filters (`filters.rs`) | per chunk: gain/compressor/gate loops are in place; RNNoise `inl`/`inr`/`out` `push` + `drain` (`:169-192`); VST3/plugin `process(buf)` (`:151-159`) | RNNoise Vecs retain capacity after the first chunk (0 steady-state allocs, O(n) drains); VST3/plugin is external and may allocate; all of it runs on the mix thread under `filters.lock()` |
| Loudness analysis | `analysis_loop`, `loudness.rs:396-432` | pooled buffers; no alloc per chunk |
| Link audio receive | `AudioDelay::push`, `receiver.rs:2157-2163`: i16→f32 map + `Vec<f32>` per message | **one `Vec` per 10 ms chunk** on the receive thread |
| Link audio release | `run_audio`, `receiver.rs:2315-2394`: `due_now: Vec<AudioChunk>` (`:2329`) and `out: Vec<f32>` (`:2364`) per release | **two allocations per release**, ~100/s |
| Link jitter/hold | `receiver.rs:2186-2200`, `:2022-2044` | p95 sorts a 256-entry stack array once a second under the queue lock; no per-chunk sort |
| Link trim | `trim_batch`, `receiver.rs:2421-2442` | `due.remove(0)` shifts the small due list; no alloc |

---

## 2. Ranked findings

**S1** = an audible dropout or a real-time violation on a common path · **S2** = measurable CPU/heap
churn or a latent glitch · **S3** = diagnosis/cost · **S4** = polish.

### F1 — the capture callback took a mutex (S1, lock) — **fixed**

**Before.** The capture stream's data callback ended in `push_capped`, which did `buf.lock()` on the
channel's `Arc<Mutex<VecDeque<f32>>>`. The same mutex was taken by the mix thread's `drain` for a
960-sample copy and by the UI's `AudioChannel::buffered_ms` for a length read.

**Cost.** The callback blocked whenever the mix thread or the UI held the lock, and Windows gives
user-mode mutexes no priority inheritance. A UI thread preempted inside `buffered_ms` — a short read,
but preemptible at any instruction — stalled the audio callback until the scheduler returned to it;
the device block was late or lost. It was the only hard-RT lock in the path.

**Fixed.** The callback is the sole producer and the mix thread the sole consumer, so the mutex is
gone: `SampleRing` is a single-producer/single-consumer ring of `AtomicU32` slots with `AtomicUsize`
head/tail and Acquire/Release on the indices. `push` writes the slots Relaxed and publishes `tail`
with Release; `drain` reads `tail` with Acquire, reads the slots, and publishes `head` with Release;
`buffered_ms` reads the indices without a lock. No `unsafe` is needed: each slot is an independent
atomic, so the per-sample accesses are relaxed and the index ordering carries the happens-before
(on x86-64/ARM64 a relaxed u32 atomic is a plain load/store, not a fence).

**Verified.** `cargo check -p ferrous-audio` and the ring tests in §3 pass. A real device session is
still owed (the callback itself needs a sound card).

### F2 — the capture callback could reallocate (S1, allocation) — **fixed**

**Before.** `push_capped`'s `q.extend(samples.iter().copied())` grew the `VecDeque` when the callback
drained a backlog larger than the current capacity. Measured: a 10 ms block took the queue from 0 to
960 samples of capacity; one 1 s backlog took it from **960 to 96,960 samples** (§3), i.e. a
reallocation inside the callback. The mixer's `drain` normally kept the queue shallow, so this fired
after a mixer stall or a device burst — exactly when the system was already under load.

**Cost.** One 384 kB allocation + copy in the callback on the worst tick; the allocator lock could
block behind the mix thread's own 100 allocations/s (F5), making the callback's stall longer.

**Fixed.** The ring is a fixed `Vec<AtomicU32>` of `CAPTURE_RING_SAMPLES` = **96,000 samples
(1 s, 384 kB)** allocated when the channel is created; `push` never grows. The callback's scratch
(`stereo`/`resampled`) is bounded too: a device block is processed in 4,096-frame slices, so neither
Vec can grow. **Overflow drops the newest samples**: the writer cannot move the reader-owned head
without a second writer; the reader trims to its 60 ms hold every tick, so after a full ring the
stale head is discarded within one tick and live audio resumes within two (≤ 20 ms). The dropped
samples are counted in `SampleRing::dropped` and exposed as `AudioChannel::dropped_samples()`; the
old code dropped them silently.

**Verified.** `the_capture_ring_drops_the_newest_and_counts_it_without_growing`,
`the_capture_ring_trims_to_the_mixers_hold_and_counts_it` and
`the_capture_ring_never_allocates_in_the_callback` pass.

### F3 — the monitor output callback could reallocate (S1/S2, allocation) — **fixed**

**Before.** `open_monitor` sized `queue` to `(48_000/10)*2*2 = 19,200` samples and capped it at
9,600, but drained **every** queued chunk before trimming. The producer side is a 50-chunk bounded
channel, so a delayed callback could extend the queue to 50 × 960 = 48,000 samples, past 19,200.

**Cost.** A reallocation + copy in the output callback after a stall. It was lock-free, so this was
the only hard-RT allocation on the output side.

**Fixed.** `trim_monitor_queue` runs after every chunk inside the drain loop, so the queue is at most
`cap + one chunk` (9,600 + 960) at any extend, well inside its 19,200 capacity; the queue never
reallocates. The audio is the same: the excess was already discarded by the trim.

**Verified.** `the_monitor_queue_never_grows_across_a_burst` passes (capacity unchanged over 50
chunks). The closure itself needs a device; the helper is the same code.

### F4 — the error callbacks logged on the stream thread (S2, allocation + lock) — **fixed**

**Before.** Both error callbacks called `log::warn!` and set a flag. cpal calls the error callback
from the stream's own thread; formatting, allocation and the logger's lock there are not RT-safe,
and a device error is exactly when the system is unhealthy. A persistent stream error logged per
buffer (50-100 lines/s, 2.6 MB in one session).

**Fixed.** The callback only stores `true` in `StreamHealth::failed` and bumps
`StreamHealth::errors` (an `AtomicU64`). The device thread's existing 50 ms tick calls
`take_stream_error`, which returns the count once per failure episode; it logs one line with the
number of reports the callback suppressed. The flag was already the fast path; the log moved to the
thread that owns the streams.

**Verified.** `a_stream_error_is_logged_once_per_state_change_with_a_suppression_count` passes: five
callback reports produce `Some(5)`, further reports are suppressed, and a later failure is a new
episode. The callback closures contain no `log::` call.

### F5 — the 10 ms mix thread allocated and locked every tick (S2) — **fixed**

**Before.** Each tick called `Mixer::channels()`, which cloned the channel `Vec` — measured **100
allocations over 100 ticks**. `MixPass::tick` then copied a track buffer whenever a subscriber still
held the previous chunk: `Arc::make_mut` allocated a new Arc box **and** cloned the 960-sample
buffer, **2 allocations per held track per tick** (measured). Locks per tick: `channels` (twice,
including the retain), `subscribers` (twice), `monitor` (twice), and per channel `delay` and
`filters`.

**Why a playing track needed a unique `Arc`.** `deliver` sends `pass.chunks[track].clone()` to every
subscriber; the output's queue holds that `Arc` while it plays. The next tick's `Arc::make_mut`
therefore saw a strong count > 1 and copied the buffer rather than mutating audio that was still
being played. That is the deliberate copy-on-write safety net, but in the normal case it is pure
copy.

**Fixed.**

* **Channel snapshot:** `Mixer::channels_into(&mut out)` locks once, drops dead source channels and
  refills a buffer owned by the mix thread (`out.clear(); out.extend(...)`), so the snapshot is
  grow-only and does not allocate. It merges the old `retain` + `channels()` pair into one lock.
* **Held track:** `MixPass` keeps two buffers per track (`chunks[t]`, `spares[t]`). `acquire_chunk`
  reuses `chunks[t]` when it is unique; otherwise it swaps in the spare; if both are in flight (a
  consumer more than one tick behind) it allocates a fresh pre-sized buffer and drops its reference
  to the older one (the subscriber keeps it until it is done). The tick writes into the acquired
  buffer; the inner `Arc::make_mut` calls are then no-ops. The monitor uses the same
  `monitor`/`monitor_spare` pair.
* **Locks:** the per-tick `channels` lock is now one instead of two. The remaining locks are not
  removed: `channels` protects the list a UI writer mutates; `subscribers` protects the subscriber
  list `subscribe_track`/`unsubscribe` mutate; `monitor` protects the sender the device thread
  swaps; `delay`/`filters` protect state the mix thread processes and the UI edits. All are
  uncontended in steady state (only the mix thread takes them per tick) and short. `subscribers` and
  `monitor` could each be reduced to one lock per tick by holding the guard across the mix, or
  replaced with an `AtomicU32`/`AtomicBool`; that would lengthen the critical section for a rare
  writer, so it is reported rather than done.

**Measured after.** `a_mix_tick_allocates_nothing_in_steady_state`: **0 allocations / 100 ticks**
with three tracks, the limiter engaged and a subscriber keeping up (was 100).
`a_held_chunk_does_not_copy_the_mix_buffer`: **0** with a held chunk (was 2). Lock acquisitions:
`channels` 1 (was 2), `subscribers` 2, `monitor` 2, per channel `delay` + `filters` — **5 + 2N** per
tick (was 6 + 2N).

**Verified.** `cargo test -p ferrous-audio --lib` (81 passed), clippy `--tests`, fmt.

### F6 — the Link audio path allocates per chunk and per release (S2)

**Today.** `AudioDelay::push` builds a `Vec<f32>` per received AUDIO message
(`receiver.rs:2157-2163`); the release thread allocates `due_now` and `out` every time it plays a
batch (`:2329`, `:2364`), and `trim_batch` uses `Vec::remove(0)` (`:2436`).

**Cost.** ~100 sample `Vec`s/s (3.84 kB each) plus an `out` of up to 60 ms (23 kB) per release —
a few MB/s of transient allocation on the receive/release threads. Not the device callback, but it
is the producer feeding the mixer channel's mutex (F1), so a slow allocator lengthens that hold.

**Fix.** Pool the chunk sample buffers (the queue owns them; recycle on pop) and keep `out`/`due_now`
as reused scratch. `trim_batch` can advance a start index instead of removing from the front.

**Prove.** The same counting-allocator pattern in `ferrous-link` around `push`/`run_audio`; not
changed here (the receiver lane owns the file).

### F7 — meter work is unconditional, and the meter wake allocates (S3)

**Today.** `MixPass::tick` feeds the channel and master meter taps on **every** tick
(`lib.rs:2004`, `:2120`) whether or not a mixer dock is open: two passes over every sample (peak and
RMS) at 100 Hz. The app's meter wake thread polls every 40 ms (`mixer.rs:247`); when the dock is
open it calls `mixer.channels()` every poll (`mixer.rs:300`), i.e. 25 `Vec` allocations/s even when
the meters are settled. The dock's draw calls `channels()` and `ch.id.clone()` per strip per frame
(`mixer_dock.rs:81-83`).

**Cost.** ~5 channels × 96,000 samples/s × (peak + RMS) ≈ 1 M sample-operations/s — under 1 % of a
core, but it is per-sample work that could be skipped when no meter is visible. The wake's 25
allocations/s are small; the edge gate means they do **not** come with repaints.

**Verified, and left alone:** the wake is edge-triggered (only when a bar moved ≥ 0.5 dB), `Off`
outside the dock, and a settled meter arms no timer (`mixer.rs:253-335`, `mixer_dock.rs:91-110`). It
does not request repaints when nothing changed. The remaining item is the per-sample tap: a
`meters_watched` atomic (set while the dock is open) would let `tick` skip both feeds. That is a
product trade (a meter opened later has no history), not a bug.

**Fix (optional).** Gate the two `feed` calls on a watcher flag; reuse the channel snapshot in
`MeterWake`.

### F8 — device enumeration is polled, not evented (S3)

**Today.** The device thread wakes every 50 ms for commands and stream errors (`lib.rs:1551`), and
re-enumerates the OS once a second (`DEVICE_POLL`, `lib.rs:550`, at `:1639-1642`): both input and
output lists, each `device_label` allocating a `String` per device (`:2186-2190`, `:2449-2466`). A
named-device switch re-enumerates and builds a label `String` per device until it finds the target
(`open_desktop`/`open_mic`, `:2213-2216`, `:2232-2235`).

**Cost.** Two COM enumerations + label strings per second on the device thread (the comment says "a
few ms"), and a full enumeration + stream build per switch (tens of ms; the new stream is opened
before the old one is dropped, so audio does not go silent). It never touches the callback thread.

**Fix.** Cache labels by LUID and use `IMMNotificationClient` (WASAPI) instead of the 1 s poll; a
switch would then only open the one device. The 50 ms error tick and the bounded reopen schedule
(2 immediate, 250 ms, 1 s, 5 s, give up after 5 attempts — `reopen_delay`) are already right.

### F9 — filters run on the mix thread and may allocate (S3/S4)

**Today.** The RNNoise filter pushes into `inl`/`inr`/`out` and drains them per chunk
(`filters.rs:169-192`); the VST3 and plugin paths call into external code (`:151-159`). All of it
runs inside `ch.filters.lock().process(...)` on the mix thread.

**Cost.** RNNoise retains its Vec capacity after the first chunk (0 steady-state allocations, O(n)
drains); a VST3/plugin that allocates in `process` pays for it on the 10 ms deadline. The lock is
per channel per tick.

**Fix.** Document the plugin RT contract; keep the RNNoise buffers (already done) and replace the
`drain(..n)` shifts with read indices. Not a callback issue.

### F10 — buffer sizes: one deliberate 2 s queue, two accidental oversizes (S4)

| buffer | size | latency / cost | verdict |
|---|---|---|---|
| Mixer tick | 480 frames | 10 ms | necessary |
| Per-channel queue cap (`max_queue = n*6`) | 5,760 samples | 60 ms (the mixer's own hold) | necessary |
| Output subscriber queue | 200 chunks | ~2 s before an output loses audio | deliberate (a stalled writer must not lose the file's clock; `aresample=async=1` fills the gap) |
| Monitor queue | cap 9,600 / capacity 19,200 samples | 100 ms cap, 200 ms capacity | **capacity too small for the 50-chunk producer** (F3) |
| Capture queue | cap 96,000 samples | 1 s of stall absorption, 384 kB/channel | deliberate cap; **grows from 960 in the callback** (F2) |
| `stereo`/`resampled`/`tmp` | 16,384 samples | one-time 64 kB each, ~170 ms of headroom | oversized for a 10 ms block but allocated once; harmless |
| Link audio queue | 400 ms / 64,000 samples | 0.4 s; batch cut at 60 ms | deliberate (L6) |
| Link jitter hold | ≤ 50 ms (`AUDIO_HOLD_MAX_US`) | adds to the A/V offset only when arrival jitter is high | necessary |
| cpal device buffer | device default (not fixed) | WASAPI shared ≈ 10 ms | left to the OS deliberately (a fixed size would fight the driver) |

---

## 3. Measurements

### 3.1 The counting allocator (test-only)

Added `#[cfg(test)] mod alloc_audit` in `crates/ferrous-audio/src/lib.rs`. The allocator forwards to
`System`; counting is a **thread-local** cell (parallel tests cannot enable or disable each other's
measurement) and is off outside the measured closure. It exists only in the crate's unit-test binary:
`#[global_allocator]` is under `#[cfg(test)]`, so no normal build or dependent gets it.

| test | result |
|---|---|
| `a_mix_tick_allocates_nothing_in_steady_state` | **0 allocations / 100 ticks** with three tracks, the limiter engaged and a subscriber keeping up (was 100; F5 fixed) |
| `a_held_chunk_does_not_copy_the_mix_buffer` | **0** with no held chunk and **0** with one held (was 0 and 2; F5 fixed) |
| `a_control_change_takes_effect_on_the_next_tick` | a fader move from 1.0 to 0.5 halves the next chunk (the ping-pong buffers did not stale it) |
| `a_stream_error_is_logged_once_per_state_change_with_a_suppression_count` | five reports → one log with count 5; further reports suppressed; a new failure logs again (F4 fixed) |
| `the_capture_ring_never_allocates_in_the_callback` | **0** over 100 ring push/drain pairs (F1/F2 fixed) |
| `the_capture_ring_drops_the_newest_and_counts_it_without_growing` | full ring + one block: used stays 96,000; dropped = 960 (F2 fixed) |
| `the_capture_ring_trims_to_the_mixers_hold_and_counts_it` | 2 s offered: 96,000 overflow + 90,240 trim counted; the newest 60 ms kept, ramp order exact |
| `buffered_ms_reads_the_ring` | 10 ms after one chunk, read without a lock |
| `the_monitor_queue_never_grows_across_a_burst` | capacity unchanged over 50 chunks (F3 fixed) |

`cargo test -p ferrous-audio` → **81 lib passed, 2 ignored**, plus `handle_cycles` and `vst3_chain`.
`cargo check -p ferrous-audio`, `cargo clippy -p ferrous-audio --tests --no-deps -- -D warnings` and
`rustfmt --check` on `lib.rs` and `tests/handle_cycles.rs` are clean. `handle_cycles` reports
**+0.000 handles/cycle** (the MMCSS residual is closed; `AUDIT-HANDLES.md` §2.4).

### 3.2 Arithmetic from the code and counters

- Mix thread: 100 ticks/s × 480 frames × 2 channels = 96,000 samples/s per channel. The per-channel
  passes are gain+peak, the meter tap (peak + RMS), balance (only when non-zero), up to 6 track adds
  and the master pass: ~5-6 operations per sample per channel, i.e. a few M operations/s at 5
  channels — under 1 % of a core, but unconditional.
- The mix thread's heap: **0 per tick in steady state** (the snapshot and track buffers are reused;
  measured 0/100), plus the `format!` on a damage report (≤ 1/10 s). A consumer more than one tick
  behind allocates one pre-sized buffer per tick until it catches up (bounded by the 200-chunk
  subscriber queue), the same shape as the old copy but only while genuinely behind.
- Link audio: ~100 `Vec<f32>` allocations/s at 3.84 kB (receive), plus an `out` of up to 60 ms
  (23 kB) per release; ~2-3 MB/s of transient allocation.
- Device enumeration: 2 COM enumerations/s + one label `String` per device; a switch re-enumerates.
- Meter wake: 25 polls/s; one `Vec` clone per poll when the dock is open; **zero repaints** while
  settled (edge-triggered on ≥ 0.5 dB).

The existing audio counters used here: `audio_chunks_dropped`/`audio_samples_cut` (Link L6),
`audio_buffer_ms`, `audio_underruns`/`audio_silence_ms`, `audio_hold_ms`/`audio_jitter_ms`, the
mixer's `limiter_reduction`/`master_peak`/`Levels`, and the loudness tap's "chunks never analysed"
counter. No new production counter was added.

---

## 4. Necessary, verified (do not "optimise" these)

| thing | where | why it is right |
|---|---|---|
| Meter edge wake | `mixer.rs:253-335`, `mixer_dock.rs:91-110` | 25 Hz atomic sample; `request_repaint` only when a bar moved ≥ 0.5 dB; `Off` when the dock is closed or the window hidden; a settled meter arms no timer. It does **not** repaint when nothing changed. |
| Loudness tap | `loudness.rs:38-39`, `:308-330` | a pool of `QUEUE` recycled buffers; one `try_recv`/`try_send` per fed slot per tick; no allocation, no lock, no blocking call; drops (and counts) when the analysis thread is behind. |
| Soundboard idle path | `soundboard.rs:193-233` | one reused mix buffer; the `playing` list is rebuilt only when the audible set changes (the common idle tick does neither the allocation nor the lock); voices are bounded. |
| Mix buffers | `MixPass::new`, `lib.rs:1922-1933` | allocated once per mixer thread; `resize` + `fill` is one memset per track per tick; the limiter and meter taps are allocation-free. |
| Link underrun policy | `receiver.rs:2400-2417` | **silence, counted**: nothing is repeated (a repeated sample is a DC click) and nothing is stretched (a hold is a tone); the next chunk resumes on the same absolute clock and the gap is reported. |
| Link queue bounds | `receiver.rs:1968-1983` | 400 ms / 64,000 samples, oldest whole chunks dropped; a timestamp more than 400 ms in the future is dropped rather than parking the queue; the sink batch is cut at 60 ms so the mixer's 60 ms queue cannot silently discard it (L6). |
| Device reopen schedule | `reopen_delay` (`lib.rs:603-625`), watchdog `:1546-1692` | two immediate attempts, then 250 ms, 1 s, 5 s, give up after 5 - bounded by attempts, not wall time; a different target is tried at once; a 50 ms tick handles stream errors. |
| Device swap ordering | `lib.rs:2281-2286` | the new stream plays before the old is dropped, so a successful switch does not go silent; a failed one leaves the previous stream playing. |
| Capture steady state | measured §3 | 0 allocations over 100 push/drain pairs; no lock (F1/F2 fixed). |

---

## 5. What to fix first

1. **F1/F2 — fixed.** The capture callback's mutex and its growable queue are replaced by a
   lock-free SPSC ring; the input callback is lock-free and allocation-free.
2. **F3 — fixed.** The monitor queue is trimmed inside the drain loop, so it cannot grow.
3. **F4 — fixed.** The error callbacks only touch atomics; the device thread's 50 ms tick logs once
   per failure episode with the suppressed count.
4. **F5 — fixed.** The channel snapshot is reused and the track chunks are ping-ponged, so the 10 ms
   thread allocates 0 per tick in steady state and never copies a playing track.
5. **F6** — pool the Link audio chunk buffers and reuse `out`/`due_now` (receiver lane).
6. **F7/F8/F9/F10** — meter-tap gate, evented device enumeration, plugin RT contract, and the
   monitor queue capacity; product/diagnosis items, not dropouts.

F1–F5 are in `crates/ferrous-audio/src/lib.rs` and verified by `cargo test -p ferrous-audio`,
clippy `--tests` and fmt. `crates/ferrous-audio/tests/handle_cycles.rs` now reports
**+0.000 handles/cycle** after the MMCSS guard fix (`AUDIT-HANDLES.md` §2.4).
