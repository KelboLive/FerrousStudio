# AUDIT - the encode and output path (per frame, per packet, idle, replay, lifecycle)

Scope: `crates/ferrous-output` (the muxer host, the packet queue, stats, replay, join),
`crates/ferrous-nvenc` (the session, the bitstream ring, the shared conversion ring, the fan-out) and
the engine's output wiring (`crates/ferrous-engine/src/lib.rs`: the zero-copy sink, the drain, the
status snapshot). Read-only audit when it was written; four findings (O1, O2, O3, O5) have since been
fixed and verified (sections 9-12).

Numbers are labelled:

* **measured** - from a committed run on this box (RTX 4070 Ti SUPER): the `pipeline-budget` baselines
  (`tools/pipeline-budget-baseline.json`, scenes `encode` / `4k`), the `encode4k` / `encode-mixed` rows
  in `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md`, `docs/archive/ENC-PROBE.md`, the E5/E9 measurements and
  `docs/archive/wip/perf/GPU-STRESS.md`.
* **estimated** - arithmetic from the code path and a stated packet/picture size.

> Rebuild note (2026-12-09): this file was accidentally truncated by a bad PowerShell edit while
> recording O3 (it is untracked, so git could not restore it; the one shadow copy predates it). It has
> been reconstructed from the session record. The measured numbers and the four change records are the
> verified ones; wording may differ slightly from the first draft.

---

## 0. Ranked findings

| # | Finding | Severity | Class | Size | Status |
|---|---|---|---|---|---|
| **O1** | Foreign code ran while the bitstream was locked: `collect_one` called the sink *before* `nvEncUnlockBitstream`, so a sink that blocks or panics pinned a driver buffer. (The audit first blamed the output's 2 s send here; that send is on the drain thread and holds no NVENC lock - corrected.) | Med | no-increase | ~40 lines, 1 function | **FIXED and verified** (§9) |
| **O2** | Every packet was copied once more per attached output (`p.data.to_vec()` in the engine sink) although the fan-out hub already owns it (`Arc<OwnedPacket>`). | Med | no-increase | ~90 lines, 4 files | **FIXED and verified** (§11) |
| **O3** | `es_mux::ts` allocated a packet-sized `pes` per packet and 1-2 small `af` `Vec`s per frame, and copied the payload into `pes` first. | Low-Med | no-increase | ~60 lines | **FIXED and verified** (§12) |
| **O4** | An attached-but-idle/paused output still polls: drain 40 Hz, writer 20 Hz, each audio feed 10 Hz, low-space 0.5 Hz. R9's early-outs cover the pipeline poll and the VRAM walk, not these. | Low | CPU (idle floor) | ~30 lines | open |
| **O5** | The status snapshot walked the replay directory (`read_dir` + one `metadata` per segment) on every `Engine::status()` call while a replay output exists. | Low-Med | CPU + I/O on the UI poll | ~60 lines | **FIXED and verified** (§10) |
| **O6** | The compositor's spare conversion/filter pools are released only when the canvas is released (R14) or resized, not when the last output detaches (the E9 sibling). | Low | no-increase (VRAM) | ~15 lines | open; measured 33 MB `vram spare` in the committed `4k` baseline |
| **O7** | The recovery join runs one `ffprobe` process per segment before the concat, then remuxes the whole clip. | Low | stop latency | ~50 lines | open; est. 20-40 ms/segment |
| **O8** | `replay_clip_paths`' process-wide `CLAIMED` list grows one `PathBuf` per saved clip and is never pruned. | Trivial | leak (bounded by saves) | ~5 lines | open |

### Status of this round

O1 (§9), O5 (§10), O2 (§11) and O3 (§12) are fixed and verified in that order with check, tests,
clippy `-D warnings` and fmt. The rest of this document is the reading of the tree plus the measured
runs it cites.

---

## 1. The per-frame copy ledger

### 1.1 In-process NVENC, canvas = output size (1080p, the `encode` row)

| step | what happens | bytes per frame | counted by |
|---|---|---|---|
| compose | the canvas is drawn once (BGRA) | - | `compose passes` 1.00 |
| canvas -> group slot | `copy_texture_to_texture` (D3D12 `CopyResource`) into the group's BGRA slot | write 8.29 MB, read 8.29 MB | `slot copies` 1.00, `canvas copies` 1.00 |
| conversion | one `VideoProcessorBlt` per **group** (not per session): BGRA slot -> NV12 ring slot | read 8.29 MB, write 3.11 MB | `vp blits` 1.00 |
| encode | NVENC reads the NV12 slot **in place** through its shared handle; no copy | 0 | `encode submits` 1.00, `sessions` 1 |
| bitstream | NVENC writes the packet into its own bitstream buffer | 12.5 KB (est.) | - |
| hand-off | `nvEncLockBitstream` -> copy into `OwnedPacket` -> unlock -> one `Arc` shared by every output | 1 x 12.5 KB (est.) | - |
| wrap | `EsMux::ts`: a stack PES header + the borrowed payload -> 188-byte TS packets -> `out` (no staging buffer) | 2 x 12.5 KB (est.) | - |
| pipe | `stdin.write_all(&es_buf)`, one syscall per packet | 12.5 KB (est.) | `bytes piped` |
| mux | FFmpeg demuxes the TS and remuxes with `-c:v copy` (no re-encode) | FFmpeg's own 2 copies | - |

**Picture copies between the compositor and the file: one, at canvas size** (8.29 MB at 1080p,
written once and read once by the blit). The picture never reaches the CPU for this output: the
`readbacks 1.00` printed by the row is the program ring's BGRA publication (the preview/ring path,
present with no output at all - the `light` row also prints 1.00), not the encoder. VRAM traffic per
frame, counting the copy's write side plus the blit's read and write (the E2 convention):
19.7 MB = **1.18 GB/s at 60 fps**. Measured work mean **1.02 ms** and `vram 60 MB` (encoder 24 /
nv12 36) in the committed `encode` baseline.

