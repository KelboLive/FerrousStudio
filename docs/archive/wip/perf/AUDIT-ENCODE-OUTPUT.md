# AUDIT — encoding and outputs (session/resource, copies, rate control, timing, failure, start/stop)

**Status:** audit only. Nothing measured on the GPU by this lane, nothing changed except this file.
**Date:** 2026-12-07. **Tree:** `ui/modern-shell`. **Method:** code reading, plus one
CPU-only FFmpeg reproduction (`%TEMP%\fes-offset`) for E1 and the existing measured results in
`docs/archive/wip/perf/RESULTS-PERF-BATCH.md`, `docs/archive/REBUILD-PROGRESS.md:67,102`, `docs/archive/PIPELINE-REBUILD-BRIEF.md:129`,
`docs/archive/wip/perf/STREAM-PROBE.md:53`.
**Rules followed:** no code edit, no `ferrous_qt` run, no GPU bench, no `cargo test` that touches the GPU.
Every claim carries a `file:line`; anything not reproduced is marked **hypothesis**.

**Boundary with `docs/archive/wip/perf/AUDIT-ENCODE.md`:** that document owns the *render/preview* side
(studio A1, vertical A2, Lanczos A3, auxiliary composes A4, MRT A5, preview/ring B1–B7, and §C's
"do not optimise" list). None of its findings are repeated here. This document covers the NVENC
session, the conversion fabric, the muxer, the output lifecycle and the start/stop path. Two places
touch the same code (§C1's canvas→slot copy and P0-6's compose size): where they do, the finding
below is new and says so.

**Boundary with `docs/archive/wip/perf/AUDIT-STREAM-RECORD-REPLAY.md`** (untracked sibling audit, same day):
it covers the *FFmpeg-process* stream/record/replay system (R-1 raw pipes have no timestamps, X-1
audio drops, S-2 stalled stream, P-1..P-7 replay, L-1..L-8 lifecycle). Where the two documents meet I
say which mechanism is mine and what it adds: **E1 and E3 are zero-copy only** (the `es_mux` + NVENC
path), so they cannot be seen in that audit's FFmpeg-path soaks; **E6 extends its S-5** (its "silent
fallback" plus what happens after it); **E8 complements its L-1/L-5** (the vertical recording it
found never stopped is covered by the same fix). Their R-1/R-2 are the FFmpeg path's version of "video
short of audio" and are *not* repeated here.

**Line numbers** are against the working tree as it stands (2026-12-07, `git status` shows
`crates/ferrous-engine/src/lib.rs` and `crates/ferrous-render/src/gpu.rs` already modified by other
lanes), not against `HEAD`.

GPU-BUDGET classes: **no-increase** (removes GPU work), **needs-proof** (moves work; allowed only if
every engine and VRAM stay flat or fall), **rejected**.

---

## 0. Ranked findings