**Payload copies between the bitstream and the pipe: 3** after O2 and O3 (one at the hub, two in the
TS packetisation); it was 6 when this audit was written (per-output `EncodedFrame` copy, PES staging,
and the extra staging copy). At 12.5 KB and 60 fps the copy volume is 0.75 MB/s per copy site:
bandwidth is irrelevant; the allocations and the held lock were the findings (O1-O3).

### 1.2 In-process NVENC, 4K canvas -> 1080p output (the `encode4k` row, E2's shape)

The row's printed sample (same GPU, `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md` §E14): `compose 3840x2160`,
`slot copies 1.00`, `canvas copies 0.00`, `vp blits 1.00`, `encode submits 1.00`, `sessions 1`,
`work mean 2.12 ms`, `vram encoder 99.6 MB / nv12 12.4 MB`. The measured pair from a real run
(`docs/archive/ENC-PROBE.md`) is `4K vram encoder 94.9 MiB` and `4K slot copies/frame 1.000`.

| step | bytes per frame |
|---|---|
| canvas -> slot (full canvas, BGRA 4K) | 33.18 MB write + 33.18 MB read |
| VP blit into the 1080p NV12 slot | write 3.11 MB |
| total | **69.5 MB/frame = 4.17 GB/s at 60 fps** |

That is E2 in one line: the copy is canvas-sized while the encoder is output-sized. The row's
`readbacks 2.00 (bgra 1.00)` do **not** belong to this output: an encoded output is neither a BGRA
nor an NV12 consumer (`nv12_input = encoded.is_none()`, `needs_bgra_at` returns false when `encoded`),
so the compositor reads nothing back for it.

### 1.3 FFmpeg path (a raw output: software encoder, the FFmpeg NVENC fallback, or `4k`)

| step | bytes per frame |
|---|---|
| compose | the canvas (or the fused NV12 pass writes the encoder size directly) |
| read-back | BGRA: 8.29 MB at 1080p / 33.18 MB at 4K, mapped once per frame; with the fused NV12 pass it is the NV12 pair instead (3.11 / 12.44 MB) |
| convert (only without the fused pass) | CPU BGRA->YUV, 8.29 read / 3.11 write |
| pipe | the raw frame: 8.29 MB BGRA or 3.11 MB NV12 per frame - **0.99 GB/s or 0.37 GB/s at 60 fps** |
| FFmpeg | scale (if the canvas is not the output size), encode, mux |

The committed `4k` baseline is this shape: `readbacks 2.0`, `work mean 7.53 ms`, `vram 33 MB`
(all of it `spare`). The pipe write is the tightest call the output owns (`record_encode_submit`
covers it and the back-pressure, not the conversion).

### 1.4 Two outputs on one canvas (stream + record, the B1 shape)

Measured (`AUDIT-ENCODE-OUTPUT.md` §E10, `encode-mixed`): `slot copies 1.00` (not 2), `vp blits 1.00`,
`sessions 1` (one in-process session feeding the stream) with a second, FFmpeg-encoded destination on
the same canvas. With two *in-process* sessions on one ring (replay + record, `GPU-STRESS.md`) it is
`sessions 2`, one group, and `slot copies` still **1/frame**: one canvas copy and one conversion feed
both sessions. The packet path, by contrast, paid per output before O2.

---

## 2. Per-packet: the journey

Per compressed packet, for one output (after O2/O3; the change records in §11/§12 describe what each
removed):

| # | site | allocation | copy | lock held |
|---|---|---|---|---|
| 1 | `share::OwnedPacket::copy` + `Arc::new` | 2 (data, header) | bitstream -> heap | **yes** (`nvEncLockBitstream`; released before the sink - O1) |
| 2 | sink receives `&OwnedPacket` | 0 | 0 | no (the lock is gone) |
| 3 | engine builds `EncodedFrame` | **0** (`data_arc()`: one atomic increment) | 0 | engine `state` mutex only |
| 4 | output thread: stack PES header + `copy_at` -> 188-byte `pkt` -> `out` | **0** | 2 (188-byte pieces) | no |
| 5 | `stdin.write_all(&es_buf)` | 0 | user -> kernel | no |

So per output: **0 allocations per packet** (was 2: the `EncodedFrame` `Vec` and the `pes` `Vec`), and
the payload is copied exactly twice (the TS packetisation) after the hub's one boundary copy. Four
outputs share one allocation: `Arc<OwnedPacket>` holds `Arc<[u8]>`, and every output's `EncodedFrame`
is a refcount of it.

Locks per packet: the consumer queue (push), the same queue (recv), `Consumer::dropped()` (the E4
sample), and the engine's `state` mutex. The first three are per consumer; the engine's `state` mutex
is held across `out.send()` on the **drain** thread, so a `SinkState::Cancelled` transition (a stop) can
wait for that send's timeout (2 s file / 750 ms live), inside the 17 s stop bound.

Sizes: 6000 kbps at 60 fps is **12.5 KB/packet** (measured: 1207 packets in 20.02 s at 1080p60 in
`ENC-PROBE.md`). A JPEG Link's packets are 50-200 KB. The encoded **file** queue is 240 deep
(`bounded::<VideoIn>(240)`, vs 16 for a live stream and 8 for raw frames), so a stalled disk can park
3 MB (H.264) or 12-48 MB (JPEG-class) of packets in the channel before the 2 s send timeout fails the
output.

---

## 3. Idle and attached-but-paused

What an idle engine does with no output attached: nothing per frame. `poll_encoder_stats` returns
before touching a group when `self.encoders.is_empty()` (R9), `vram_pools` is behind
`pools_attached()` (R9), `encoders_tick` iterates an empty vec, and `feed_encoders` returns early
without a pending `pts`. `Engine::status()` still runs whenever the shell asks (see §6) and is O(1)
with no outputs.

An attached-but-paused output (no new picture):

| thread | wake-up | what it does |
|---|---|---|
| packet drain | every 25 ms (`DRAIN_POLL`) = 40/s | `recv_timeout`, then `dropped()` |
| output video writer | every 50 ms = 20/s | checks `closed`, loops |
| audio writer (per feed) | every 100 ms = 10/s | `recv_timeout`, `fill_gap` |
| low-space watcher | every 2 s | `free_bytes_on` |
| encoder thread | blocked on the job channel | nothing |
| render thread | per composed frame | `encoders_tick` (empty loop when idle) |