| # | Finding | Severity | Class | Size | Status |
|---|---|---|---|---|---|
| **E1** | Every zero-copy output has its **video 0.5 s late in the elementary stream** (`es_mux` offsets PTS by 45 000). **Corrected 2026-12-08: the shipped FFmpeg re-bases each input, so this never reached a file — latent, not user-visible** (§E1, §10) | **Low** (was High) | bug, no GPU change | ~10 lines + test | **DONE** (2026-12-07, corrected 2026-12-08) |
| **E2** | An in-process NVENC output **forces the canvas back to base**, so 4K→1080p pays 4× compose fill, a 33 MB/frame slot copy (2 GB/s) and 75 MB extra VRAM. **Sized 2026-12-08:** the canvas is pinned by the *preview ring* too, and a target change needs an encoder re-attach (replay-buffer loss), so this is a lifecycle change — the measurement gate is the owner's `encode4k` run | **High** | no-increase | large (1.5–2 d, §E2) | **SIZED, not implemented** |
| **E3** | Stop **drops the encoder's tail**: the hub closes before the EOS flush, so up to `pool−1` = 12 pictures never reach the file; bitstreams are then destroyed possibly uncollected | **High** | bug | ~40 lines | **DONE** (2026-12-07, §E3) |
| **E4** | A slow sink **silently drops encoded packets for a file** (`DropNewest`, 32 deep); the per-consumer `dropped` counter is never read, so a corrupted file reports success. **Fixed 2026-12-08:** the counter is read in the drain, carried into `OutputStats`/`StopReport` (`packets_dropped`), published live and in `last_stop`, and a gapped stop gets its own `outcome` + `gap_note` | **High** | bug + reporting | ~40 lines | **DONE** (§E4) |
| **E5** | NVENC **session init ran on the render thread** (inside the frame loop), holding composition for the whole open/init/pool allocation; the 3 s attach deadline exists because of it. **Fixed 2026-12-08:** the session opens on the encoder thread, the render thread gets "not ready" instead of a stall, and a failed open is the output's start error | **Med-High** | no-increase (removes a stall) | ~220 lines | **DONE** (§E5) |
| **E6** | NVENC **session exhaustion was classified as a device error and retried 5x** with 1/2/4/8 s backoff, and the FFmpeg fallback failed for the same reason. **Fixed 2026-12-08:** typed at the driver call, vetoed in the engine, no fallback, named cause + fix | **Med-High** | CPU/lifecycle | ~60 lines | **DONE** (§E6) |
| **E7** | FFmpeg is spawned **with no socket timeout** for stream targets, so a dead connection's stop always ends in the 15 s kill — that is what makes the documented 17 s bound reachable. **Fixed 2026-12-08:** `-rw_timeout 3000000` on stream targets only, a stream stop bound of 4 s, and the log names `socket-timeout` vs `killed` | **Med** | lifecycle | ~10 lines | **DONE** (§E7) |
| **E8** | `Engine::drop` finalised replay_vertical, replay and record **serially**, each up to 17 s (≈51 s worst case) and never stopped the vertical companion. **Fixed 2026-12-08:** all outputs concurrently against one bound, vertical included, muxers killed on expiry | **Med** | lifecycle | ~120 lines | **DONE** (§E8) |
| **E9** | The shared NV12 ring **only grew**: stopping a recording left 8-9 spare slots (24-28 MB at 1080p, 95-112 MB at 4K) allocated while another output kept running. **Fixed 2026-12-08:** depth is the deepest live claim, the tail shrinks when it leaves, and a slot being converted is reserved | **Med-Low** | no-increase (VRAM only) | ~120 lines | **DONE** (§E9) |
| **E10** | A zero-copy encoder + an NV12-taking output on the same canvas convert the same picture **twice** (compositor NV12 pass + VideoProcessorBlt). **Measured 2026-12-08** (`render_bench -- 6 gpu encode-mixed`): `nv12 consumers/frame: encode 1.00, output 1.00`, `nv12 passes 2.00`, `vp blits 1.00`. **Not removed:** the two surfaces are consumed at different times and counts (one Y/UV pair read back one frame late vs a 4–12 slot NVENC ring), so a shared conversion needs a fenced NV12 ring the render lane owns — design in §E10 | **Low** | needs-proof | large; parked with the counter | **INSTRUMENTED, not removed** (§E10) |
| **E11** | The in-process and FFmpeg NVENC paths are **not the same encoder** for the same settings, and nothing said so. **Fixed 2026-12-08:** one `AppliedConfig` (what NVENC gets) built from the settings, driver limits queried and reported, CQ/QP clamped identically on both paths, preset resolved from one catalog default — table + a test per field per profile (measured IDR cadence = 2.000 s) | **Low** | quality consistency | ~200 lines | **DONE** (§E11) |
| **E12** | `last_stop` after a **recovered+joined** recording reports the last segment's bytes/frames, not the joined file. **Fixed 2026-12-08:** the stored report is rewritten to the joined file's bytes/frames/length after a successful join, and the terminal event is re-emitted | **Low** | reporting | ~15 lines | **DONE** (§E12) |
| **E13** | The first output start of a process spawns a **whole FFmpeg process to probe `-thread_queue_size`**, and the encoder probe costs ~1.2 s. **Fixed 2026-12-08:** the encoder probe runs once at engine start, cached by binary fingerprint; the start path only reads the cache (96–190 µs). **The `-thread_queue_size` probe is now done too:** binary-fingerprint cache, prewarmed at engine start; start path 48–86 µs, one process 29.7 ms, first start no slower than the second | **Low** | start latency | ~150 lines | **DONE** (§E13) |
| **E14** | The bench has **no row for "4K canvas + in-process encoder"**, which is exactly the shape E2 changes | **Low** (blocks E2's proof) | harness | ~10 lines | **DONE** (`encode4k`) |

---

## 1. Session and resource use (E5, E6, E9, E2-VRAM)

### 1.1 What exists today (the map)

* One `GpuEncoder` (NVENC session) per **encoding identity** (`ConfigHash`), one **conversion ring**
  per (canvas size, output size, colour). Two outputs of the same size and different profiles = one
  ring, two sessions (`crates/ferrous-render/src/gpu.rs:1645-1760`); identical profiles = one session
  (`:1683-1711`).
* Per session: `pool = bframes + lookahead + 2`, floored at 3
  (`crates/ferrous-nvenc/src/lib.rs:299-301`, `:482-490`) → **13** NV12 textures for the record
  profile (B=3, look-ahead 8), **4–5** for live/replay. Each session also holds `pool` bitstream
  buffers (`crates/ferrous-nvenc/src/encoder.rs:259-263`).
* Per ring: 3 BGRA canvas slots (`crates/ferrous-nvenc/src/fabric.rs:115`) at the **canvas** size,
  `depth` NV12 textures at the output size (`:512`, `:1005-1046`), 3 shared fences, one D3D11 device
  with a video processor (`:418-568`), one conversion thread (`:564-567`).
* Gauge: `vram_estimate` counts the BGRA slots and the NV12 ring only
  (`crates/ferrous-render/src/gpu.rs:4091-4104`).

That is a good shape and P0-1/P0-2/B1 are genuinely done: one copy, one conversion, N encodes
(`gpu.rs:2026-2088`, counters at `:2069-2084`).

### E5. NVENC session init runs on the render thread — **DONE**

**Status:** fixed on 2026-12-08 in `ferrous-nvenc` (the session opens on the encoder thread) and in the
engine's start path (the attach no longer waits for the GPU; the *start* does, off the render thread).
The compositor (`gpu.rs`) was not touched: it already asks each session per frame and drops the frame
when a session refuses it, which is exactly what "not ready yet" now means.

**Evidence (the original path).**
- The engine pushed an `EncoderRequest` and polled a reply for up to 3 s; the render loop drained the
  queue **inside the frame loop** and called `add_gpu_encoder` there.
- `add_gpu_encoder` → `add_encoder` created the D3D11 device + video processor + 3 BGRA textures + the
  NV12 ring, then `SessionGroup::new_on_ring` → `GpuEncoder::new_on_ring`: `Api::load()` (LoadLibrary
  nvEncodeAPI64), a second D3D11 device with `VIDEO_SUPPORT`, `nvEncOpenEncodeSessionEx`,
  `nvEncGetEncodePresetConfigEx`, `nvEncInitializeEncoder`, `pool` bitstream buffers, the ring growth
  and a thread — all on the render thread, with no compose for the whole time.
- A second session on an existing ring repeated all of it.

**Measured on this machine (RTX-class box, 640×360 probe configs; the open dominates, not the size).**
Three runs of the existing hardware latency probe with the session line now logged at the moment the
open finishes on the encoder thread:

| profile | session open | first packet |
|---|---|---|
| recording (look-ahead 8, 2 B-frames, 12 inputs) | **53.7 ms** | 77.2 ms |
| live (look-ahead 0, 4 inputs) | **49.0 ms** | 58.5 ms |
| two sessions on one ring (record + live) | **61.8 / 63.2 ms** | — |

That ~50-63 ms is what used to happen *inside a compose*. At 60 fps the render thread was held for
~3-4 frames per session, and 3-4 destinations starting together held it for ~10-12 frames — the visible
Go-Live/track-start hitch. The costs in the original finding (pool allocation, 4K textures) were
estimates; the open/init is the measured part and it is now off the render thread. Ring growth moved
with it (E9).

**Fix — landed.**
1. **`GpuEncoder::new_on_ring` wires, then returns.** It creates the `Stats` (so the attachment can
   show counters immediately), the force-key flag and the bounded job queue, and spawns the encoder
   thread. The thread runs `Worker::open`: `Api::load`, the per-session D3D11 device, the NVENC
   session and its initialisation, the bitstream buffers, the ring depth claim, the ring cursor join
   and the cold-path log. **Nothing GPU-side remains on the caller's thread.**
2. **The gate is one flag pair on `Stats`.** `opened` is set by the worker *before* its job loop
   starts; `failed`/`error` carry the open's failure. `Stats::accepts_frames()` is what
   `begin`/`submitted`/`feed`/`tick` consult: while starting, `begin` returns `None` (no canvas copy
   is even made) and `feed` returns `false` (the compositor discards the picture and repeats the last
   one, exactly like a full queue). No stall, no partial session, no frame ordering change: the
   output's timeline starts at its first accepted picture.
3. **A failed open is the output's error, not the canvas's.** `start_zero_copy` waits for the gate on
   the start's own thread (`SESSION_OPEN_BOUND` = 5 s, checked in 5 ms slices so a cancel is honoured)
   and bails with the driver's message — so a third encoder on a two-session GPU shows
   `Recording did not start: … NVENC session limit reached - …` before any muxer, file or preview
   exists (E6's mapping is what turns that into "no fallback, no retry"). The engine never shows a
   "stalled preview": there is nothing to preview until the session is open, and the compositor has
   been repeating its last picture in the meantime.
4. **Frames deferred, worst case.** Measured: 3–4 frames at 60 fps for the ~50–63 ms open (the compositor
   repeats them; they are not in the output's timeline, which starts after the open). Ceiling: the
   start's 5 s bound — if the driver never returns, the start fails and there is no output to defer
   for. A session that opens *late* on an already-running group (a second destination attaching to a
   ring) costs the running outputs nothing: they still accept every frame, and only the new session is
   refused until it is up.
5. **Stopping during a start** joins the opening thread (the open is the only wait), which is the
   `kick-off` cost of a cancel and is bounded by the same open.

**Tests** (`ferrous-nvenc`, no GPU):
- `the_open_never_blocks_the_frame_path_and_the_first_picture_waits_for_it` — a fake session whose
  "open" sleeps 200 ms on the spawned thread: the caller returns while it is still opening (wall time
  < the sleep), every feed attempt during it is refused by the gate, the open is confirmed to have run
  on a different thread id, and the first picture handed over after the gate opens is the first one the
  (fake) session encodes.
- `a_session_that_cannot_open_fails_the_start_and_never_takes_a_picture` — the failure reaches the
  start as the driver's message (still recognisable by `is_session_limit_message`), and the gate stays
  shut.
- `the_start_stops_waiting_at_its_bound` — a 400 ms open with a 40 ms wait fails with
  `did not open within 40 ms`.
- `the_gate_is_open_only_while_the_session_is_open_and_healthy` — the flag pair, including "a failure
  after the open closes it".
- Hardware: all four `--ignored` probes pass (3 consecutive runs) *with the deferred open*, including
  the two-consumer shared session and the two-profiles-one-ring probe; the probe now waits for both
  sessions with `SessionGroup::wait_ready`, the API the start path mirrors.

**Invariant at risk:** §7.1 — fixed: the render thread hands a picture and gets "not ready", it never
waits for the session. §7.2 unchanged (the job queue is the same bounded one).

### E6. Session exhaustion is a device error, retried five times — **DONE**

**Status:** fixed on 2026-12-08 in `ferrous-nvenc` (the typed driver error + the shared predicate) and
in the engine (no fallback, no retry, the message the user sees). No change to
`crates/ferrous-output`: its classifier still calls the driver's text a *device* failure, and the
engine now vetoes the retry above it.

**Evidence (the original chain).**
- Opening a session that the driver refuses returned `NVENC open session failed (status N)`
  (`encoder.rs:491-504`), which made `start_zero_copy` fail and `start_output_on` fall back to FFmpeg
  with only a `log::warn!`.
- FFmpeg then hit the same limit (`OpenEncodeSessionEx failed: out of memory (10)`).
  `classify_failure` puts `"out of memory"` in `DEVICE` (`crates/ferrous-output/src/stats.rs:478-483`),
  and `DEVICE` is **recoverable** (`recovery.rs:124-131`); the permanent list had no session-limit
  marker.
- So the engine retried 5× with 1/2/4/8 s backoff (`MAX_OUTPUT_RECOVERIES`), each attempt opening a
  new FFmpeg and a new NVENC session attempt — ~15 s of a doomed loop that hid the cause.

**How many sessions is reachable?** record + vertical record + replay + vertical replay + main stream
+ N destinations is **6+** sessions; the cap is driver-dependent (2–3 on older GeForce drivers, 8 on
current ones — **hypothesis** for this box's driver), and nothing counts live sessions before
starting an output. The probe in `docs/archive/ENC-PROBE.md` does not cover the limit; the fix names it
instead of counting it.

**Fix — landed.**
1. **Named at the driver call** (`ferrous-nvenc/src/encoder.rs`): a failed
   `nvEncOpenEncodeSessionEx` with status 10 (`NV_ENC_ERR_OUT_OF_MEMORY`) is mapped by
   `open_session_error` to
   `NVENC open session failed (status 10, NV_ENC_ERR_OUT_OF_MEMORY): NVENC session limit reached - close another recording or stream (or run one output path) and start again`.
   Opening a session is the only call that hits the limit, so the message does not hedge; unsupported
   / invalid device keep their own text ("this GPU cannot open an encode session"), and any other
   status stays generic.
2. **One predicate, one phrase** (`ferrous-nvenc/src/lib.rs`): `SESSION_LIMIT_MARKER`
   (`"NVENC session limit reached"`), `SESSION_LIMIT_HINT` (the fix above) and
   `is_session_limit_message`, which also matches FFmpeg's `OpenEncodeSessionEx failed` /
   `out of memory (10)` / `out of sessions` / `too many concurrent`. Both output paths therefore
   reach the same verdict, and the words the user sees are the same as the words the engine keys on.
3. **No doomed fallback** (`engine/lib.rs`, `start_output_on`): when the zero-copy start fails *and*
   the failure is the session limit, the start returns that error instead of spawning an FFmpeg that
   needs one of the same GPU sessions. A start that hits the limit therefore fails in
   milliseconds with the cause and the fix, not after a process spawn plus a five-attempt loop.
4. **No retry, ever** (`engine/lib.rs`): `permanent_refusal` is checked *before*
   `ferrous_output::is_recoverable` in `plan_recovery` (a device rebuild still wins: the session did
   not fail, the device went away). The event is
   `"<output> stopped: the GPU's NVENC session limit is reached - <hint> - not restarting"`, and the
   four reconnect paths (stream, destination, record/replay recovery) clear their retry state
   instead of scheduling another attempt.

**What the user now sees.** Starting a third encoder when the GPU allows two:
`Recording did not start: NVENC open session failed (status 10, …): NVENC session limit reached -
close another recording or stream (or run one output path) and start again` (one event, no process
spawn, no retries). The same sentence appears in the log once, and there is no `out of memory`
line to misread.

**Tests.**
- `crates/ferrous-nvenc/src/encoder.rs` (`open_session_tests`): the status-10 mapping carries the
  marker, the hint, and does **not** read like a lost device; unsupported/invalid device and other
  statuses are not the session limit.
- `crates/ferrous-nvenc/src/lib.rs`: `is_session_limit_message` against FFmpeg's real line, this
  crate's own error, the stop-report form, and four negatives (device loss, DXGI removal, a generic
  `CUDA_ERROR_OUT_OF_MEMORY` with no driver status, an unknown encoder, a full disk).
- `crates/ferrous-engine/src/lib.rs` (`capacity_tests`): the premise that `ferrous_output` *would*
  retry this class, the engine's veto with the exact hint text, the in-process status reaching the
  same verdict, and that a device rebuild / a plain device loss / a full disk are unchanged.

**Invariant at risk:** §7.2 (bounded queues) — the loop that used to re-open a session is gone.

**Relation to the sibling audit.** Its S-5 is "session exhaustion drops silently to CPU x264". With
(3) there is no silent drop any more: an NVENC output that cannot get a session fails its start with
the reason, and an FFmpeg-path NVENC output that dies of it is not retried.

**Owed to the `ferrous-output` lane (their file, not taken here).** Their classifier still labels the
session-limit message `device`, so for an FFmpeg-path output `last_stop.error` carries FFmpeg's raw
`OpenEncodeSessionEx failed: out of memory (10)` while the engine's event carries the actionable
sentence. The fix is one arm in `fail_classified`/`classify_failure`
(`crates/ferrous-output/src/stats.rs`): if
`ferrous_nvenc::is_session_limit_message(message)` (or the permanent list gains
`openencodesessionex`), classify it as the session limit and use `SESSION_LIMIT_HINT` — the output
crate can then drop `"out of memory"` from `DEVICE`. Not to be taken by this lane: that owner is in
`ferrous-output/src/lib.rs` for MP4 finalisation and the vertical companion this round.

### E9. The NV12 ring grew with the deepest session and never shrank — **DONE**

**Status:** fixed on 2026-12-08 in `ferrous-nvenc` (`fabric.rs`, `encoder.rs`, `lib.rs`). The ring's
depth is now the **deepest live claim** instead of the largest ever requested, the tail shrinks when
that session leaves, and a slot the converter is writing is reserved so a shrink can never free it
under a blit.

**Evidence (the original rule).** `Conversions::ensure_depth` created slots and only ever pushed
(`if roster.len() >= depth { return }`); `Conversions::new` floors at `MIN_INPUT_POOL` 3 and starts at
the *first* session's pool. When a recording (12 slots: look-ahead 8 + 2 B-frames + 2) joined a live
stream (4 slots) the ring grew to 12; when the recording stopped, nothing shrank it, and the group is
only dropped when the **last** session dies. The grow-only rule was also unbounded in principle: the
depth was "whatever any session ever asked for", with nothing tying it to what was actually needed.

**The ceiling, derived from the real requirement.** One session's pool is `B-frames + look-ahead + 2`
(floored 3) — two textures are the picture being submitted and the oldest one whose bitstream is still
being collected; the B-frame term is the reorder queue. Sessions **share** the slots: the claim rule
lets any session encode from any slot no submission reads and every cursor has passed, so the group
needs the **deepest** pipeline, not the sum. Ceiling therefore = `max(live pools)`, floored at
`MIN_INPUT_POOL`, and the product's deepest = 12 slots (recording profile) — the same peak the old code
reached, now bounded by a value the code can state instead of "the deepest config ever seen".

**Fix — landed.**
1. **Claims, not growth.** `Conversions::claim_depth(pool)` records `(id, depth)` and grows the ring to
   `desired_depth()` = max of the live claims (floored 3). It is taken on the encoder thread (E5), so a
   joining session's slots are no longer allocated under a composing frame. `release_depth(id)` drops
   the claim and shrinks back to the next largest.
2. **The shrink uses the converter's own predicate, on the tail only.** `Roster::shrink_to` pops a slot
   only when `refs == 0` (no submission reads it), `!claimed` (the converter is not writing it) and
   `value == 0 || value < min_cursor` (every live cursor has passed the picture). A slot that fails the
   rule *stops* the shrink rather than being skipped, so indices stay dense and no hole is left.
3. **The reserved slot.** The choice and the free rule are in the same lock, but the blit is not: a
   shrink could have freed the tail between `claim_slot` and `publish`. `Roster::claim` now sets
   `claimed` on the slot it returns, `publish` clears it, and a failed conversion
   (`output_view`/`VideoProcessorBlt` error) calls `abandon`. This is the one new race the feature
   introduced and it is closed in the bookkeeping, not by luck.
4. **A freed slot recreated at the same index is a different texture.** The ring has a `generation`
   bumped on every grow/shrink; `slot_handle` returns it and a session re-registers an input whose
   cached generation is stale (before touching it, never while mapped — the shrink rule guarantees it
   is unmapped).
5. **Growth is counted, not inferred.** `Conversions::slot_allocations()` counts allocation bursts; the
   hardware probe asserts it stays at 1 for a whole run.

**VRAM at steady state (exact slot arithmetic, NV12 = W·H·1.5).**

| | per slot | 12 → 4 (record leaves, stream stays) | held before | held after |
|---|---|---|---|---|
| 1080p60 | 2.97 MiB | 8 slots | 35.6 MiB | **11.9 MiB** (−23.8) |
| 4K60 | 11.87 MiB | 8 slots | 142.4 MiB | **47.5 MiB** (−94.9) |

Peak while both run is unchanged (12 slots — the requirement), which is what
`docs/GPU-BUDGET.md` demands of this change: no pass, no extra texture, and the steady state strictly
lower. The floor is 3 slots (8.9 MiB / 35.6 MiB) when the last session leaves the ring alive for a
quick re-attach.

**Allocations over a run.** Measured in the two-session hardware probe (20 frames, real sessions, real
textures): **1 allocation for the whole run** — the ring is created at the deepest pool the group will
need, and a steady run adds none. The only later allocations are one burst per depth *increase* when a
deeper session joins (never per frame), and one when a depth that was given back is claimed again — the
memory being traded back. The probe asserts `slot_allocations() == 1`; the counter is on `Conversions`
for the bench to print.

**Tests** (`ferrous-nvenc`, no GPU): `the_ring_is_as_deep_as_the_deepest_claim_not_their_sum`
(2+8+2 claims need 8, not 12; the floor), `a_shrink_stops_at_a_slot_a_session_can_still_read` (a
picture ahead of the cursor blocks the tail; past it, the tail goes and the floor is never crossed),
`the_converter_reserves_the_slot_it_is_writing` (no double handout, no free under a blit, `abandon`
gives the reservation back, `publish` clears it). Hardware:
`hardware_probe_profiles_share_one_conversion_two_sessions` runs two profiles on one ring and logs
`released a depth claim; dropped 9 slot(s), 3 left`, 20/20 conversions, 0 drops, 1 allocation.

**Invariant at risk:** §7.3 — a slot may only be freed when no submission references it. The predicate
is the converter's, extended with the reservation, and all three are unit-tested.

### E2's VRAM half (detail in §2)

The 3 BGRA slots are **canvas-sized** (`fabric.rs:432-467`, `gpu.rs:1638`, `:1778-1782`), so a 4K
canvas with a 1080p encoder holds 3 × 33.18 = **99.6 MB** where 3 × 8.29 = **24.9 MB** would do.

---

## 2. Copies and conversions (E2, E10, plus what is already right)

### 2.1 The current chain (for an in-process NVENC output)

```
compose (canvas)  ──copy_texture_to_texture──▶  BGRA slot (3-deep)
                                   │
             video-processor blit (BGRA→NV12, scales if input≠output)
                                   ▼
                          NV12 ring (pool-deep) ──▶ nvEncEncodePicture
```
`gpu.rs:2050-2070` (copy), `fabric.rs:894-906` (blit), `fabric.rs:907-913` (publish + fences).
No CPU read-back, no upload, no NV12 round-trip. **This part is correct and cheap** — one copy per
group per frame, counted at `gpu.rs:2069-2070`.

### E2. An in-process encoder forces the canvas back to base, so 4K→1080p pays 4× fill + a 33 MB copy

**Evidence.**
- `force_base` includes `any_encoded` and `compositor.gpu_encoder_count() > 0`
  (`engine/lib.rs:5326-5343`; `any_encoded` set at `:5304-5319`), and `sizes` (the list that would
  let the canvas shrink) **only receives non-encoded outputs** (`:5316`). So the moment a zero-copy
  output exists, `compose_size` returns base (`:574-581`).
- The reason is a hard assertion: `add_encoder` requires `config.input == (self.width, self.height)`
  (`gpu.rs:1634-1637`), and `zero_copy_config` builds `input = (base_width, base_height)`
  (`engine/lib.rs:1888-1892`). The engine even restores the canvas to base before attaching
  (`engine/lib.rs:4900-4919`).
- The same canvas size is the BGRA slot size and the `ConversionKey::input` (`gpu.rs:1638-1639`,
  `fabric.rs:433`), so the copy is 4K and the video processor does the scale.

**Measured cost at 3840×2160 canvas → 1920×1080 output, 60 fps.**

| per frame | today (canvas = 4K) | composed at 1080p | delta |
|---|---|---|---|
| compose fill | 8.29 Mpx | 2.07 Mpx | **−373 Mpx/s** |
| slot copy | 33.18 MB | 8.29 MB | **−1.49 GB/s** of VRAM traffic |
| VP blit read / write | 33.18 / 3.11 MB | 8.29 / 3.11 MB | −1.49 GB/s read |
| BGRA slot VRAM | 99.6 MB | 24.9 MB | **−74.7 MB** |
| NV12 ring VRAM | 40.4 MB (13 × 3.11) | 40.4 MB | 0 |

The recommended shape on a 4K display **is** this one: recording keeps `output = base`
(`crates/ferrous-encode/src/autoconfig.rs:113-127`), while streaming picks a smaller output
(`:128-171`) and `pick_encoder` prefers `h264_nvenc` (`:53-79`); `zero_copy_encoding` is on by default
(`crates/ferrous-core/src/settings.rs:220-221,266`). So "4K canvas, 1080p60 NVENC stream" — the
first-run recommendation on an NVIDIA 4K box — pays all of the above today. (The stock
`EncoderSettings` default is `libx264`, `settings.rs:92-104`, so the shape appears once the
recommendation or the user selects NVENC.)

**Why this is not §C1 of the old audit.** §C1 is about D1-B (compose *into* the slot) and was measured
to not help 3D. This is P0-6 ("compose at output resolution") being unreachable for in-process
encoders: it removes fill and copy **bytes** without changing the pass count or the slot protocol.

**Class:** **no-increase** (no new pass; strictly less fill, less copy traffic, less VRAM). The one
thing that *moves* is the resize on attach, which is already on the attach path.

**Proof (the row now exists — E14 below).**
```powershell
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k
# record from `pipe/frame`: `compose 3840x2160` (today) vs `compose 1920x1080` (after),
# `slot copies` 1.00 in both, work avg/p95, `vram encoder` ~140 MB vs ~65 MB, `vp blits` 1.00.
# The `encode:` line then prints the same numbers for the row.
pwsh -File tools/gpu-encode-budget.ps1 -Rows nvenc -Seconds 40    # 3D/VideoEncode on the app
```
**Accept:** `compose 1920x1080` while the only consumers are 1080p; work mean falls by ≥ the 4K fill
difference; `vram encoder` ≈ −75 MB; 3D and VideoEncode not higher; the file's SSIM/VMAF equal
(same encoder input, same pixels); no frame dropped. **Falsifier:** the encoder input pixels differ
(scaling moved from the VP to the compositor — they are different filters, see the fix below); or the
preview pane appearing/being hidden restarts the encoder so often that the pane stutters.

**Fix shape (medium, ~4–6 h).**
1. `zero_copy_config` takes the target compose size (computed the same way `compose_size` does) and
   sets `input` to it; `add_encoder`'s assertion becomes "input == the canvas the engine asked for".
2. `force_base`: replace `any_encoded` with "add the encoded outputs' `frame_size()` to `sizes`"
   (`:5304-5319`) so `compose_size` can pick the largest encoded size; keep `force_base` for
   every base-size consumer listed at `:5326-5336`.
3. When the compose target changes while a session is attached, re-attach it: stop the old session
   (it produces a keyframe on its first picture already, `encoder.rs:1177-1180`) and start a new one
   at the new input size. The engine already has the machinery to fail and restart an output
   (`fail_encoded_outputs`, `:9131-9158`); reuse it rather than inventing a resize path.
4. **Pixel note:** today the 4K→1080p scale is done by `VideoProcessorBlt`
   (`fabric.rs:471-490`); after the change it is done by the compositor's layer scaler
   (`gpu.rs` scale path) and the VP becomes a plain BGRA→NV12 convert at 1:1. Those are different
   filters, so this is a **picture change**: SSIM/VMAF against the same source is the gate
   (`docs/BENCHMARKS.md:29-45`). If the compositor's scaler is not good enough for the chosen
   filter, the fallback is to select the same filter for the compose scale
   (`output_scale_filter`, `engine/lib.rs:5203`) rather than to keep the 4K copy.

**Invariant at risk:** §7.9 (one composition feeds all outputs — still one); §7.8 (CPU fallback
unaffected); §7.4 (read back only what the frame needs — improved). GPU-BUDGET §3.5: no engine may
rise.

#### E2 status, 2026-12-08 — measured-first: the gate is the owner's run, and the fix is bigger than the 4–6 h estimate

**What landed this round: only the picture harness.** `render_bench` gained **`encode4kfile`**: the
`encode4k` shape (4K canvas, 1080p60 in-process NVENC, CBR 6000, p5) with a **file** output instead of
the UDP stream the row drains itself. That is the only way to compare E2's picture across builds —
today's run has no capturable output. Nothing that changes the pipeline landed: the measurement gate
has not been run, and re-reading the attach path turned the "cheapest correct shape" into a lifecycle
change (below).

**Before table — fill the measured column with the owner's run.** The model is in the table above;
these are the values the run must produce if E2's premise is still true. The third column is what the
fix must move them to.

| what the row prints | `encode4k` today (expected) | `encode` (1080p canvas, lower bound) | after E2 |
|---|---|---|---|
| `compose` | **3840×2160** (forced base) | 1920×1080 | **1920×1080** |
| `compose passes/frame` | 1.00 | 1.00 | 1.00 (unchanged — no new pass) |
| `slot copies/frame` | 1.00 | 1.00 | 1.00 (unchanged — one per group) |
| `canvas copies/frame` | 0.00 | 0.00 | 0.00 |
| `vp blits/frame` | 1.00 | 1.00 | 1.00 |
| `vram encoder` | **~99.6 MB** (3 BGRA × 33.18) | ~24.9 MB (3 × 8.29) | **~24.9 MB** |
| `vram nv12` | 12.4 MB (4 × 3.11) | 12.4 MB | 12.4 MB (output-sized already) |
| `work mean` | ~2.1 ms | lower by the fill difference | to be measured |
| `sessions` | 1 | 1 | 1 |

**Stop conditions (the audit's own falsifiers, now explicit).** If `encode4k` prints
`compose 1920x1080`, or `slot copies 0.00`, or `vram encoder ≈ 25 MB`, the premise is stale — stop and
re-read the pipeline. If `work mean(encode4k) − work mean(encode)` comes back under ~0.5 ms, say so and
stop: the compose fill is not the cost that dominates at this box's 2.1 ms frame, and E2's product case
is weaker than assumed. Report the 3D/VideoEncode split from `gpu-encode-budget.ps1` alongside; a
compose-fill change must not raise either.

**Why this is not the fix shape above.** Four findings from re-reading the attach path:

1. **The preview ring pins the canvas too.** `any_shared_wanted` (`engine/lib.rs:5600-5610`) forces
   base whenever the program/preview ring is requested, because "the ring is allocated at the canvas
   size, so the renderer must already be at its base for it". The shipping Qt shell shows the program
   preview through that ring, so with the pane visible **the canvas is base even without an encoder**.
   E2 therefore needs the ring allowed at the compose size — `shared_rings` allocation and generation
   retirement in `gpu.rs` (`:3962`, `:5597-5610`), the render lane's file (R2b in flight). Without
   that, E2 only helps with the preview pane hidden.
2. **The attach contract is "canvas == encoder input".** `add_gpu_encoder` asserts
   `config.input == (self.width, self.height)` and keys the group by `bgra(self.width, self.height)`
   (`gpu.rs:1878-1881`), and the engine's request handler explicitly restores base before attaching
   (`engine/lib.rs:5557-5568`). Attaching at a smaller target means computing that target *before* the
   attach with the same policy `compose_size` uses later — a second decision point that must not
   disagree with the first.
3. **A target change under a live session needs a re-attach, and that is the real cost.** The render
   loop copies `self.target` (canvas) into `g.slots[p.slot]` (encoder input size) with
   `copy_texture_to_texture` at `self.width/height` (`gpu.rs:2217-2233`); a resize under an attached
   session is a size mismatch, not a scale. Every base consumer appearing (preview pane, studio,
   transition, vcam, a Link, source watch, multiview, nested scene, an FFmpeg output that needs base)
   grows the target, so every such toggle must stop and restart each encoded output. For a stream that
   is a keyframe gap, for a recording a new segment (the join machinery exists), and **for a replay
   buffer it drops the buffered last N seconds** — a data loss caused by opening a preview pane. That
   is a product decision, not an implementation detail.
4. **The picture changes** (the VP's scaler is replaced by the compositor's layer scaler). The gate is
   SSIM/VMAF; the compositor's scaler may be worse, and the fallback in the fix above (select the same
   filter for the compose scale) is a shader change.

**Size.** Engine-only: the compose policy (encoded outputs join `sizes`, the encoder's input size pins
the target), the attach-time target + `zero_copy_config` input, and a re-attach path with a replay guard
(`fail_encoded_outputs` fails with a Device class and `plan_recovery` backs off 1–8 s, so it is not
reusable as-is) — **~150-250 lines + tests** in `engine/lib.rs`. Render lane: the preview ring at the
compose size (allocation + generation handling) — **~100-200 lines in `gpu.rs`**, or an explicit
product decision to keep base while the ring is requested (then E2 is a no-preview feature). No second
canvas texture and no second prefix/damage set: the single renderer resizes (`reconfigure` reallocates
the canvas and one prefix texture), so the cost is lifecycle, not VRAM. **~1.5-2 days, not 4-6 h.**

**What would make it land.** Answer (a) whether the preview ring may follow the compose size, and (b)
what a replay buffer does when the compose size changes (keep base while a replay is running, or accept
the restart). Then the engine half can land behind `FERROUS_COMPOSE_AT_OUTPUT=1` for the bench first —
the repo's existing A/B style (`FERROUS_NV12_FUSE`, `FERROUS_SKIP_VP_BLIT`) — so the before/after is
measurable on `encode4k` before any UI behaviour changes.

**Exact commands for the owner (counters, budget, picture).**

```powershell
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
# 1) the counters this finding is about (before, then after the change)
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k --json $env:TEMP\encode4k.json
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode  --json $env:TEMP\encode.json
# 2) 3D utilisation and the encode budget (nothing may rise; GPU-BUDGET's own harness)
pwsh -File tools/gpu-probe.ps1 -Launch                 # ferrous3d / ferrousAnyMax columns
pwsh -File tools/gpu-encode-budget.ps1 -Rows nvenc -Seconds 40
# 3) the picture: the file row (one run before the change, one after)
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4kfile
#    the row prints `encode4kfile: recording to <path>`; keep both paths for the ffmpeg pair
```

What each number must say is the table above plus: `encode4k`'s `encode:` section must become
**identical to `encode`'s** except for the base canvas in its shape line — same compose size, same
session, same slot copies, same VRAM, work mean within noise of the 1080p row. That is the strongest
acceptance and it needs no absolute threshold.

**Encoder-level picture comparison (the command to run after the change).**

```powershell
# both files are 1080p60 H.264 NVENC CBR 6000 of the same 10 s scene; only the scaler differs.
# Take each path from the run's `encode4kfile: recording to …` line (before, then after the change).
$before = "<path printed by the run before the change>"
$after  = "<path printed by the run after the change>"
ffmpeg -i $before -i $after -lavfi "[0:v]setpts=PTS-STARTPTS,format=yuv420p[a];[1:v]setpts=PTS-STARTPTS,format=yuv420p[b];[a][b]ssim=stats_file=ssim.log;[a][b]psnr" -f null -
ffmpeg -i $before -i $after -lavfi "[0:v]setpts=PTS-STARTPTS,format=yuv420p[a];[1:v]setpts=PTS-STARTPTS,format=yuv420p[b];[a][b]libvmaf=log_fmt=json:log_path=vmaf.json" -f null -
```

They are two different filters on the same source, so the pair is not bit-identical: report
`SSIM All`, `PSNR average` and `VMAF mean` and the two files' measured bitrates (CBR, so they must
match). A drop below ~0.98 SSIM / ~95 VMAF against the old picture is the signal to take the fix's
fallback (match the compose scale's filter to the VP's). The scene is procedural, so before-vs-after is
the practical reference; a quality-vs-source number needs a captured source file and is the
`docs/BENCHMARKS.md` §"Quality against the source" procedure, not this row.

**Decision:** measured gate first (owner), then the two product answers above. This lane did not change
the compose path; `encode4kfile` is the harness that makes the after-comparison possible, and it is
unrun here by design (GPU benches belong to the owner).

### E10. Two BGRA→NV12 conversions of the same picture when the canvas feeds both a zero-copy encoder and an NV12-taking output — **INSTRUMENTED, measured, not removed**

**Status 2026-12-08:** the duplicate is real and now visible per frame; it was **not** removed this
round, and the reason is the one the finding named: the two consumers need the converted surface at
different times and in different counts, and sharing it needs a fenced NV12 ring that lives in the
render lane's file (in flight). A row reproduces the shape, and a counter names each consumer.

**Where the two conversions are.**
1. **The compositor's NV12 pass** — `gpu.rs` `Nv12Pass`: one `y_tex`/`uv_tex` pair per compositor,
   written by two render passes per frame (`nv12_passes += 2`, `gpu.rs` `record`), then read back to
   CPU planes for the FFmpeg outputs that take NV12 (`VideoFrame.nv12`). Driven by the engine's
   `plan_nv12` + `compositor.set_nv12(true)`.
2. **The in-process encoder's ring** — `ferrous-nvenc` `fabric.rs` `Converter::convert`: one
   `VideoProcessorBlt` per group per frame (`vp blits`), from the copied BGRA canvas slot into an
   NV12 ring slot that the session registers with NVENC.

Both take the same composed BGRA canvas, at the same size, in the same frame. Neither is a fallback:
each serves a different consumer (FFmpeg process vs NVENC session).

**The counter.** `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG`'s summary line now ends with

```
| nv12 consumers/frame: encode 1.00, output 1.00, preview 0.00
```

(`encode` = the in-process encoder's own conversion fed this frame, `output` = the compositor's pass
serving FFmpeg/Link outputs, `preview` = that pass serving a JPEG/YUV Link; the UI preview reads BGRA
and never needs NV12). The raw pair the row already printed stays: `nv12 passes` (2 = Y+UV per pass)
and `vp blits` in `pipe/frame`.

**Before numbers, measured.** `render_bench -- 6 gpu encode-mixed` on the RTX 4070 Ti SUPER box
(1080p canvas, one in-process NVENC recording + one FFmpeg NVENC destination at 1080p):

```
pipe/frame: compose 1920x1080, nv12 passes 2.00, readbacks 2.00 (bgra 0.00), vp blits 1.00,
            slot copies 1.00 (1 groups, 1 consumers, 1 conversions), sessions 1,
            vram 88 MB (encoder 24 / nv12 45) + canvas 11 MB
nv12 consumers/frame: encode 1.00, output 1.00, preview 0.00
```

i.e. **two NV12 conversions of one picture per frame**, one surface each. The row is new
(`encode4kfile`'s sibling): it had to force the FFmpeg output onto the FFmpeg path with a custom
argument and onto a *hardware* encoder, because `libx264` needs planar `yuv420p` and would never take
the compositor's NV12 (a useful detail for anyone re-measuring: a software-encoder destination hides
the duplicate).

**Why it was not removed this round (the finding's third outcome).**
- The compositor's pass has **one** Y/UV pair and is read back one frame late (the pipelined
  read-back). The encoder's ring is **4 slots (live) / 12 (recording)** deep because NVENC holds
  pictures for look-ahead and B-frames, and a slot may only be rewritten after every session's cursor
  passes it. One converted surface cannot serve both without becoming a `pool`-deep ring; that is a
  new ring kind, and it is the render lane's `Nv12Pass`/canvas code (`gpu.rs`, in flight).
- The reverse hand-off (FFmpeg outputs read their NV12 back from the encoder's ring) would put a
  GPU→CPU read-back on a slot NVENC may still be reading, at a *different* time than the compositor's
  one-frame pipeline: a second async read-back path in `ferrous-nvenc` + the engine, with a lifetime
  the ring does not currently expose to non-session readers.
- A cached intermediate is exactly what this finding must not do: a second full-frame NV12 texture per
  consumer is VRAM that `docs/GPU-BUDGET.md` would charge, and it is a fourth surface, not a removed
  pass.

**Design that would land it (render lane).** Make `Nv12Pass` a ring of `pool` NV12 textures (one
shared NT handle per slot, the ring's claim/acquire/release + fence), and give `Conversions` a
`ConversionFormat::Nv12` key whose slots *are* those textures: `Session` registers them directly
(`encoder.rs` already registers a texture/handle), so the encoder skips its blit and the FFmpeg
outputs still read back the same pass. When no NV12-taking output exists the pass is off and the
encoder's own blit is the fallback — the counter would read `encode 1.00, output 1.00` with
`vp blits 0.00`, i.e. one conversion. Until that exists, the counter stays on so the duplicate cannot
be forgotten or mistaken for a new one.

### E14. The `encode4k` bench row — **DONE**

**What it is.** `render_bench` gained a scene next to `encode`: a **4K canvas** (3840×2160) with a
**1080p60 in-process NVENC stream** (`h264_nvenc`, p5, CBR 6000 kbps → the *live* profile: no
look-ahead, no multipass, a 4-picture NV12 pool). That is E2's shape, and until now no row produced
it: `4k` runs the FFmpeg path (which composes at 1080p, so it cannot show the forced base canvas) and
`encode` runs at a 1080p canvas (where base *is* the output size).

**How the output runs without a network.** `Target::Stream` over UDP to a socket the row binds and
drains itself (`StreamSink` in `render_bench.rs`): UDP has no handshake, so FFmpeg's mpegts output
keeps running for the whole measurement, and reading the datagrams means a full receive buffer can
never back-pressure the muxer. The transport is not part of the measured shape — every counter below
comes from the render thread.

**What it prints** (the standard `pipe/frame` line plus a row line built from the applied settings):

```
    pipe/frame: compose 3840x2160, compose passes 1.00, layer draws …, nv12 passes 0.00, …,
                canvas copies 0.00, slot copies 1.00 (1 groups, 1 consumers, 1 conversions, 0 dropped, 0 direct),
                readbacks 2.00 (bgra 1.00), … vp blits 1.00, encode submits 1.00, repeats …, sessions 1,
                vram 140 MB (encoder 100 / nv12 12 / spare …)
    encode: STREAM 3840x2160 -> 1920x1080 h264_nvenc p5, 60 fps, CBR 6000 kbps, live profile (zero copy)
            | compose 3840x2160, 1 session(s), 1.000 slot copy/frame, 0.000 canvas copy/frame,
              1.000 vp blit/frame, work mean 2.12 ms, vram encoder 99.6 MB / nv12 12.4 MB
```

Fields carried in `--json` (new `encode` section): `target`, `shape`, `sessions`, `compose{width,
height}`, `slotCopiesPerFrame`, `canvasCopiesPerFrame`, `vpBlitsPerFrame`, `vramMB{encoder,nv12}` —
alongside the existing `pipe` section (`passesPerFrame`, `copiesPerFrame`, `readbacksPerFrame`,
`vramMB`). The row's identity is also fixed in two other places: the main line now prints the *scene
name* (`encode4k`, not `4k`), and the JSON `scene` field likewise.

**Command.**
```powershell
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k --json $env:TEMP\encode4k.json
```
Compare with `-- 10 gpu encode` (1080p canvas, same fabric) and `-- 10 gpu 4k` (FFmpeg path, composes
at 1080p). **What E2 must move, and the only numbers that matter:** `compose` 3840×2160 → 1920×1080;
`slot copies` 1.00 unchanged (one per group); `vram encoder` ~99.6 MB → ~24.9 MB (the `vram` total
~140 MB → ~65 MB, `nv12` unchanged at 12.4); work mean and `compose GPU` fall; `vp blits` stays 1.00;
`sessions` stays 1; 3D not higher via `gpu-encode-budget.ps1 -Rows nvenc`.

**Picture capture (`encode4kfile`).** `-- 10 gpu encode4kfile` runs the same shape with a **file**
output and prints `encode4kfile: recording to <path>` — the before/after pair E2's SSIM/VMAF needs (the
UDP row cannot be captured). See §E2 for the comparison commands.

---

## 3. Rate control and quality (E11, and what the UI claims vs what the encoder gets)

### 3.1 What is actually configured (in-process, `encoder.rs:521-658`)

| knob | in-process NVENC | FFmpeg NVENC path (`args.rs:112-175`) | same? |
|---|---|---|---|
| preset | `preset_guid(p1..p7)` default p5 | `-preset p5` | ✅ |
| tuning | `tuningInfo = HIGH_QUALITY` (`:528-532`) | `-tune hq` | ✅ |
| CQ | `VBR`, `targetQuality = q`, bitrates 0 (`:563-568`) | `-rc vbr -cq q -b:v 0` | ✅ |
| CBR | `average=max=vbv=k*1000`, `vbvInitialDelay=k*1000` (`:550-556`) | `-rc cbr -b:v/-maxrate/-bufsize br` | ✅ (initial delay differs, see below) |
| VBR | `max = 1.5×`, `vbv = 2×` (`:557-562`) | `-maxrate 1.5× -bufsize 2×` | ✅ |
| AQ | spatial AQ on (`:579`) | `-spatial-aq 1` | ✅ |
| look-ahead | **8** (`lib.rs:160-174`, `:272-289`) | **20** for Quality/VBR recordings (`args.rs:153-158`) | ❌ |
| multipass | on for record, `fullres` at p6/p7 (`:585-595`) | `-multipass qres/fullres` | ✅ |
| B-frames | `e.b_frames.min(4)`, AV1 → 0 (`lib.rs:261-267`) | `-bf n` (also for AV1) | ✅ (NVENC AV1 has no B-frames either) |
| B-ref | HEVC only, `cfg.b_ref` (`:601-604`) | `-b_ref_mode middle` for HEVC **and AV1** | ~ |
| 10-bit internal | none | `-highbitdepth 1` for AV1 (`args.rs:167-171`) | ❌ |
| H.264 profile | not set (driver default) | `-profile:v high` | ~ **hypothesis** (NVENC's default is High; unverified here) |
| GOP | `gopLength` + `idrPeriod` (`:544`, `:609`, `:615`) | `-g gop -keyint_min gop` | ✅ |
| colour | BT.709 limited, VUI written (`:606-632`, `:715-724`) | `-color_* bt709 -color_range tv` | ✅ |

**Verdict:** the mapping is honest. The two gaps are E11.

### E11. The two paths are not the same encoder for the same settings, and nothing says so — **DONE**

**Status:** fixed on 2026-12-08. One struct (`ferrous_nvenc::AppliedConfig`) now holds every value a
session hands NVENC; `Session::initialize` fills `NV_ENC_CONFIG`/`NV_ENC_INITIALIZE_PARAMS` **from it**
instead of recomputing, the driver's limits are queried and applied there, and the same line is
logged and carried in the once-per-session report. The engine resolves the preset through the
catalog's one default, and the FFmpeg path clamps CQ/QP exactly as the in-process path does.

**The report table.** UI/settings → what the in-process NVENC receives → what the FFmpeg path passes
(the table rows are printed by `the_applied_table_matches_the_ui_for_every_profile_and_field` and
`the_ffmpeg_nvenc_arguments_for_the_three_profiles`; the numbers below are those runs). Settings used:
VBR 6000 / CQ 20 / CBR 6000, p5 (record row p7), keyframe 2 s, B-frames 2–3, 60 fps.

| profile | field | UI / setting | in-process applied (NVENC) | FFmpeg path |
|---|---|---|---|---|
| record | rate control | Quality (CQ) | mode `VBR`, `targetQuality=20`, average=max=0 | `-rc vbr -cq 20 -b:v 0` |
| record | bitrate / quality | quality 20 | no bitrate, CQ 20 | same |
| record | preset | p7 | `presetGUID` p7 | `-preset p7` |
| record | keyframe | 2 s | `gopLength=idrPeriod=120` = **2.00 s** | `-g 120 -keyint_min 120` |
| record | B-frames | 3 | `frameIntervalP=4` (= 3) | `-bf 3` |
| live | rate control | CBR 6000 | `CBR`, avg=max=VBV=initial=**6,000,000** | `-rc cbr -b:v 6000k -maxrate 6000k -bufsize 6000k` |
| live | bitrate | 6000 kbps | 6,000,000 bps, VBV 1.0 s, initial 1.00 s | same |
| live | preset | p5 | p5 | `-preset p5` |
| live | keyframe | 2 s | 120 = 2.00 s | `-g 120` |
| live | B-frames | 2 | `frameIntervalP=3` | `-bf 2` |
| replay | keyframe | 10 s, 5 s segment | **capped to 300 = 5.00 s** | `-g 600` — **not capped (owed)** |
| any | quality field | 0…63 (UI range) | CQ 0→1, 63→51; QP 0…51 | `-cq`/`-qp` clamped the same (fixed) |

**Divergences found and fixed.**
1. **The quality field was outside NVENC's range.** The UI allows 0…=63; the in-process path clamped
   to 1…=51 (CQ; 0 means "no target" to NVENC), while the FFmpeg path passed `-cq 0` (automatic!) and
   `-cq 60` (outside the option's range) straight through — so quality 0 meant *near-lossless*
   in-process and *no target* via FFmpeg. Fixed in `ferrous-encode/src/args.rs`: the FFmpeg path
   clamps `-cq` to 1…=51 and `-qp` to 0…=51, and `AppliedConfig` is the one place the in-process
   path does the same. Test: `nvenc_quality_is_clamped_to_the_driver_range`.
2. **The driver could lower the B-frames silently.** `frameIntervalP`, the NV12 pool and the packet
   `output_delay` were all computed from the *requested* count; `NV_ENC_CAPS_NUM_MAX_BFRAMES` was
   never queried. Now `initialize` asks, clamps the applied value, rebuilds the pool and reorder
   depth from it, and logs `asked N, driver max M` once. A capability query that *fails* now means
   "no limit" (`cap_opt` returns `Option`), not "0 B-frames" — the old `cap()` conflated them.
3. **Look-ahead on a GPU without it** got `enableLookahead=1` and a depth NVENC ignored. Now the
   same query (`SUPPORT_LOOKAHEAD`) turns it to 0, and the line says `look-ahead 0 frame(s) (this GPU
   has none)`.
4. **The preset was parsed with a silent fallback.** The engine parsed only `pN` and used p5 for
   anything else. It now resolves through `ferrous_encode::preset_number`, which shares the FFmpeg
   path's source (`catalog::default_preset`, "p5", so an empty preset means p5 on both paths —
   FFmpeg's own default would be p4) and *declines* the in-process path for a name it cannot parse
   (another vendor's, or a typo) instead of substituting one.
5. **The replay keyframe cap is in-process only.** `replay_with_gop` caps the GOP at the segment; the
   FFmpeg replay path kept the UI's `-g 600` for a 5 s segment, so its pieces could start mid-GOP.
   **Landed in that lane on 2026-12-08:** `ferrous_output::replay_keyframe_secs` caps it
   (`crates/ferrous-output/src/lib.rs:308`, used at `:576`, with the same values the in-process
   profile applies). The two paths now agree.
6. **CBR recordings**: the in-process record profile always enables look-ahead 8 (+ temporal AQ)
   while the FFmpeg path only adds `-rc-lookahead 20` for Quality/VBR — a documented difference
   (§3.1), now visible because the session line prints the applied look-ahead.

**Measured on this machine (hardware, no app).** The keyframe field is exact, not rounded:
`hardware_probe_keyframe_cadence_is_the_applied_gop` → **400 packets, IDR at [0, 120, 240, 360],
every 120 frames = 2.000 s at 60 fps** — so the "2.58 s" rounding does not happen on this path; it is
`seconds × fps` on both. The session's applied line from the same run:
`CBR 2000 kbps (max 2000, vbv 1.0 s, initial 1.00 s), p5, keyframe 120 frames = 2.00 s at 60 fps,
B-frames 2, look-ahead 0 frame(s), multipass off, hq tuning, 4-texture NV12 pool`. This GPU did not
lower 3 B-frames (no cap line), so its maximum is ≥3; the clamp is unit-tested with a maximum of 2.

**Tests.** `ferrous-nvenc`: one test per user-settable field, looped over record/live/replay
(`the_rate_control_…`, `the_bitrate_or_quality_…`, `the_preset_…`, `the_keyframe_interval_…`,
`the_b_frames_…`) plus `the_driver_limits_are_applied_and_reported_not_silent`,
`the_quality_field_is_clamped_to_the_nvenc_range`, and the table printer. `ferrous-encode`:
`the_in_process_preset_resolves_like_the_ffmpeg_one`, `nvenc_quality_is_clamped_to_the_driver_range`,
`the_ffmpeg_nvenc_arguments_for_the_three_profiles`. Hardware: the IDR cadence probe.

**Invariant at risk:** none; quality/consistency. The unpaid AV1 `-highbitdepth 1` difference from
§3.1 stays as documented (it needs a P010 path, GPU-BUDGET P2-3, needs-proof).

### 3.2 Keyframe handling (correct, for the record)

* The first picture of every session is forced IDR (`encoder.rs:1177-1180`); a join requests one
  (`gpu.rs:1686-1691`); a device rebuild requests one (`engine/lib.rs:9218-9230`); a static Link
  refreshes one per second (`:5258-5266`). Replay's GOP is capped at the segment
  (`lib.rs:246-258`). Nothing to fix.

---

## 4. Timing and sync (E1, E3, E12)

### E1. The elementary stream's video pts was 0.5 s late — **DONE, and corrected: latent, not user-visible**

**Status:** fixed in `crates/ferrous-output/src/es_mux.rs` on 2026-12-07; **severity corrected on
2026-12-08** after hardware evidence showed the shipped FFmpeg re-bases the offset away. The code
defect was real (the bytes we handed the muxer did start at 0.5 s); the "0.5 s lip-sync error in
every recording" conclusion below was not. Both facts, and the experiment that separates them, are
in this section.

**Evidence (the code).** `EsMux::ts` shifted **both** pts and dts by 45 000 ticks at 90 kHz = **0.5 s**:

```rust
// crates/ferrous-output/src/es_mux.rs:105 (before)
let to90 = |n: i64| (45_000 + n * 90_000 / fps).max(0) as u64;
```

The comment says it is there so decode times before the first frame stay positive
(`es_mux.rs:102-106`). The input's first pts is already zero (`encoder.rs:1223-1224` subtracts
`first_pts`), so the emitted video timeline started at **0.5 s**. The audio input is a separate FFmpeg
input whose timestamps start at 0 (`crates/ferrous-output/src/lib.rs:411-421`), and FFmpeg is spawned
without `-copyts` (`lib.rs:351-360`).

**What actually reaches the file (measured on hardware).** Four real zero-copy recordings from the
00:39Z session of `D:\soak\b2-12m-nvenc` (pre-fix build; its engine log says `encoding on the GPU
inside Ferrous Studio (zero copy)`, 12 NV12 inputs) all probe as:

```
19-39-22            video 0.000000 | audio -0.021000
19-40-22            video 0.000000 | audio -0.021000
19-39-22-vertical   video 0.000000 | audio -0.021000
19-40-22-vertical   video 0.000000 | audio -0.021000
```

The muxer, not us, decides this: the shipped bundled FFmpeg subtracts **each input's own
`start_time`** when `-copyts` is off. Our video input is an MPEG-TS whose first PTS is 0.5 s, so its
`start_time` is 0.5 s and FFmpeg re-bases it to 0 (and re-bases the audio, at 0, to 0 — so the two
still start together, with no audio dropped). Measured A/B with `ui-qt\build\ffmpeg.exe` and the
engine's exact arguments:

| input shape | first video pts in the output |
|---|---|
| a TS whose **own `start_time`** is 1.9 s (what our ES looks like) | **0.000000** |
| the same TS with **`-itsoffset 0.5`** on the input | **0.500000** |

**The audit's original reproduction was the second row, which is the wrong shape.** `-itsoffset`
shifts packets but not the demuxer's `start_time`, so it simulated an offset that survives re-basing —
something this pipeline cannot produce. That is how a latent defect became a High-severity claim.
The container-level "before/after" table the first version of this audit carried was derived from it
and has been removed.

**What the fix buys, honestly:** the emitted timeline is exact and no longer *depends* on FFmpeg
re-basing it. Any `-copyts` change, any consumer reading the ES itself (the MPEG-TS is also what a
future SRT/UDP path would hand on), or any FFmpeg build that preserves per-input start times would
have exposed the 0.5 s offset; the PCR was 0.45 s too. It also removes the false statement that the
video starts half a second after the audio from our own stream. Severity: **Low** — hygiene and
future-proofing, verified by the ES-level tests, not by a file-level symptom.

**Why it was not caught (both reasons still hold).** `OutputStats::av_drift_ms` compares *durations*
(`stats.rs:194-226`), which a constant offset cancels out of; and the muxer re-bases the offset, so no
file ever showed it. Only the PES timestamps do — which is why the tests assert those.

**Proof (the ES-level one, which is the discriminator).**
```powershell
cargo test -p ferrous-output es_mux     # the_first_picture_presents_at_zero_in_every_container,
                                        # b_frames_keep_an_exact_pts_and_a_clamped_dts
```
The container-level check is a regression guard, not a discriminator, and lives in
`tools/encode-probe.ps1` (`docs/archive/ENC-PROBE.md` §3 explains the tolerance choice there):
```powershell
ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 `
  -read_intervals "%+#1" "C:\path\to\recording.mkv"
```
On this FFmpeg it reads `0.000000` both before and after the fix; the audio reads `-0.021000` (AAC
priming) in both.

**Fix — landed.** Do not offset pts; clamp the decode time, which is the only one that can be
negative (`es_mux.rs:102-115`):
```rust
let to90 = |n: i64| (n * 90_000 / fps).max(0) as u64;      // pts stays exact
let pts90 = to90(pts as i64);
let dts90 = to90(dts.min(pts as i64)).min(pts90);          // dts clamped at 0, never past pts
```
`dts <= pts` and monotonic is all a PES needs. The first `delay` pictures get `dts == 0`, i.e. a
PTS-only PES header for picture 0 and then a non-decreasing DTS. The PCR stays derived from the
clamped DTS (`pcr_bytes(dts.saturating_sub(4_500))`), so it can never go negative either.

**Measured at the PES level, before → after** (real `es_mux.rs`, 60 fps, 2 B-frames, decode order
0,3,1,2,…):

| picture | in pts/dts | before: PES pts / dts | after: PES pts / dts |
|---|---|---|---|
| 0 | 0 / −2 | **45 000 (0.500 s)** / 42 000 (0.467 s) | **0 / 0 (PTS-only)** |
| 1 | 3 / −1 | 49 500 / 43 500 | 4 500 (0.050 s) / 0 |
| 2 | 1 / 0 | 46 500 / 45 000 | 1 500 (0.017 s) / 0 |
| 3 | 2 / 1 | 48 000 / 46 500 | 3 000 (0.033 s) / 1 500 |

and end to end, the engine's two inputs (the wrapped ES + a `-f f32le` PCM input, `-c:v copy`) muxed
to each container **with the PATH FFmpeg (8.x)**, which does not re-base per input:

| container | PATH ffmpeg, input with a real 0.5 s `start_time` | PATH ffmpeg, same input via `-itsoffset` (the wrong shape) |
|---|---|---|
| `matroska` (file) | **`video 0.000000`**, `audio 0.000000` | `video 0.500000`, `audio 0.000000` |
| `flv` (live) | **`video 0.021000`**, `audio 0.000000` | `video 0.500000`, `audio 0.000000` |

The first column is what our pipeline produces (a TS whose own `start_time` is 0.5 s): **both builds
re-base it to zero**, which is why the hardware recordings read 0.000000. The second column is the
shape the audit's first reproduction used by mistake. The 21 ms on FLV is one AAC frame of encoder
delay (1024/48 000 s) that the muxer uses to align the streams — not our offset.

**Tests added** (`crates/ferrous-output/src/es_mux.rs`, CPU only):
- `the_first_picture_presents_at_zero_in_every_container` — TS for H.264 and HEVC, IVF for AV1; the
  first pts is 0 and explicitly not 45 000. This is the discriminator for E1.
- `b_frames_keep_an_exact_pts_and_a_clamped_dts` — exact pts, `dts >= 0`, `dts <= pts`, non-decreasing.
- `video_and_audio_start_together_in_a_file_and_in_a_stream` — the two-input mux above, for matroska
  and FLV; skips when FFmpeg is absent (same pattern as the existing tests). On the bundled FFmpeg it
  passes before *and* after the fix, for the reason in this section — keep it as the container-level
  regression guard, not as E1's proof.
- the existing `b_frames_keep_their_timing` (real x264 output) is unchanged and still passes: it is
  the gate that the clamp did not break B-frame decode order.

**Invariant at risk:** none of §7; this must not break B-frame timing (the test above).

### E3. Stop drops the encoder's tail — **DONE**

**Status:** fixed in `crates/ferrous-nvenc` (`share.rs`, `encoder.rs`) and the engine's stop paths on
2026-12-07. The tail now reaches the muxer, the bitstreams are emptied before teardown, and every
wait is bounded (`FLUSH_BOUND`, 1 s). No change to `ferrous-output/src/lib.rs` was needed: the stop
path waits for the flush **before** it calls `stop_report`, so the output's own `closed` flag is not
what refuses the tail.

**Evidence (the ordering was the whole bug).**
1. `stop_recording` dropped the lease, which only sets an `AtomicBool` (`engine/lib.rs:3389`).
2. The drain thread broke as soon as it *polled* the flag and called `consumer.detach()`
   (old `engine/lib.rs:1995-2017`).
3. `detach` closed the hub when the last consumer left (`share.rs:646-672`), and `publish` returned
   `false` when closed (`share.rs:621-627`).
4. The encoder worker still had `pool − 1` pictures in NVENC (look-ahead 8 + B-frames 3). It sent
   EOS and collected them (`encoder.rs:1263-1278`), but every collect called the sink, which refused,
   so `collect_one` set `ended` and `while has_pending() && !ended` **exited at once**.
5. `Worker::drop` then destroyed bitstream buffers that still held uncollected pictures
   (`encoder.rs:1298-1302`).

**Cost.** Up to `pool − 1` = **12 pictures** (0.13–0.2 s at 60 fps) never reached the muxer: the
file's video ended before its audio, and the last ~0.2 s of a zero-copy stream was never sent.
`last_stop.frames` counts what reached the muxer, so it agreed with the file while being ~12 frames
short of what the encoder produced.

This is zero-copy only. The FFmpeg path's "video short of audio" (the sibling audit's R-1/R-2, from
untimestamped raw pipes) is a different mechanism; do not merge the two fixes or the two symptoms.

**Fix — landed.**
1. **`share.rs`**: `ConsumerHub::finish(id)` marks the hub *finishing* and asks the encoder to flush
   **without closing the queues** — but only when no *other* consumer is still running (one that has
   itself asked to stop no longer counts, so several outputs stopping together, as `Engine::drop`
   does, still flush exactly once). `Consumer::finish()` is that call per consumer and returns
   whether the session was finished.
2. **`share.rs`**: `Consumer::drain_until_end(stop, bound, sink)` is the whole stop protocol, kept
   in the crate that owns the hub so it is testable without a GPU: drain, on the lease call `finish`,
   keep receiving the flush, end when **the producer is dead *and* the queue is empty** (liveness
   alone drops the tail — the producer publishes its last pictures just before it exits), or at
   `FLUSH_BOUND`. A consumer that is not the last one takes what is queued and returns `Detached`.
3. **`encoder.rs`**: `flush()` now runs `flush_pending(pending, collect)` — a loop with **no early
   exit**, in particular not on `ended`: a refused packet is still unlocked, released and unmapped,
   so the bitstreams are empty before the session is destroyed. An incomplete flush (a driver error,
   no progress) is logged with the count it reached and returned; `Worker::drop` logs an error if it
   ever sees outstanding pictures. The `ended` path in `run_jobs` now flushes too.
4. **`engine/lib.rs`**: `spawn_packet_drain` returns `(stop, done)` and the `EncoderLease` carries
   `done`; `release_encoder_leases`/`release_all_encoder_leases` return the released outputs' flags.
   `wait_for_encoder_flush` is awaited on the **helper** thread before `stop_report()` in
   `stop_recording` (main + vertical), `stop_streaming` (main + every destination), `stop_replay`
   (main + vertical), and once for all leases at the top of `Engine::drop` — so a quit does not lose
   the tail either. The rendering thread is never involved.

**The bound.** `ferrous_nvenc::share::FLUSH_BOUND` = **1 s** (plus one `DRAIN_POLL` = 25 ms for the
waiter). The flush is ~12 locked bitstreams on the encoder's own thread (single-digit ms), so 1 s is
~100× margin. **If it expires:** the drain returns `DrainOutcome::TimedOut`, logs
`GPU encoder drain (<label>): the session did not finish its flush within 1000 ms; the last pictures
it held are not in this output`, detaches (which closes the hub), and the stop proceeds exactly as
before E3 — without the tail. `wait_for_encoder_flush` logs its own warning and returns `false`, and
the caller stops the output anyway. Nothing blocks longer than the bound: the drain thread waits at
most 1 s, the stop helper at most 1.025 s, and the render thread never waits at all (it keeps
`is_alive()` true while the hub is open, so it retains the session instead of joining it before the
worker has exited).

**Tests added.**
- `crates/ferrous-nvenc/src/share.rs` — a synthetic encoder (`FlushingEncoder`) that holds N
  pictures, publishes them from its own thread on `stop_async` (the EOS flush) and only then reports
  itself dead:
  * `a_stop_takes_the_encoders_flush_before_it_detaches`: 2 pictures in flight + 12 held; stop issued
    first; asserts all 14 arrive in order, `refused == 0` (the hub was **not** closed before the
    flush), the session was finished exactly once, and the hub only closes at the end.
  * `a_consumer_that_is_not_the_last_does_not_finish_the_session`: the first of two consumers neither
    flushes nor closes the session; the last one does, and gets the tail.
  * `two_consumers_stopping_together_still_flush_once_and_both_get_the_tail`: the `Engine::drop`
    shape — one flush, and both shared outputs receive the tail.
  * `a_stalled_encoder_still_lets_the_stop_return_inside_the_bound`: `TimedOut` after the bound,
    under 1 s, session still closed afterwards.
  * `a_stop_after_the_producer_ended_returns_at_once`: no waiting when there is nothing to flush.
  * `a_refusing_sink_ends_the_drain_without_waiting_for_the_bound`: an output that died (FFmpeg gone)
    ends the drain at once instead of sitting out the flush bound.
- `crates/ferrous-nvenc/src/encoder.rs` — the flush rule on the real `Submissions`: all four
  in-flight pictures are collected after the sink refused one; a collector that cannot progress and
  a driver error both stop the loop and report the count left.
- `crates/ferrous-engine/src/lib.rs` — the updated lease test now also asserts the `done` flag, i.e.
  that a stop path waiting for the tail is released only after the drain finished.

**Invariant at risk:** §7.1 (nothing new on the render thread: the waits are on the drain and stop
helper threads; `Engine::drop` may take up to the bound once, at shutdown), §7.2 (queues stay
bounded; the flush writes into the same bounded queue), §7.3 (the flush runs on the encoder thread
and the drain still only consumes packets).

**Follow-up, deliberately not done:** during the ≤1 s flush the render thread still copies the canvas
into the slot for a *finishing* session and then discards it (`gpu.rs:6119-6136`), because
`SessionGroup::is_alive()` stays true (it must, or `retain_live_encoder_groups` would join the
flushing worker on the render thread). Fixing that needs a `feedable()` predicate in
`crates/ferrous-render/src/gpu.rs`, which belongs to the render-pipeline lane's file; the cost is at
most a few frames of a copy during a stop.

### E12. `last_stop` after a recovered+joined recording describes the last segment — **DONE**

**Evidence (original).** `stop_recording` stored the report before the join, and the join ran
afterwards on the same thread, producing a new file (`join_finished_recording`). A file report's
`bytes_written` was read from the last segment's path, so after a recovery the UI's
"RECORD stopped · X MB" was the last segment's size and `frames`/`elapsed` were that segment's.

**Fix — landed 2026-12-08.**
* `ferrous-output/src/join.rs`: `JoinOutcome` gains `frames` (the summed video packets of the
  segments; a `-c copy` join keeps every one) and `bytes` (the joined file's size on disk).
  `SegmentProbe` counts the video stream's packets while it is already probing for duration.
* `ferrous-engine/src/lib.rs`: `joined_stop_report` rewrites `bytes_written`, `frames_written` and
  `elapsed` from the joined file and keeps every other field as it was; `apply_joined_totals` writes
  it into the stored `record_last_stop` (or `record_vertical_last_stop`), and
  `join_finished_recording` re-emits the terminal `Recording saved: <joined file>` event (when the
  stop was clean) plus a join event naming the segment count, frames and bytes.

**Per-segment view.** The original segments are never modified or removed — they stay the record of
each segment. No per-segment stop report survives the rewrite (only the last segment's was ever
stored), so the joined totals are the honest summary and the files are the per-segment detail.

**Tests.** `ferrous-engine` lib (`joined_report_tests`): the totals are replaced while
`status`/`error`/`bytes_piped`/`drift_ms`/`audio_chunks_dropped` and E4's
`packets_dropped`/`gap_note` are preserved; the main and vertical slots update independently; and a
real two-segment join (built the way `join.rs`'s tests build segments) reports the joined file's
`bytes` and every video packet. `ferrous-output`'s three-segment join test asserts the outcome's
`frames`/`bytes`.

---

## 5. Failure handling (E4, E6, plus what is already right)

### What is already right (do not rebuild)

* Disk full: FFmpeg's line is ingested, classified `Disk`, and the `PERMANENT` list stops the retry
  (`stats.rs:451-509`, `recovery.rs:83-132`); the late-line upgrade path
  (`stats.rs:422-442`) makes the class right even when the writer's "FFmpeg stopped accepting video"
  lands first. Tested (`lib.rs:2200`).
* Cancellation: the token is checked before the probe, before the spawn and after it, and a cancelled
  start kills FFmpeg, waits and removes only what it created (`lib.rs:740-799`).
* Device loss: the session is failed into M3's restart, which opens a new segment and a new IDR
  (`engine/lib.rs:9131-9158`, `:4804-4823`).
* The drain thread, not the render thread, does the blocking muxer send (`engine/lib.rs:1984-2023`).

### E4. A slow sink silently drops encoded packets for a file, and nothing reports it — **fixed 2026-12-08**

**Fixed 2026-12-08.** The counter is no longer orphaned: `OutputStats::set_packets_dropped` takes
`Consumer::dropped` from the engine's packet drain (`stats.rs:391-400`, monotonic, `fetch_max`),
`StopReport` carries `packets_dropped` and a `gap_note`, and `StopOutcome` adds `stopped-with-gaps`
(`lifecycle.rs:140-160`, `:227`, `:264`). The stop line prints `outcome=` and `packets_dropped=`
(`lib.rs:987-1026`), `ferrous_outputs_get_json` exposes it live and in `last_stop` (`outputs.rs:1155-1167`,
`:1219-1246`), and `tools/encode-probe.ps1` gates it (see `docs/archive/ENC-PROBE.md`). Test:
`the_dropped_packet_counter_only_grows` (`stats.rs:997`); the end-to-end refusal case is
`a_sink_that_refuses_every_nth_packet_reports_exactly_that_many_packets_dropped` (`lib.rs:4419`). The
2026-12-07 description below is kept.

**Evidence.**
- Per output: queue 8 (live) / **32** (file), policy `DropOldest` (live) / **`DropNewest`** (file)
  (`engine/lib.rs:2040-2047`); `EncoderGroupOptions::new` defaults to 16 (`gpu.rs:796-803`).
- `ConsumerSlot::push` drops and counts without blocking (`share.rs:323-342`); `Consumer::dropped()`
  exposes the count (`share.rs:437`), and **no engine or render code reads it** (grep: only tests and
  a `Debug` impl).
- The 5 s session line prints frames/repeats/held/skipped/bytes and the ring's `feed_refused`, but not
  the consumer's `dropped` (`gpu.rs:1917-1934`).

**Cost.** A file muxer that stalls for >32 × 1/fps (0.53 s at 60 fps — a slow NAS, an antivirus scan,
a full-to-slow disk) loses packets in the middle of a GOP. Because later P/B frames reference the
missing one, the file decodes as garbage from the drop until the next IDR (≤2 s at the default GOP)
— and `StopReport.status` is `stopped` with no error, so the UI says the recording is fine.

**Proof.** Unit-level: `share.rs:1030-1080` already tests the drop policy. End-to-end: point the
recording folder at a slow volume, or use the repo's `fake_muxer` pattern
(`crates/ferrous-output/src/lib.rs:2181-2199`) to make a muxer that sleeps 1 s per packet, record 10 s,
then decode and count corrupt frames. Alternatively just set the capacity to 2 and record a moving
scene (2 packets of slack makes the drop happen immediately).

**Fix (~20 lines for reporting, ~30 for the policy).**
1. Report it: fold `consumer.dropped()` into `OutputStats` at the drain thread's 25 ms poll and into
   the log line — one number that says "this file has holes".
2. Policy: for a **non-live** target, do not drop. Either (a) block `publish`'s caller when the queue
   is full — safe, because the caller is the encoder worker thread, not the render thread — with a
   deadline after which the output fails as `Disk`; or (b) keep dropping but fail the output on the
   first drop ("the disk could not keep up: N encoded packets were lost; the file has a gap"). (b) is
   20 lines and is honest; (a) is better for the user and still bounded by the same deadline that
   `PacketSink::send` already uses (2 s, `lib.rs:730-735`).

**Invariant at risk:** §7.2 (bounded queues) — (a) must keep the deadline so the encoder cannot hang
forever. §7.1 unaffected.

### Session health is never checked (new, `Hypothesis` only in its blast radius)

`GpuEncoder` sets `Stats.failed` and exits its thread on any encode error
(`encoder.rs:993-1004`, `:1001-1003`); `Stats.failed` is read nowhere in the engine or render crates
(grep). `Output::is_running` only watches FFmpeg (`lib.rs:1179-1197`), and the drain thread blocks on
its 25 ms `recv_timeout` forever if the encoder died (`engine/lib.rs:1995-2012`). So a mid-recording
NVENC failure leaves the output "running", the UI green, and the file ending at the failure.

**Proof.** Inject an encode failure (a debug hook, or `FERROUS_SKIP_VP_BLIT` variants are not enough —
a real `nvEncEncodePicture` failure needs a driver-level injection). Cheaper: unit-test the path by
failing the sink/hub; or add a `FERROUS_NVENC_FAIL_AFTER=<frames>` debug switch (5 lines).
**Fix:** the drain thread checks `attachment.stats.failed` on each timeout and, when set, reports
`FailureClass::Encoder` with `stats.error` on the output — ~15 lines. Rank with E4's reporting work.

---

## 6. Start/stop latency (E7, E8, E13, E5)

### 6.1 What a start actually costs (measured where possible)

| step | where | cost |
|---|---|---|
| `probe_input_queue_option` — one whole FFmpeg process, once per app run | `lib.rs:293-324` | ~100–200 ms (**hypothesis**, unmeasured; it is a full `ffmpeg -f lavfi … -f null -`) |
| attach wait: 25 ms slices, up to 3 s | `engine/lib.rs:2068-2093` | one render frame (16.7 ms) typically |
| NVENC open + init + pool + bitstreams + thread, **on the render thread** | `encoder.rs:223-341` | 10.7–11.0 ms live / 24.6–26.9 ms record (`REBUILD-PROGRESS.md:102`); 4K allocates 13 × 12.4 MB |
| FFmpeg spawn (ES mux input, mpegts/ivf) | `lib.rs:772-780` | ~50–150 ms, overlapped with the engine's first frame |
| first packet: look-ahead holds it back | `lib.rs:160-174` / `args.rs:153-158` | 8 frames (133 ms) in-process; **20 frames (333 ms)** through FFmpeg (Quality/VBR recordings only) |
| first *displayed* frame on a stream | `STREAM-PROBE.md:53` | 420 ms (libx264 720p30 loopback: FFmpeg + x264 init + RTMP handshake) |

So "a start takes seconds" has no single cause today: the biggest single non-overlapping item is
E13 (a process spawn) plus, for the FFmpeg path with a Quality recording, a 20-frame look-ahead.
Nothing here is a seconds-long stall except the *wait* when the render thread is busy — and E5 is what
makes it long when several outputs start at once.

### 6.2 What makes a stop take 17 s

`STOP_BOUND = 17 s` is exactly `STOP_GRACE` (15 s, how long Stop waits for FFmpeg to exit before
killing it, `lib.rs:526-529`, `:1344-1355`) + `STOP_JOIN_GRACE` (2 s, how long it then waits for its
writer threads, `:533-536`, `:1351-1363`). It is a **worst case**, not a measurement: no log in this
tree records an actual stop duration (grep: no `stop_ms` anywhere), and
`docs/archive/wip/ui-parity/OUTPUT-LIFECYCLE.md:14` presents it as the bound the shell shows.

The only way to reach the 15 s is `Ok(None)` from `try_wait` for 15 s, i.e. FFmpeg not exiting. For a
file muxer on a local disk that is pathological; for a **stream** it is normal after a network drop
because FFmpeg is spawned with **no socket timeout** (E7). So the honest statement is: *the bound is
reached only by the network path, and that path is guaranteed to reach it.*

### E7. No socket timeout on stream targets — **DONE**

**Status:** fixed on 2026-12-08. `ferrous-output` now gives every live target FFmpeg's
`-rw_timeout` (3 000 000 µs) and bounds its stop with the stream grace instead of the file's 15 s
finalise grace. No file/replay target's arguments or stop bound changed.

**Verified on the bundled FFmpeg (`ui-qt\build\ffmpeg.exe`, N-129398):** `-rw_timeout` is an AVIO
option that applies to an output protocol (`-h full`: "Timeout for IO operations (in
microseconds)"). A local TCP listener that accepts and then stops reading produced:

| run | result |
|---|---|
| `-rw_timeout 3000000`, output `tcp://127.0.0.1:19361` | FFmpeg exited after **3.15 s**, `Error number -138` (ETIMEDOUT), no kill |
| no flag (default `0`) | writes block for the OS TCP timeout (the audit's original 15 s-kill story) |

**Value: 3 s.** It sits below the writer's `STALL_BOUND` (5 s), so a blocked socket is normally ended
by FFmpeg itself and the engine classifies it `Network` and reconnects (1 s backoff, next keyframe);
the watchdog stays the backstop for a muxer that ignores the option. It is above a normal TCP
retransmission / Wi-Fi retry burst, so a short hiccup is absorbed by the kernel and the stream
continues. A stall longer than 3 s **ends the stream** (FFmpeg's write fails) rather than hanging the
stop — the trade is deliberate: a picture that has been dead for 3 s does not recover by itself, and
the reconnect's keyframe is better than a frozen stream.

**Stop bounds.**

| target | before | after |
|---|---|---|
| healthy stream | FFmpeg exits on EOF (~0.1–0.5 s) | unchanged |
| dead stream | waited out `STOP_GRACE` = **15 s**, killed (release; 1.5 s under `cfg(test)`) | FFmpeg's socket timeout ≈ **3 s**, then stop is immediate; backstop kill at `STREAM_STOP_GRACE` = **4 s** |
| file / replay | `STOP_GRACE` 15 s | **unchanged** (`stop_grace_for` returns `STOP_GRACE`) |

**What the log says.** `output stop: … ended=socket-timeout` plus `the stream's network I/O ended it
(FFmpeg -rw_timeout 3000 ms bounds a blocked socket); the connection was dead, so Stop did not wait
out the kill`; the report error carries the same note after FFmpeg's own message. A backstop kill
says `ended=killed … killed (last resort)` and names the stream grace. A healthy stream says
`ended=exited` and nothing else.

**Tests** (`ferrous-output`): `a_dead_stream_is_ended_by_the_socket_timeout_not_the_kill` (local TCP
listener accepts and stops reading; high-entropy frames fill the buffers; the stream ends within
`STREAM_IO_TIMEOUT + 6 s`, the report names the timeout, not the kill), `a_healthy_stream_stops_promptly`
(a draining local listener; clean stop < 3 s), `a_file_target_keeps_its_grace_and_never_gets_a_socket_timeout`
(no `-rw_timeout` in a file's args; `stop_grace_for(File/Replay) == STOP_GRACE`; a real recording keeps
its bytes and stops inside the file grace), `the_stop_line_names_the_socket_path_instead_of_the_kill`.

### E12. `last_stop` after a recovered+joined recording describes the last segment — **DONE**

**Status:** fixed on 2026-12-08 in `ferrous-output` (`JoinOutcome` now carries the joined file's
`frames` and `bytes`) and the engine (`joined_stop_report` / `apply_joined_totals`, called from
`join_finished_recording`). See §4 (E12) for the shape and tests.

### E8. `Engine::drop` finalises outputs serially on the caller's thread — **DONE**

**Status:** fixed on 2026-12-08 in `crates/ferrous-engine/src/lib.rs` (`Engine::drop` and the stop
helpers only). Quitting costs one bound for every output instead of one per output, and the vertical
companion is finalised like any other output.

**Evidence (the original path).** `impl Drop for Engine` stopped the vertical replay, then the replay,
then the recording — each `stop()` is `stop_report()`, fully synchronous, up to `STOP_BOUND` (17 s)
each. The **vertical recording was not in that list at all**: it was finalised only when `Shared`
dropped its `Outputs` (`Output::drop` → `stop_report`), i.e. after the render thread joined and on
whichever thread dropped the last `Arc`, with no lease wait and no deadline (the sibling audit's L-1).

**Cost (original).** Up to **51 s** for a recording + two replay rings, **68 s** with the vertical
companion and a stream, on the caller's thread — the "app takes ages to close" case. A muxer that
never finishes held the whole quit for its own grace.

**Fix — landed.**
1. **One bound for all, not one each.** `QUIT_BOUND` = `ferrous_output::STOP_BOUND` + 500 ms
   (17.5 s in a release build, 2.5 s under `cfg(test)`). Every output finalises on its own thread via
   `run_bounded`, which waits for all of them with a single deadline.
2. **The vertical companion is a first-class output.** `take_quit_work` drains `record`,
   `record_vertical`, `stream`, `extras`, `replay` and `replay_vertical` out of `Outputs` in one lock
   (plus the virtual camera, whose worker is joined after the outputs). The list is what the E3 flush
   wait already covers, so the vertical file gets its encoder tail too.
3. **The bound is a ceiling, not a wait.** Outputs that finish early return at once
   (`a_quit_that_finishes_early_does_not_wait_for_the_bound`).
4. **Nothing outlives the process.** When the bound expires, the outputs that have not finished are
   terminated **by pid** (their FFmpeg muxer, `terminate_process` → `TerminateProcess`), their threads
   are detached, and the shutdown line reports how many. **What is lost on expiry:** the file ends at
   the last packet written — truncated, never deleted; a replay ring whose muxer was terminated keeps
   its generation directory (deleting it would destroy what is recoverable). A truncated file beats a
   hang, and this is the only path that truncates. The pid is captured before the stop starts;
   `stop_report` already kills the child at its own 15 s grace, so an expired bound may target a pid
   that is gone (where `OpenProcess` fails and nothing happens) — Windows does not recycle a pid
   inside that 2.5 s window.
5. **Ordering.** `shared.stop` is set first (the render loop stops composing and pushing), then the
   E3 encoder-flush wait (≤ 1.025 s), then the concurrent finalise, then the render-thread join.

**What the user now sees on quit.** The `ferrous_destroy` call returns in one stop's time: sub-second
on a healthy box, at most 17.5 s + ~1 s with a wedged muxer — and in that case the log says
`engine shutdown: N output(s) finalised, M terminated after the 17500 ms quit bound` with one
`quit: terminated muxer pid …` line per kill. No `ffmpeg.exe` survives the process. Before, the same
box with three outputs could block ~51 s and the vertical file was finalised with no bound at all.

**Tests** (`crates/ferrous-engine/src/lib.rs`, `mod quit_tests`):
- `a_quit_finalises_outputs_concurrently_against_one_bound` — four jobs that each block 600 ms, bound
  150 ms: wall time is ≥ the bound and **< 900 ms**, not 4 × 150 ms and not 4 × 600 ms; all four are
  terminated. This is the wall-time assertion the finding asked for.
- `a_quit_that_finishes_early_does_not_wait_for_the_bound` — four 10 ms jobs, 2 s bound: returns in
  < 500 ms, nothing terminated.
- `an_expired_bound_terminates_exactly_the_outputs_that_did_not_finish` — two fast and two blocking
  jobs: terminated = 2 and the pids are exactly the blocking ones.
- `the_quit_takes_the_vertical_companion_and_finalises_it` — two **real** FFmpeg outputs (main +
  vertical) in `Outputs`: `take_quit_work` yields `["recording", "vertical recording"]`, and
  `finalise_outputs` leaves both files non-empty with `finished = 2`.
- `the_quit_bound_is_one_stop_bound_plus_a_margin` — the bound's shape.
* Skipped automatically when this machine has no FFmpeg (the same pattern as `ferrous-output`'s own
  output tests).
* Verified: `cargo test -p ferrous-engine --lib` → **118 passed**; `cargo test -p ferrous-nvenc` →
  **67 passed, 4 ignored** (the hardware probes); clippy clean on both; `rustfmt --check` clean.

**Invariant at risk:** §7.1 (the render thread is not involved: it is joined after the outputs, and
the waits are on the quitting thread and the stop threads).

### E13. The first output start probes FFmpeg with a whole process — **DONE (the encoder probe); one piece owed to `ferrous-output`**

**Status:** fixed on 2026-12-08 in `ferrous-encode` (cached, single-flight, background probe) and the
engine's startup/start path. **Both halves are done**: the encoder probe runs at engine start, and
the `-thread_queue_size` probe (private to `ferrous-output`) is cached by binary fingerprint and
prewarmed at engine start too (see the fix below).

**Measured on this machine (`hardware_probe_ffmpeg_probe_cost -- --ignored --nocapture`).**
`ferrous_encode::probe` lists `-encoders` and runs one real test encode per candidate:

| step | cold | warm |
|---|---|---|
| `ffmpeg -version` | 24.1 ms | — |
| encoder probe (11 working / 10 failed) | **1224 ms** | **1143 ms** |
| **start path, cached read** (stat + mutex) | **96 µs** while the probe runs | **190 µs** after |

The `-thread_queue_size` probe (`ferrous-output`, one process) measured separately: **23 ms cold,
16 ms warm** — 50-70× smaller than the encoder probe, and still on the first start.

**Fix — landed (the 1.2 s one).**
1. `ferrous-encode/src/probe.rs`: `Fingerprint` = canonical path + length + mtime; a process-wide
   single-entry cache holds one `ProbeHandle` per binary. `probe_async()` starts it on a named
   `ffmpeg-probe` thread (or joins the one already running), `ProbeHandle::wait(bound)` is bounded,
   `cached_probe()` returns the verdict **without starting or waiting**, and `PROBE_WAIT` = 2 s is
   the bound for callers that need it now.
2. `Engine::start` kicks `probe_async` once, at launch.
3. `start_output_on` reads `cached_probe` at the top: when the verdict is already there and the
   chosen encoder is **not even listed** by this FFmpeg build, the start fails at once with the
   binary's version and "choose another encoder" — instead of spawning a muxer that cannot encode.
   Only that definitive negative is acted on: a *failed test encode* may be the GPU being busy with
   another encoder (or the NVENC session limit), so it is left to the output's own start.
4. **The bound and what the UI shows meanwhile:** the start path waits **0 ms** — that is the point
   of the change: a first Go Live after launch costs the same as the second, because the probe was
   paid at launch in the background. A caller that genuinely needs the verdict (the settings panel's
   encoder list, autotune) uses `probe_wait(PROBE_WAIT)` and keeps its existing "running" state
   (`ProbeState::Running` in `settings_ui`) if the 2 s expires; the verdict lands in the background
   and the next read is a cache hit.

**Proof.** The table above: the cold/warm cost of the probe, and the ~0.1 ms the start path pays
instead. Unit tests (`ferrous-encode`, `probe::cache_tests`): one probe per binary however many
callers (`Arc::ptr_eq`, one run), a replaced binary (size/mtime) is probed again while a cached read
starts nothing, the wait stops at its bound (40 ms → `None`, then the verdict), and only "not listed"
is definitive. The cache is keyed by fingerprint, so an FFmpeg update invalidates it; the verdict
carries the version string for the log.

**Owed to the `ferrous-output` lane — DONE 2026-12-08.** `probe_input_queue_option`
(`crates/ferrous-output/src/lib.rs`) used to run one FFmpeg process inline in `Output::start_with`
on the first start of the process, cached by path only.

* **Cache shape.** `QueueOptFingerprint` = canonical path + length + mtime (the same shape as
  `ferrous_encode::probe::Fingerprint`), one process-wide entry, single-flight (the cache mutex is
  held across the one process). A binary replaced in place is probed again.
* **Key = binary only on purpose.** `-thread_queue_size` acceptance is a property of the binary's
  option parser: one option table decides it for every input (raw video, the wrapped ES and the
  audio TCP input alike), so nothing target-dependent is cached.
* **Start path = read, never wait.** `use_cached_input_queue_option` stats the binary and reads the
  entry; on a miss it keeps the historical "assume accepted" for that start and kicks the probe in
  the background (no blocking). `Engine::start` now calls `prewarm_ffmpeg(&ffmpeg)` next to
  `probe_async`, so the normal first start is a cache hit.
* **Measured (this box, bundled/PATH FFmpeg):** one probe process **29.7 ms** (audit: 23 ms cold /
  16 ms warm); cached start-path read **86 µs** first, **48 µs** per read in a loop; prewarm
  **30.4 ms**; `Output::start` best-of-3 first **4.48 ms** vs second **4.54 ms** (difference 0 ns,
  margin 50 ms) — the first start no longer pays the probe.
* **Tests:** `the_cached_queue_probe_agrees_on_a_second_start_and_spawns_once` (one invocation, the
  second start spawns none and gets the same answer), `a_replaced_queue_probe_binary_is_probed_again`
  (different length/mtime), `the_start_path_reads_the_queue_probe_without_spawning` (100 reads,
  none spawn, 48 µs each), `queue_probe_cost` (prints the numbers), and the pre-existing
  `prewarm_runs_the_input_queue_probe_once`.

**Invariant at risk:** none; it removes work from the start path and adds a read-only diagnostic to
it. The gain (`cached_probe`) never blocks and never starts a process.

---

## 7. What must not be "optimised" here (extends AUDIT-ENCODE.md §C)

1. **The canvas→slot copy.** §C1 of the old audit covers D1-B; the same measurement protects the copy
   (`gpu.rs:866-874`). E2 removes *bytes* by composing smaller, not the copy protocol.
2. **Repeat-on-static (`Job::Repeat`).** `encoder.rs:1066-1084` re-encodes the registered slot with no
   copy; a recording on a static screen therefore pays one NVENC submit per tick. That is CFR
   correctness, not waste — OBS does the same. The alternative (`Job::Idle`) breaks a recording's
   timeline (`encoder.rs:124-132`).
3. **`-flush_packets 1` on recordings** (`lib.rs:459-462`): one write per packet with no 32 KiB AVIO
   buffer, so a crash leaves every packet up to that point on disk. It costs a syscall per frame and
   buys M3's "leave the failed file as it was". Keep it.
4. **The two NV12 passes / the VideoProcessorBlt.** Replacing the D3D11 video processor with a WGSL
   convert would move work from the VideoProcessing engine to 3D and lose the colour-space conversion
   the VP does (`fabric.rs:488-490`) — needs-proof at best, and the measured cost is 0.01–0.02 ms
   (`RESULTS-PERF-BATCH.md:13-19`).
5. **The 3-deep BGRA ring and the 100 ms slot wait** (`fabric.rs:115`, `:119-122`, `:864-875`): the
   wait is bounded on purpose so a stuck session cannot deadlock the group. Do not make it unbounded.
6. **`-c:v copy` + the ES mux** (`lib.rs:428-429`, `es_mux.rs`): FFmpeg only remuxes. Never let it
   re-encode a zero-copy stream.

---

## 8. Phased fix order

**Phase 0 — measurements that need no code (do first, they size everything).**
1. ~~The E1 `ffprobe start_time` check~~ — E1 is fixed; keep the check as the post-fix gate on the
   first real recording (`video start_time 0.000`).
2. A 10 s zero-copy record → the E3 packet-count check (video packets vs `frames encoded` in the log).
3. Time a stop with the ingest unreachable (E7) and `ferrous_destroy` with 3 outputs (E8).

**Phase 1 — correctness, no GPU-class change.** ~~E1~~ **done** (the 0.5 s offset). ~~E3~~ **done**
(the tail is flushed and collected before teardown, bounded at 1 s). ~~E4~~ **done 2026-12-08**
(packets_dropped + gap_note + `stopped-with-gaps`, §E4). Remaining: the fail-fast policy and the
encoder-health check (§5).

**Phase 2 — failure and lifecycle hygiene.** ~~E6~~ **done** (the session limit is typed, not
retried, and names its fix), ~~E8~~ **done** (one bound for the whole quit, vertical companion
included, muxers killed on expiry), ~~E13~~ **done for the encoder probe** (1.2 s moved to engine
start, cached by binary fingerprint; the start path reads it for ~0.1 ms) **and for the
`-thread_queue_size` probe** (cached/prewarmed; one process 29.7 ms, start-path read 48-86 µs, and
the first start is no slower than the second). ~~E7~~ **done** (`-rw_timeout` 3 s on streams only;
the dead-stream stop is bounded by it, the log names `socket-timeout` vs `killed`, files unchanged)
and ~~E12~~ **done** (a joined recording's stored report carries the joined file's bytes/frames;
the segment files remain the per-segment record).

**Phase 3 — the throughput work, in this order.** ~~E14~~ **done** (the `encode4k` row). ~~E5~~ **done**
(the session opens on the encoder thread; measured 49-63 ms off the render thread) and ~~E9~~ **done**
(the ring is the deepest live claim, 12 slots max, and shrinks back to 4/3; 1 allocation per run).
**E2 is sized, not implemented** (§E2): the canvas is pinned by the preview ring as well as by the
encoder, and a compose-target change under a live session needs a re-attach (replay-buffer loss), so it
waits on the owner's `encode4k` run and two product answers. The `encode4kfile` row now exists to
capture the before/after picture.

**Parked, needs a product/measurement decision:** E10 (one conversion instead of two; measured —
`encode 1.00, output 1.00` per frame — and blocked on a fenced NV12 ring in the render lane, §E10),
E11's AV1
10-bit half.

---

## 9. Exact commands

```powershell
# ── compile only (no GPU, no app) ───────────────────────────────────────────────
cargo check -p ferrous-output -p ferrous-nvenc -p ferrous-engine
cargo test -p ferrous-output es_mux          # CPU only; needs ffmpeg/ffprobe on PATH
cargo test -p ferrous-nvenc --lib            # Submissions/Roster rules, no GPU

# ── E1: the only measurement that matters, on an existing recording ────────────
ffprobe -v error -show_entries stream=index,codec_type,start_time,duration:format=duration `
  -of csv=p=0 "<recording>.mkv"
# packet-level, which is where the ES offset lived; the container re-bases it (see §E1):
ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 `
  -read_intervals "%+#1" "<recording>.mkv"
# video 0.000000 and audio -0.021000 (AAC priming) on the shipped FFmpeg, before and after the fix
cargo test -p ferrous-output es_mux     # the discriminator: the PES timestamps themselves

# the hardware probe (docs/archive/ENC-PROBE.md): one zero-copy record + the 4K row, PASS/FAIL
pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun
pwsh -NoProfile -File tools/encode-probe.ps1 -Keep

# ── E3: the tail is now in the file (after a 10 s zero-copy record) ────────────
ffprobe -v error -count_packets -show_entries stream=codec_type,nb_read_packets,duration `
  -of csv=p=0 "<recording>.mkv"
Select-String -Path <engine log> -Pattern 'frames encoded'   # must now equal nb_read_packets,
# and the log must NOT contain "did not finish its flush" or "bitstream(s) that still hold a picture"

# ── E2/E14: the row E2 is proven with, and its two baselines ───────────────────
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode      # 1080p canvas, same fabric
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu 4k         # FFmpeg path, composes 1080p
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k   # 4K canvas + 1080p60 NVENC stream
# record from `pipe/frame` (gpu.rs:406-460) and the `encode:` row line: compose WxH, compose passes,
# canvas/slot copies, vp blits, sessions, vram encoder/nv12, work mean.

# ── regression gates (the ones a merge is judged on) ───────────────────────────
pwsh -File tools/pipeline-budget.ps1 -Scenes light,static,filters,heavy,4k,encode -Runs 3
pwsh -File tools/gpu-encode-budget.ps1 -Rows nvenc,nvenc-no-lookahead -Seconds 40   # 3D/VideoEncode, row-validated
pwsh -File tools/gpu-probe.ps1 -Launch                                             # four-state per-engine series

# ── lifecycle (E6/E7/E8/E4), no GPU bench needed beyond a live encoder ─────────
pwsh -File tools/soak-app.ps1 -Minutes 5 -OutDir $env:TEMP\soak-audit -Exe ui-qt\build\ferrous_qt.exe -Keep
Select-String -Path $env:TEMP\soak-audit\* -Pattern 'session|recover|out of memory|stopped with error'
# E7: the loopback listener is a separate FFmpeg (stream_probe only describes it):
ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy $env:TEMP\audit-in.flv
cargo run --release -p ferrous-engine --example stream_probe -- `
  --url rtmp://127.0.0.1:1935/live/test --seconds 15 --out-json $env:TEMP\stream-audit.json
#   run it again, Ctrl+C the listener ~5 s in, then press Stop and time it: 17 s today.

# ── quality, when E2 or E11 changes pixels ────────────────────────────────────
ffmpeg -i reference.mkv -i ferrous.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -
ffmpeg -i reference.mkv -i ferrous.mkv -lavfi "[0:v][1:v]libvmaf" -f null -
```

**One measurement worth adding before Phase 2 (3 lines):** put `stop_ms` in `StopReport`
(`crates/ferrous-output/src/lifecycle.rs:128-146`) and fill it in `stop_report`
(`lib.rs:1328-1424`). Without it "the stop takes 17 s" can only be timed with a stopwatch, and the
17 s figure is a bound nobody has yet measured against a real stop.

---

## 10. Implementation log

### Measured 2026-12-08 — E10 (the duplicate NV12 conversion)

* `crates/ferrous-engine/src/lib.rs`: `PerfLog` gained the per-consumer counters and the summary
  field **`nv12 consumers/frame: encode X, output Y, preview Z`** (set once per frame next to the
  `pipe/frame` counters; unit-tested in `perf_log_tests`).
* `crates/ferrous-engine/examples/render_bench.rs`: new row **`encode-mixed`** — a 1080p canvas with
  one in-process NVENC recording *and* one FFmpeg NVENC destination at the same size (custom argument
  to keep it on the FFmpeg path; a hardware encoder because `libx264` cannot take NV12). The row also
  installs the engine's file logger so the `perf:` line is captured.
* Measured: `nv12 consumers/frame: encode 1.00, output 1.00, preview 0.00`; `pipe/frame`: `nv12
  passes 2.00`, `vp blits 1.00`, `slot copies 1.00`, `sessions 1`, `vram encoder 23.7 / nv12 44.9 MB`.
* **Not removed.** The compositor's pass is one Y/UV pair read back one frame late; the encoder's ring
  is 4–12 slots deep for look-ahead/B-frames. A shared conversion needs the render lane's `Nv12Pass`
  to become a fenced `pool`-deep ring that `Conversions` registers (design in §E10). The counter
  stays. `gpu.rs` was not touched (render lane in flight).

### Landed 2026-12-08 — E11 (what NVENC receives) and E13 (the probe off the start path)

**E11 — the applied values are now one struct, and the UI's range is NVENC's.**
* `crates/ferrous-nvenc/src/lib.rs`: `AppliedConfig` + `AppliedRate` + `DriverLimits` — every value
  a session hands NVENC after the product's clamps and the driver's limits; `describe()` is the
  session line. `Config::session_settings` delegates to it (so the pre-session line and the applied
  line share one formatter).
* `crates/ferrous-nvenc/src/encoder.rs`: `initialize` fills `NV_ENC_CONFIG`/`NV_ENC_INITIALIZE_PARAMS`
  **from** the struct, returns it, and `Worker::open` uses it for the NV12 pool, the packet reorder
  depth (`output_delay`), the report line and the log. New `cap_opt` distinguishes "the driver says
  0" from "cannot answer"; the B-frame maximum and look-ahead support are queried, applied and
  reported. `in-signature` unchanged apart from `initialize`'s return.
* `crates/ferrous-encode/src/catalog.rs`: `preset_number` (empty = the catalog default, `p1..p7`,
  anything else = `None`); `crates/ferrous-encode/src/args.rs`: NVENC `-cq` clamped to 1..=51 and
  `-qp` to 0..=51, so the FFmpeg path agrees with the in-process one for the UI's 0..=63 field.
* `crates/ferrous-engine/src/lib.rs`: `zero_copy_config` resolves the preset through the catalog and
  declines the in-process path for an unparseable name instead of silently using p5.
* Measured: `hardware_probe_keyframe_cadence_is_the_applied_gop` → IDR at 0/120/240/360 for a 2 s
  keyframe at 60 fps (**2.000 s**); the applied line is in the probe's output. Tests: 7 new nvenc
  tests (per field per profile, driver limits, quality clamps, table printer) + 2 ferrous-encode
  tests + the args printer.

**E13 — the encoder probe runs once, at launch.**
* `crates/ferrous-encode/src/probe.rs`: `Fingerprint` (path + len + mtime), a single-entry
  process-wide cache, `probe_async` (named worker thread, single-flight), `cached_probe` (read-only,
  never starts or waits), `ProbeHandle::wait(bound)`, `probe_wait`, `PROBE_WAIT` = 2 s, and
  `ProbeResult::is_absent`/`failed_reason`.
* `crates/ferrous-engine/src/lib.rs`: `Engine::start` kicks it; `start_output_on` fails a start whose
  encoder is not listed by this FFmpeg build (with the version), and only that definitive case.
* Measured: probe **1224 ms cold / 1143 ms warm**; start-path cached read **96 µs / 190 µs**;
  `-thread_queue_size` probe **23 ms cold / 16 ms warm**.
* **The `-thread_queue_size` half landed 2026-12-08** (`ferrous-output`): `QueueOptFingerprint`
  (canonical path + length + mtime), one entry, single-flight; `prewarm_ffmpeg` called from
  `Engine::start`; `use_cached_input_queue_option` is the start path (stat + one entry, no process,
  no wait). Measured on the bundled/PATH FFmpeg: one probe **29.7 ms**, cached read **86 µs first /
  48 µs each**, prewarm **30.4 ms**, `Output::start` first **4.48 ms** vs second **4.54 ms**
  (0 ns difference). Tests: second start spawns none and agrees, a replaced binary re-probes, 100
  cached reads spawn nothing.
* Tests: 4 cache tests (single flight, replaced binary, bounded wait, definitive-only) + the
  hardware probe.

### Sized 2026-12-08 — E2 (compose at the output size)

* `crates/ferrous-engine/examples/render_bench.rs`: new **`encode4kfile`** scene — the `encode4k` shape
  (4K canvas, 1080p60 in-process NVENC, CBR 6000, p5) with a file output, so E2's picture can be
  captured before the change and compared after (`render_bench -- 10 gpu encode4kfile` prints the
  recording path). The `encode4k` row itself is unchanged (same shape, still the UDP live stream).
  `encode4kfile` is unrun on hardware by design: GPU benches belong to the owner.
* No pipeline change landed. The sizing in §E2 explains why: the preview ring pins the canvas to base
  as well (`any_shared_wanted`), and a compose-target change under a live session is a size mismatch in
  the per-frame canvas→slot copy, so every target change needs an encoder re-attach (a keyframe gap for
  streams, a new segment for recordings, dropped buffer for a replay). Estimated engine 150-250 lines +
  render-lane ring sizing (~100-200 lines or a product decision), 1.5-2 days.
* Verification: `cargo check -p ferrous-engine --example render_bench` clean; clippy/fmt on the example
  clean. `cargo test -p ferrous-engine --lib` 118 passed, `cargo test -p ferrous-render --lib` as
  recorded below.

### Landed 2026-12-08 — E5 (session open off the render thread) and E9 (the ring shrinks)

**E5 — the NVENC session opens on the encoder thread.**
* `crates/ferrous-nvenc/src/encoder.rs`: `GpuEncoder::new_on_ring` now only wires the queue, the
  `Stats` gate and the thread; the whole cold path moved into `Worker::open` (`Api::load`, the
  per-session D3D11 device, `nvEncOpenEncodeSessionEx`, initialisation, bitstream buffers, the ring
  depth claim and cursor join), which runs on the spawned `gpu-encoder` thread. `spawn_session` opens
  the gate before the job loop; `begin`/`submitted`/`feed`/`tick` return "not ready" (frame discarded,
  last picture repeated) until it does. A 200 ms fake open proves the caller never waits and the first
  picture after the gate is the first one encoded.
* `crates/ferrous-nvenc/src/lib.rs`: `Stats::opened` plus `accepts_frames`/`is_open`/`open_failure`, and
  `wait_open(stats, bound)` — the start path's wait, with the driver's message on failure.
* `crates/ferrous-engine/src/lib.rs` (`start_zero_copy` only): after the attach, waits for the gate on
  the start's thread (`SESSION_OPEN_BOUND` = 5 s, cancellable), so a failed open is
  `Recording did not start: …` with the session-limit sentence and E6's no-fallback/no-retry mapping;
  no muxer, file or preview is created for a session that never opened.
* Measured on this machine: open 53.7 ms (recording profile) / 49.0 ms (live) / 61.8 and 63.2 ms (two
  sessions on one ring); first packet 77.2 / 58.5 ms. At 60 fps that is 3 frames deferred instead of a
  3-frame compose stall; the hard ceiling is the start's 5 s bound.
* Tests: `ferrous-nvenc` `startup_tests` (4); all four `--ignored` hardware probes pass three times.

**E9 — the shared NV12 ring shrinks back to what the live sessions need.**
* `crates/ferrous-nvenc/src/fabric.rs`: `Conversions::claim_depth`/`release_depth` (per-session claims;
  depth = `desired_depth` = max live claim, floor 3), `Roster::shrink_to` (the converter's own
  claimability predicate, tail only, stops at the first slot still needed), `SlotState::claimed`
  (reserve the slot the converter picked; `abandon` on a failed blit; `publish` clears it), a ring
  `generation` so a freed-then-recreated slot is re-registered by sessions, and
  `slot_allocations()` as the bench's counter.
* `crates/ferrous-nvenc/src/lib.rs`: `desired_depth()`; `crates/ferrous-nvenc/src/encoder.rs`:
  `Worker::open` claims, `Worker::drop` releases after the last unmap; `NvInput.generation`.
* VRAM at steady state: 1080p60 35.6 → 11.9 MiB (−23.8), 4K60 142.4 → 47.5 MiB (−94.9) when a
  recording leaves a stream running; peak unchanged (12 slots). Measured allocations over a run: 1.
* Tests: `ring_tests` ×3 new (deepest claim not the sum, shrink stops at a live slot / floor, the
  reservation), hardware probe logs `dropped 9 slot(s), 3 left`, 20/20 conversions, 0 drops,
  1 allocation and asserts the count.
* Verified: `cargo test -p ferrous-nvenc` **74 passed, 4 ignored** (hardware, run separately: 4
  passed); `cargo test -p ferrous-engine --lib` **118 passed**; clippy clean on both; `rustfmt --check`
  clean.

### Landed 2026-12-07 - E1 (the ES-mux offset), **severity corrected 2026-12-08**

* `crates/ferrous-output/src/es_mux.rs`: `ts()` no longer offsets the presentation time. `pts` is
  exact (first picture 0); only `dts` is clamped at 0 and never past `pts`, so decode times stay
  non-negative for B-frames without moving the picture. PCR stays derived from the clamped DTS.
* Tests added in the same file (CPU only, FFmpeg-based ones skip when FFmpeg is absent):
  `the_first_picture_presents_at_zero_in_every_container`,
  `b_frames_keep_an_exact_pts_and_a_clamped_dts`,
  `video_and_audio_start_together_in_a_file_and_in_a_stream`; the existing
  `b_frames_keep_their_timing` (real x264 output) and `ffmpeg_reads_exact_timing` are unchanged.
* Evidence: §E1 (PES before/after, the hardware files, the A/B that explains the correction).
* Verified: `cargo test -p ferrous-output es_mux` → **7 passed, 0 failed** (the five pre-existing
  tests plus the three new ones and the byte-level variant); `cargo clippy -p ferrous-output
  --all-targets` clean; `cargo fmt -p ferrous-output -- --check` clean.
* **Correction (2026-12-08):** hardware evidence shows the shipped bundled FFmpeg subtracts each
  input's `start_time`, so the 0.5 s ES offset never reached a file: four pre-fix zero-copy
  recordings read `video 0.000000 | audio -0.021000`. The original "0.5 s lip-sync in every
  recording" severity was an artefact of reproducing the offset with `-itsoffset`, which does not
  move the demuxer's `start_time`. The fix stands as hygiene (the emitted timeline is honest and no
  longer depends on muxer re-basing); its severity is **Low**, and the ES-level test is the
  discriminator, not a file-level ffprobe. `tools/encode-probe.ps1` implements the container-level
  acceptance with that caveat stated (`docs/archive/ENC-PROBE.md` §3).
* **One unrelated failure in `cargo test -p ferrous-output`** while this was written:
  `tests::stop_report_reports_av_drift` (2200 ms, tolerance 100 ms). It is the timeline lane's
  in-flight change, not this one: that test feeds **raw** frames (`Output::start` +
  `push_frame`), where `es_mux` is never constructed (`let mut es = encoded.and_then(...)`, so `None`
  for a raw output), and the same test fails with this file reverted (**2033 ms**, measured).

### Landed 2026-12-07 — E14 (`encode4k`)

* `crates/ferrous-engine/examples/render_bench.rs`: new `encode4k` scene — 4K canvas, 1080p60
  `h264_nvenc` p5 CBR 6000 **stream** (live profile) over a self-drained local UDP socket; the row
  prints an `encode:` line with compose size, sessions, canvas/slot copies, vp blits, work mean and
  the VRAM split, and writes an `encode` section into `--json`. The main line and the JSON `scene`
  field now print the real scene name (previously any 4K row said `4k`).
* Evidence: §E14 (field list + command). The numbers themselves are owed by whoever runs it:
  `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode4k`.
* Verified: `cargo check -p ferrous-engine --examples` and `cargo clippy -p ferrous-engine --examples`
  clean; `cargo fmt -p ferrous-engine -- --check` clean. The row itself was not run (the GPU is held
  by the owner).

### Landed 2026-12-08 — E6 (the session limit) and E8 (the quit)

**E6 — the GPU's NVENC session limit.**
* `crates/ferrous-nvenc/src/encoder.rs`: `open_session_error` maps a failed
  `nvEncOpenEncodeSessionEx`; status 10 (`NV_ENC_ERR_OUT_OF_MEMORY`) is the concurrent-session limit
  and says so, with the fix. Unsupported/invalid device keep their own text; other statuses stay
  generic.
* `crates/ferrous-nvenc/src/lib.rs`: `SESSION_LIMIT_MARKER`, `SESSION_LIMIT_HINT` and
  `is_session_limit_message` (this crate's error, FFmpeg's `OpenEncodeSessionEx failed` /
  `out of memory (10)`, `out of sessions`, `too many concurrent`).
* `crates/ferrous-engine/src/lib.rs`: `start_output_on` no longer falls back to FFmpeg when the
  zero-copy start hits the limit (FFmpeg needs one of the same sessions); `permanent_refusal` vetoes
  the retry in `plan_recovery` before the output crate's policy (a device rebuild still wins), and the
  four reconnect paths clear their retry state with the same message.
* Tests: `ferrous-nvenc` `open_session_tests` (3) + `the_session_limit_is_recognised_from_this_crate_and_from_ffmpeg`;
  `ferrous-engine` `capacity_tests` (3, including the premise that the shared policy *would* retry it).
* Follow-up owed to `ferrous-output`: its classifier still labels the message `device`, so
  `last_stop.error` carries FFmpeg's raw text while the event carries the actionable sentence.

**E8 — quitting.**
* `crates/ferrous-engine/src/lib.rs`: `QUIT_BOUND` (`STOP_BOUND` + 500 ms), `run_bounded` (one shared
  deadline, terminate-on-expiry, generic and tested), `finalise_outputs`, `terminate_process`
  (`TerminateProcess` on the muxer's pid), `take_quit_work` (record, vertical recording, stream,
  destinations, both replay rings, the virtual camera) and a rewritten `Engine::drop`: stop the render
  loop, bounded E3 flush, concurrent finalise against the one bound, then join the render thread.
* What expiry loses: the file ends at the last packet written (truncated, never deleted); a replay
  ring keeps its generation directory.
* Tests: `ferrous-engine` `quit_tests` (5), including the wall-time assertion (4 × 600 ms jobs, 150 ms
  bound, < 900 ms wall) and a real main + vertical FFmpeg pair finalised in one call.
* Verified: `cargo test -p ferrous-engine --lib` **118 passed**; `cargo test -p ferrous-nvenc`
  **67 passed, 4 ignored**; clippy clean (lib, tests) on both; `rustfmt --check` clean.

### Landed 2026-12-07 — E3 (the encoder's tail on stop)

* `crates/ferrous-nvenc/src/share.rs`: `ConsumerHub::finish` (flush the session without closing the
  queues; only the last consumer may), `Consumer::finish`, `Consumer::producer_alive`, and
  `Consumer::drain_until_end` — the stop protocol itself, with `DrainOutcome` and the bound
  (`FLUSH_BOUND` = 1 s, `DRAIN_POLL` = 25 ms).
* `crates/ferrous-nvenc/src/encoder.rs`: `flush()` goes through `flush_pending`, which has no early
  exit (not even on `ended`) so every bitstream is emptied; the `ended` path flushes too; `Worker::drop`
  reports any picture it still finds.
* `crates/ferrous-engine/src/lib.rs`: `spawn_packet_drain` returns `(stop, done)`; `EncoderLease.done`;
  `release_encoder_leases`/`release_all_encoder_leases` hand back the flags; `wait_for_encoder_flush`
  runs on the stop helper threads *before* `stop_report()` in record/stream/replay and once at
  `Engine::drop`.
* Verified: `cargo test -p ferrous-nvenc` **63 passed / 4 ignored** (the ignored four are the
  `hardware_probe_*` tests, which need a GPU); `cargo test -p ferrous-engine --lib` **107 passed**;
  `cargo test -p ferrous-output` **65 passed**; clippy clean on both crates (lib, tests and examples);
  `rustfmt --check` clean on the three files.
* Not measured on hardware: the real tail (a zero-copy recording's packet count before/after) is
  owed by `tools/encode-probe.ps1` (`docs/archive/ENC-PROBE.md`), which asserts encoder frames vs muxed frames
  vs file packets in one run — the synthetic encoder proves the ordering, not NVENC's timing. Its
  commands:
  ```powershell
  pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun
  pwsh -NoProfile -File tools/encode-probe.ps1 -Keep
  ```

### Landed 2026-12-08 — `tools/encode-probe.ps1` (+ `docs/archive/ENC-PROBE.md`)

* One short zero-copy NVENC recording through the real Qt shell (hotkey-driven, throwaway profile, no
  remote port), then the file, the muxer's stop report and the encoder's teardown counters are
  compared: E1 packet timestamps, the E3 tail (encoder vs muxer vs file, gap must be 0), the video
  timeline against the requested window, the drop counters, and the 4K row through
  `render_bench -- n gpu encode4k` (its `encode` JSON section, not a reimplementation).
* Safety: refuses while another `ferrous_qt`/`ferrous` is live (exit 3); owns the app's lifetime
  (`WM_CLOSE`, force is a FAIL); snapshots `ffmpeg.exe` and kills any new muxer naming this run's
  folder; never reads `%APPDATA%`. `-DryRun` prints the plan and validates the tools without
  launching.
* Output: `encode.json` (`ferrous.encode-probe` v1, thresholds with their derivation, every gate, the
  file and report facts, the 4K row, the exact commands), `encode.md`, `RESULT=PASS|FAIL`.
* The probe's own first finding is E1's correction (§E1): on the shipped FFmpeg both the pre-fix and
  post-fix build read `video 0.000000`, so its E1 gates are container-level acceptance and the
  `es_mux` unit test is the discriminator. `docs/archive/ENC-PROBE.md` §3 records that.
* Validated: `pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun` → `RESULT=DRYRUN` (or `REFUSED`
  while another instance is live, which is the correct answer on a busy machine);
  `Get-Command -Syntax .\tools\encode-probe.ps1` lists every parameter. The parsers were checked
  against real artefacts: a real `output stop:` line, a real `GPU encoder session … stopped` line,
  real `ffprobe -count_packets` JSON, and a synthetic `encode4k` JSON. A setup failure writes the
  report and exits 1 (verified with a missing `-Exe`).
* The four numbers the audit is waiting on from a real run: `first video pts`, `first audio pts`,
  `E3 encoder - muxer frames`, and the 4K row's `compose` / `vram encoder`.

### Deferred — E4 — **landed 2026-12-08**

**Landed 2026-12-08.** The collision this section describes was real when it was written; the timeline
lane has since landed, and E4 went in on top of it: the counter is sampled in the drain
(`spawn_packet_drain`), carried into `StopReport.packets_dropped`, and surfaced as `outcome` +
`gap_note` in the stop line and the JSON (see §E4). The deferral reasoning below is kept as the history
of why it waited.

Held back on the owner's instruction, and the reason is concrete rather than scheduling:

* **E4 touches the same code as the timeline lane.** It needs `Consumer::dropped()` read in the drain
  thread and carried into `OutputStats`/`StopReport`, i.e. `crates/ferrous-output/src/lib.rs` +
  `src/stats.rs` + `src/lifecycle.rs` and the `StopReport` construction sites in
  `crates/ferrous-engine/src/lib.rs` — the exact files and structs the timeline lane is rewriting for
  wall-clock timestamps, `aresample`, VFR/CFR and audio-drop counters. That lane had **not** landed
  when this entry was closed: at 23:23 on 2026-12-07 `ferrous-output/src/lib.rs` had 413 changed
  lines (growing from 194 within minutes), `stats.rs` and `lifecycle.rs` were mid-edit, and
  `ferrous-audio/src/lib.rs` plus two engine integration tests were being written the same minute.
  Taking `lib.rs` then would have collided directly. Re-dispatch E4 once that lane reports done: its
  shape is unchanged (read the counter, surface it in the stop report and the session log, fail a
  file output on its first drop) and it is still 20–40 lines. The counter belongs next to
  `audio_chunks_dropped` in `StopReport`, which that lane is adding — E4 should add `packets_dropped`
  beside it, and the drain thread that now has a home for it (`drain_until_end`'s caller in
  `spawn_packet_drain`) is where it should be sampled.

### Diagnosis owed to the timeline lane: `stop_report_reports_av_drift`

The test failed at +2033 ms (and +2200 ms on an earlier run) while three lanes were compiling, and
passes at **−55.7 / −61.8 / −58.2 ms** on an idle machine (three consecutive runs), with the test
finishing in 3.13 s. It also fails identically with this lane's `es_mux.rs` reverted (2033 ms), so it
is not E1. **The test is stale, not the change:** `av_drift_ms` was redefined from "frame-count
timeline vs audio" to "wall-clock span of the frames *written* vs audio written"
(`stats.rs:194-226`), so the output's muxer start-up now counts as drift. Under CPU starvation
FFmpeg's start-up stretches to ~2 s, its audio input (a TCP socket with a ~64 KB buffer, i.e. ~5
chunks of 12.8 KB) back-pressures the audio writer, and the video writer keeps going — a +2 s reading
that is a *start delay*, not desync. The product question for that lane is whether `drift_ms` should
exclude the pre-first-frame window (or whether the writers should start together); the test's 100 ms
tolerance cannot hold while the two inputs come up seconds apart. Not fixed here: not this lane's
file.