~70 wakeups/s per recording, 140/s for stream + record, each one a `park_timeout` and (for the drain
and writer) a lock. This is the sibling R9 did not cover: the early-outs are about *work*, these are
about *waiting*. It is not measured end-to-end (the idle probe starts no output), so the figure is the
cadence from the code, not a CPU percentage.

---

## 4. Replay buffer, segments, join, probe

**The ring is a directory of MPEG-TS segments** written by FFmpeg's `-f segment`; the buffer is not
reallocated per frame or per segment - a segment is a file the muxer opens and closes, and the trim is
`-segment_wrap` **reusing the oldest file name** (an overwrite of the head, not a rewrite of the
buffer; `replay_segments` sorts by mtime because names repeat). The cost per frame is the record path
(§1.1) plus the muxer's segment files.

**Saving a clip** (`save_replay`) is per save, and deliberately bounded:
* the head is staged into a private temp dir, **capped at `REPLAY_STAGE_SECS` = 10 s** (about 25 MB at
  20 Mbit/s). The code records the earlier shape: a full 5-minute ring staged **770 MB in 229 ms**.
* the rest is streamed from the ring in order through FFmpeg's stdin with `-c copy` (mpegts -> mp4, no
  re-encode).
* the staging copy is necessary: the ring overwrites the oldest segment while the save runs, and the
  head is exactly the part at risk. `still_planned` re-checks length/mtime.

**Joining a recovered recording** is per segment: one `ffprobe` **process per segment**, then one
`ffmpeg -f concat -c copy` run over the clip. A normal recording is one segment and never pays this; a
2 h recording recovered at 6 s segments is ~1200 probe spawns at stop (O7). The joined totals are the
sum of the segments' video packets (E12).

---

## 5. Session lifecycle

**Session count** is one per encoding identity (codec, size, profile/GOP settings), not per output:
stream + record at the same size and profile share one session; replay (different keyframe cadence)
and vertical (different size) get their own. A group is one shared NV12 ring + one BGRA slot set + one
conversion, whose sessions read the same slots (B1). Measured (`GPU-STRESS.md`): replay + record =
**2 sessions, 1 group, slot copies stay 1/frame**, encoder utilisation 7 -> 14 %, VRAM +144 MB.

**Slot pool depth** is the *deepest live claim*, not a sum (E9): live profile 4, record profile 12
(look-ahead 8 + B-frames), negotiated up when a deeper session joins and shrunk back when it leaves.
Measured freeing on record-stop-while-stream-runs: 8 slots = **23.8 MB at 1080p, 94.9 MB at 4K**.

**Start**: the session opens on the encoder thread (E5), measured **53.7 ms** (record) / **49.0 ms**
(live) to open and **77.2 / 58.5 ms** to the first packet; the render thread gets "not ready" and
repeats instead of stalling. A second session on the same ring adds ~8-13 ms (61.8 / 63.2 ms).

**Stop**: EOS flush + collect everything (E3), bounded by `FLUSH_BOUND` 1 s, then the muxer's grace
(15 s file, 4 s stream after E7), all outputs concurrently (E8). The report is built after the drain's
`done` flag, bounded the same way.

**What leaks, checked:**
* bitstreams: one pool per session, destroyed by `Worker::drop` after the flush.
* the NV12 ring and its slots: owned by the group, dropped when the last session is retained out;
  the depth claim is released after the last unmap (E9).
* per-session registrations/mappings: unmapped on collect; `Worker::drop` releases the rest.
* **the spare pools are not freed on detach** (O6): `self.spare` / `self.spare_yuv` are only cleared in
  `configure` and `release_canvas` (R14). With the preview on (the default) a stopped recording leaves
  its spare readback/filter targets allocated. The committed `4k` baseline shows `vramSpare 33 MB`
  during a run, `0` in the `encode` row.
* `INPUT_QUEUE_CACHE` / `PROBE_RUNS` (E13): one entry per distinct ffmpeg binary, bounded.
* `replay_clip_paths`' `CLAIMED` vec (O8): one `PathBuf` per saved clip, never pruned.

---

## 6. The stats path

* **Per packet** (`record_mux_wait`, `set_encode_ms`, `frames_written`, `bytes_piped`,
  `record_video_pts`): four to six relaxed atomics and one store; allocation-free. The 5 s perf line
  (`log_mux_wait`) copies at most `MUX_WAIT_SAMPLES` into a stack array and sorts it - only when
  `FERROUS_PERF_LOG` is set.
* **Per second** (`Engine::status`): locks `shared.status` and clones the `EngineStatus`, locks
  `outputs`, then per attached output locks the stop report and the failure cell, clones the
  `StopReport` once stopped, reads ~10 atomics, and calls `is_running()` (`try_wait`) only when an
  `encode_ms` sample exists. With nothing attached there is no output to walk.
* **Per status call with a replay output: cached, not a directory walk** (O5, §10). `OutputState.replay`
  is filled from a reading taken at most once per `REPLAY_USAGE_REFRESH` (2 s) and served from memory
  in between; the stop report's byte count reads fresh. A ~50-file ring read at 60 Hz costs ~25
  `metadata` calls/s instead of ~3000.
* **Per frame**: `take_pipeline_counters` is a `Copy` struct; `poll_encoder_stats` is a delta walk over
  groups (skipped entirely when empty).
* **Per 5 s**: the encoder session log line reads atomics only (`encoders_tick`, `pts % 300`).

---

## 7. Necessary, verified (do not "fix" these)

* **The picture is copied once, at canvas size, and never read back for a zero-copy output.** The one
  conversion is shared by every session in the group (`slot copies 1.00` with two sessions measured).
* **Repeats copy nothing** (`Plan::ReEncode` re-reads the slot; `repeat_copies` stays 0) and a held
  static picture encodes nothing at all (`Job::Idle`).
* **The encoder is allocation-free per frame**: bitstreams and the per-slot bookkeeping vectors are
  allocated at open; `submit`/`collect_one`/`await_frame` allocate nothing. O1 added exactly one
  bounded `Vec` per picture, which O2 then lets every output share.
* **The NV12 ring shrinks to the deepest live claim** (E9), releasing the spare slots and their VRAM.
* **Every queue is bounded**, the overflow policy is explicit per target (file keeps the oldest), and
  the loss is counted, published and reported (E4).
* **`-c:v copy`**: FFmpeg never re-encodes Ferrous's packets; the muxer is a remux.
* **The replay staging bound** (10 s / ~25 MB) with the measured 770 MB/229 ms before it, and the
  `still_planned` check that refuses a spliced segment.
* **The pause path**: the send timeout (2 s file / 750 ms live) turns a stalled muxer into a counted
  failure instead of an unbounded block; the stop path is bounded and concurrent (E8).
* **R9's early-outs** (`poll_encoder_stats`, `vram_pools` behind `pools_attached`).

---

## 8. What needs a GPU run

```powershell
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode       --json $env:TEMP\encode.json
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k     --json $env:TEMP\encode4k.json
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode-mixed --json $env:TEMP\encode-mixed.json
pwsh -NoProfile -File tools/encode-probe.ps1 -Keep        # ~2 min, real hardware
pwsh -NoProfile -File tools/idle-probe.ps1 -Launch        # O4: pause with an output attached
```

5. **O6's after-stop spare**: the `pipe/frame` `vram` line (encoder / nv12 / spare) is read *before* the
   row stops its output, so the committed baselines cannot show what a stop leaves behind. Read it once
   after `stop_record()` with the preview still on.

Reference points to hold (same GPU, measured unless marked): `encode` work mean 1.02 ms,
`encode-mixed` `nv12 consumers/frame: encode 1.00, output 1.00`, and the `encode4k` row's sample
(work mean 2.12 ms, `vram encoder` 99.6 MB). A change that adds a copy, a read-back or a pass must not
move those.

---

## 9. Change record - O1 (VERIFIED)

**File:** `crates/ferrous-nvenc/src/encoder.rs`, `Worker::collect_one` only.

Before: `lock` -> read the borrowed slice -> **`(self.sink)(Packet { data: <borrowed> })`** -> `unlock`.
After: `lock` -> read metadata -> **`let owned = data.to_vec()`** -> **`unlock`** -> (block ends) ->
`(self.sink)(Packet { data: owned.as_slice() })`.

Everything else is untouched: `stats.bytes`, `first_pts`, `report.first_packet()`, the `dts` formula,
the keyframe test, `collect_finish`, the conditional unmap (`unmap` is an `unsafe extern "C" fn`, so it
needs its own `unsafe` block), `ring.release`, `ended`, and the unlock-error ordering (the packet is
still delivered before the unlock status is checked).

**Ordering is structural by scope:** the lock record `l` and the borrowed slice live inside the
`unsafe` block; `unlock` runs inside it; the sink is called outside it with the owned buffer, so it
cannot name `l` or the slice.

**Copy cost per picture:** `bitstreamSizeInBytes` into one `Vec`:

| packet | memcpy (~10 GB/s) | alloc | per second @60 fps | share of a core |
|---|---|---|---|---|
| 12.5 KB (measured 1080p60 6 Mbps) | ~1.3 us | ~0.06 us | 84 us | 0.008 % |
| 50 KB (est.) | ~5 us | ~0.06 us | 0.3 ms | 0.03 % |
| 200 KB (est.) | ~20 us | ~0.06 us | 1.3 ms | 0.13 % |

This is one copy the hub already performed (`OwnedPacket::copy`), so at first the picture was copied
twice per output; O2 (§11) makes the second a refcount, so today it is one copy total.

**Failure and panic:** the sink returns false -> finish/unmap/release still run, `ended = true`; the
sink panics -> unwinds after the unlock, so no bitstream is locked; unlock fails -> the packet is
delivered first, then the error returns and finish/unmap/release are skipped, exactly as the old `?`
did; lock fails -> unchanged.

**Tests still to add (with the seam):** an ordering test needs a hardware-free `LockedBits` seam (read
-> copy -> release -> deliver as a free function). Not added yet; this fix is covered by the crate's
existing suite and review, not by a regression test. The five cases (slow sink, re-entrancy, panic,
refusal, byte parity) are specified in the review and need that seam.

**Verification:** `cargo check -p ferrous-nvenc` (7.58 s), `cargo test -p ferrous-nvenc` (82 passed,
0 failed, 5 ignored; 1 doc-test), clippy `--no-deps --all-targets -D warnings` clean, fmt clean.

---

## 10. Change record - O5 (VERIFIED)

**Goal:** a status snapshot must never walk the replay directory. `crates/ferrous-output/src/lifecycle.rs`
only (the engine needed no change).

* `Lifecycle` gained `replay: Mutex<ReplayUsageCache>` (`at: Option<Instant>`, `segments`, `bytes`).
* `REPLAY_USAGE_REFRESH = 2 s`, matched to the output's existing low-space poll (`LOW_SPACE_POLL`): the
  ring is inspected at the cadence the output already uses for the disk.
* `OutputHandle::replay()` (the display path, reached by `state()`) serves the cached reading;
  `final_bytes()` (the stop report's byte count) reads **fresh** and leaves that reading in the cache.
* `OutputHandle::finished()` clears the cache, so a post-stop snapshot reads again.
* The fresh read is the same `replay_usage` function: same byte total, same file count, same handling of
  racing/missing entries. `ReplayBuffer` carries no "oldest" field.

| caller | reading |
|---|---|
| shell status (`Engine::status` -> `output_status` -> `Output::state`) | cached (<= 2 s old) |
| any other `OutputHandle::replay()` caller | cached, except the first call and the first after a stop |
| stop report (`OutputHandle::final_bytes`) | fresh, always |
| low-space guard (`LOW_SPACE_FLOOR`) | unaffected - it reads free volume space |

**Cost:** at a 60 Hz status read with a ~50-file ring, ~3000 `metadata` calls/s become ~25/s plus one
contended-free mutex per call. The walk stays on the status caller's thread: the only 2 s tick is the
low-space watcher inside `start_with`, which cannot see the lifecycle without hoisting its construction
across the thread spawn.

**Tests (3, passing):** a status read after the directory is **deleted** still reports the cached
1 file / 4096 B (proof of no filesystem access); a second segment is invisible inside the window and
visible after the stamp is aged; `final_bytes()` returns the fresh 6144 while the cache holds 4096.

**Verification:** check 5.54 s; tests 93 + 2 + 1 + 1 + 1 passed; engine `--lib` 165 passed; clippy
`-D warnings` clean; fmt clean.

---

## 11. Change record - O2 (VERIFIED)

**Goal:** stop copying the packet once per attached output.

**Files:** `crates/ferrous-nvenc/src/share.rs` (`OwnedPacket`), `crates/ferrous-output/src/lib.rs`
(`EncodedFrame`), `crates/ferrous-engine/src/lib.rs` (the drain's sink type and the sink closures),
`crates/ferrous-output/src/es_mux.rs` (parity test). Revert by hunk: the three `ferrous-*` files are
this audit's, but `ferrous-engine/src/lib.rs` also carries another lane's work.

### Ownership

* The encoder copies the driver's bitstream **once** into `OwnedPacket.data`, then unlocks (O1). That
  copy must exist: NVENC reuses the bitstream buffer once it is unlocked.
* `OwnedPacket.data` is `Arc<[u8]>`; the hub wraps the packet in `Arc<OwnedPacket>`; each consumer queue
  holds a clone; `data_arc()` clones the inner Arc. The bytes are immutable, which is what makes
  read-only sharing safe.
* The drain hands `&OwnedPacket` to the output sink; the output sends `EncodedFrame { data: Arc<[u8]> }`
  into its bounded channel (240 deep for a file, 16 for a stream, `Waiting` up to 600 before the muxer).
  A consumer may hold the packet **indefinitely**; the muxer borrows the slice and drops the frame after
  writing it.
* This path's "the body is in exactly one place": one `Arc<[u8]>` allocation, referenced by every
  output and queue. The remaining copies are the hub's boundary copy and the GPU Link sink's framing
  into its own TS buffer (the network outlives the call), neither of them per-output.

### Copies removed

| stage | before | after |
|---|---|---|
| hub: bitstream -> `OwnedPacket` | 1 alloc + 1 copy | same (now `Arc::from`) |
| `Arc<OwnedPacket>` header | 1 alloc | same |
| engine sink -> `EncodedFrame` | **1 alloc + 1 copy per output** | **0** (atomic increment) |
| muxer `pes` (O3) | 1 alloc + 1 copy | removed by O3 (§12) |

At 4 outputs: **4 allocations and 4 payload copies removed per packet**.

### Numbers

12.5 KB/packet: ~1.4 us per output per packet (1.3 us memcpy + 0.06 us alloc). At 4 outputs ~5.6 us
per packet = 0.34 ms/s at 60 fps (~0.03 % of a core); at JPEG-Link sizes (50-200 KB) 1.2-5.3 ms/s
(0.1-0.5 %). **At one output the win is small**; it is the 2-4 output case and large packets.

### Parity

Same bytes/order/timestamps (same slice contents, same `pts`/`dts`, same keyframe; the muxer reads
`&[u8]`). Tests: two consumers' `data_arc()` are the same allocation (`Arc::ptr_eq`); a queued packet
keeps its bytes after the publish call and outlives the packet wrapper; TS framing is byte-identical for
`Arc` vs `Vec` payloads. Not added: a 1-vs-4-output file comparison (needs the FFmpeg process harness;
the invariant is covered by the two tests above).

**Verification:** `cargo check --workspace` 35.21 s; nvenc 83 passed; output 94 + 2 + 1 + 1 + 1 passed;
engine `--lib` 165 passed; clippy (nvenc/output all-targets, engine `--lib`) clean; fmt clean.

---

## 12. Change record - O3 (VERIFIED)

**Goal:** the muxer must not allocate per packet and must not copy the payload just to prepend the PES
header. `es_mux.rs` only.

### What changed

* The PES header is `[u8; 19]` plus a length **on the stack**: 6 fixed bytes, then 8 or 13 bytes of
  PTS/DTS. There is no `pes` buffer any more.
* The 188-byte chunker walks `[header][payload]` as **two slices with one offset** (`copy_at`): each TS
  packet copies the next `n` bytes of the virtual concatenation straight from the header and from the
  encoder's payload. The payload - an immutable `Arc<[u8]>` since O2, borrowed for this call - is
  **never staged**.
* The adaptation field is `[u8; 188]` plus a length, on the stack (was a `Vec` per TS packet, 1-2
  allocations per frame).
* The 188-byte `pkt` was already `[0xFFu8; TS]` on the stack and is unchanged.

### Copies per packet

| stage | before | after |
|---|---|---|
| payload -> `pes` | 1 (whole packet) | **0 - removed** |
| `[header]\|[payload]` -> `pkt` | 1 (188-byte pieces) | 1 (188-byte pieces, two slices) |
| `pkt` -> `out` | 1 (188 B) | 1 (188 B) |

**2 copies remain instead of 3**, both packetisation: each 188-byte TS packet interleaves a 4-byte TS
header (plus an adaptation field) with payload. Merging the second (fill `out` directly, overwrite its
header in place) would save ~12 ns per packet - not worth the index arithmetic.

The "two `write_all`s" alternative is not possible here: the pipe to FFmpeg (`Stdio::piped`, a raw OS
pipe we do not wrap in a `BufWriter`) receives the **framed** stream, not `[header][payload]`. The
equivalent saving - not copying the payload at all - is what `copy_at` does.

### Allocations per packet

**0.** Before: 1 packet-sized `pes` per packet + 1-2 small `af` per frame. `out` is the caller's
`es_buf`, cleared and reused by the output thread.

### Measured (dev profile = optimized + debuginfo, single-threaded, 3 runs)

`cargo test -p ferrous-output --lib o3_muxer_cost -- --ignored --nocapture --test-threads=1`, new vs
the verbatim old implementation in the same process:

| shape | new (two-slice) | old (allocating) | saved | at 60 fps |
|---|---|---|---|---|
| 12.5 KB/packet (1080p60 CBR 6 Mbps) | 0.89-1.08 us | 1.14-1.52 us | 0.10-0.45 us (10-30 %) | 0.006-0.027 ms/s |
| 200 KB/packet (JPEG Link class) | 13.76-14.14 us | **15.6-53.3 us** | 1.7-39.1 us | 0.10-2.35 ms/s |

The old path's 200 KB figure is **bimodal** (~15.6 us in one run, 50-52 us in the other two): a fresh
200 KB block per packet sometimes costs allocator page work. The new path is stable to 0.16 us, so the
high-bitrate win is partly speed and partly determinism.

**Honest reading:** at 6 Mbps the saving is 0.1-0.3 us on a thread that also writes 12.5 KB into a
pipe - noise. It matters at JPEG-class sizes and removes a variance source; it does not change a
6 Mbps recording's frame budget.

### Parity

`the_two_slice_muxer_writes_the_same_bytes_as_the_allocating_one` keeps the old implementation verbatim
as `ts_legacy` and compares byte for byte: H.264 and HEVC, sizes {0, 1, 183, 184, 185, 1000, 12 500,
50 000} (empty, exact TS fill, one byte either side, multi-packet), 40 frames each with B-frame DTS and
periodic keyframes, crossing the PSI re-emission cadence (every fps/2 = 30 frames). Equal on all 80
cases. `copy_at_walks_the_header_then_the_payload` covers the offset arithmetic, and
`ffmpeg_reads_exact_timing` / `video_and_audio_start_together_*` still pass, so the container still
demuxes with the same timestamps.

### Verification (2026-12-09)

```powershell
cargo check -p ferrous-output                                      # Finished, 4.42 s
cargo test  -p ferrous-output                                      # 96 passed, 0 failed, 1 ignored (the timing report)
cargo clippy -p ferrous-output --no-deps --all-targets -- -D warnings   # clean
cargo fmt   -p ferrous-output -- --check                           # clean
cargo check --workspace                                            # Finished, 6.09 s
```

One full-suite run reported 95 passed / 1 failed; three consecutive runs after it were 96/96, and the
failing test was not an `es_mux` one (the output filter did not capture its name) - treat it as the
known flakiness of the process-spawning output tests under six lanes of load, not an O3 regression (the
muxer's own tests pass every run).

`cargo check --workspace` went red several times during this session on other lanes' in-flight files
(`render/gpu.rs` `texture_for` arity, `audio` `failed`/lifetime, `capture` `wgc::Shared.serial`) and is
green again (6.09 s). `cargo check -p ferrous-output` was green throughout; nothing in O3 touches those
crates, and `es_mux`'s public surface is unchanged.
