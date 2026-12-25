# Ferrous Link — end-to-end audit, second pass (read-only)

Branch `ui/modern-shell`, 2026-12-07. **Audit only**: no code was edited, no app and no soak was
run. `cargo check -p ferrous-link --all-targets` passes on this tree (2.45 s, no warnings). Every
`file:line` refers to this working tree as it stands now (other lanes have `ferrous-engine/src/lib.rs`
and `ferrous-render` modified; re-grep the symbol if a line has drifted).

This file **extends** `docs/archive/wip/perf/AUDIT-LINK.md` (C1–C14). It does not re-report those; §2 records
which of them the code has since closed and where the still-open ones live **today** (line numbers
have moved). New findings are **L1–L17**.

Read for this pass: all of `crates/ferrous-link/src/**` (`sender`, `receiver`, `protocol`, `codec`,
`timing`, `quality`, `discovery`, `native`, `mfdec`, `gpu_ring`, `ts`, `tsdemux`, `pake`, `lib`), the
examples (`link_soak`, `link_bench`, `codec_stages`), `crates/ferrous-engine/src/lib.rs` (Link
integration, ~40 sites), `crates/ferrous-capture/src/lib.rs` (`LinkSource`), `crates/ferrous-core/src/
{settings,frame,cpu}.rs`, `crates/ferrous-ffi/src/outputs.rs` (Link JSON), `app/src/{docks,settings_ui}.rs`
(Link UI), `crates/ferrous-render/src/gpu.rs` (JFIF/NV12 shaders), `crates/ferrous-audio/src/lib.rs`
(mixer queue), `tools/{soak-link,link-idle-check}.ps1`, `docs/wip/link-soak/{REPORT,CHECKLIST}.md`,
`docs/archive/BEYOND-OBS.md` B11, `docs/archive/wip/perf/RESULTS-PERF-BATCH.md`, and `D:\soak\b2-*`.

---

## 0. The evidence base, and what it does not contain

### 0.1 Numbers that exist (all loopback, one box)

| number | value | source |
|---|---|---|
| hand-off latency (per picture) | p50 **29 ms**, worst-window p95 **50 ms**, max **50 ms**, 3 580 pictures | `RESULTS-PERF-BATCH.md:41` |
| scheduled latency (pacer estimate) | p50 25 / p95 32 ms | `RESULTS-PERF-BATCH.md:42` |
| send-queue depth | p95 **0 KB**, max/client 0 KB, video **0 of 3**, **0** budget cuts | `RESULTS-PERF-BATCH.md:43` |
| audio | **0.999×** nominal over **117.68 s connected** (4.80 s down excluded from 122.48 s) | `RESULTS-PERF-BATCH.md:44` |
| connect / reconnect | 1.00 s / **1.87 s**, 0 unexpected disconnects, 0 stale polls | `RESULTS-PERF-BATCH.md:45` |
| static / animated encode | 2.00/s (REPEAT) / 60.00/s | `RESULTS-PERF-BATCH.md:46` |
| receiver memory | **UNMEASURED** at 2 min | `RESULTS-PERF-BATCH.md:47` |
| C5 idle | 252 skipped (25.2/s), **0 decoded** in the last 8 s of the pause while **191 received**, picture within 1 s of resume | `RESULTS-PERF-BATCH.md:54-58` |
| C4 overload (4K120 + 24 busy cores) | 327 skipped / 624 dropped, hand-off p95 **195 ms** / max **274 ms**, video max 2 of 3, 0 disconnects | `RESULTS-PERF-BATCH.md:60-67` |
| decode (loopback, 8 workers, 16 encoders on the same box) | p50 **11.04** / p95 12.35 / p99 13.72 ms | `docs/archive/wip/link-soak/REPORT.md:108-110` |
| first picture after a sender restart | **3.00 s** | `REPORT.md:95` |
| "late" | **523 ‰** on a run with p50 25 ms | `REPORT.md:110` |

### 0.2 What the app soaks in `D:\soak` prove about Link: nothing

`D:\soak\b2-30m`, `b2-12m-nvenc`, `b2-10m-nvenc` are Qt app soaks. Their seeded settings have
`"links": []` (`D:\soak\b2-30m\seed-settings.json:100`), there is no `LinkReceiver` item in the
collection, and every engine perf line reads `Ferrous Link 0.00 ms`
(e.g. `D:\soak\b2-30m\engine\ferrous-studio.log:72`). Each report says the same in its own words:
"**No second machine.** Link over a real network, a second PC's ingest and multi-PC timing are not
exercised" (`D:\soak\b2-30m\soak.md:89`).

So: **no Link source has ever been run inside the app under soak**, and **no Link number in this
repository is from a real two-PC network.** The app soaks do bound the *engine* (working set 882–909 MB
avg over 30 min, +93 handles, `soak.md:25-27`), which matters for §L8 because a Link receiver's pools
add to that number.

### 0.3 The real topology this audit is judged against

Sender **7950X3D / RTX 4070 Ti SUPER**, receiver **3900X / RTX 2070S** (which is also the encoder box).
That changes three things the loopback hides: core count on the decode side (12c/24t → **8** JPEG
decode workers, `receiver.rs:1846-1851`), a real NIC (Wi-Fi or 1 GbE) instead of `127.0.0.1`, and a
second clock. Items that cannot be concluded on one machine are marked **[2PC]**.

> Note: the recorded loopback run names its box as **9950X3D + 4070 Ti SUPER**
> (`REPORT.md:118`), not the 7950X3D in the task statement. Every measured Link number in this tree
> is therefore from a *faster* CPU than the real sender, and from the sender's own cores acting as the
> decoder. Treat 11.04 ms decode and p95 50 ms as **optimistic**.

---

## 1. Where the pipeline actually is

Chain, with the file:line that owns each hop. "Measured" means a number exists in this tree.

| # | stage | where | measured |
|---|---|---|---|
| 1 | engine hands the canvas to the sender | `ferrous-engine/src/lib.rs:6118-6167` (cadence `6129-6133`, `has_clients` gate `6123`) | `Ferrous Link 0.00 ms` in the app soaks only (no link) |
| 2 | one-frame ingest channel, newest wins | `sender.rs:696`, `push_frame` `1221-1237` | `frames_skipped_in_flight` (L13) |
| 3 | JPEG job queue, cap 2, drops the oldest | `sender.rs:233`, `push_jpeg_job:260-268`, dispatcher `789-847` | `frames_encode_shed` (L13) + C4 evidence: 327 shed at 4K120 |
| 4 | N JPEG workers (14 on a 16-thread background CCD) | `sender.rs:717-767`, `ferrous-core/src/cpu.rs:105-107` | none in-tree — run `codec_stages` |
| 5 | orderer (BTreeMap by seq) | `sender.rs:768-786` | none |
| 6 | per-receiver newest-wins deque (3) + wake | `sender.rs:223`, `423-464`, writer `1355-1397` | `queue_frames` ≤ 2 of 3 |
| 7 | ordered queue (audio, PONG, MPEG-TS) + budget cut | `sender.rs:341-369`, `queue_budget:177-188` | 0 KB, 0 cuts |
| 8 | socket buffers 4 MB / 4 MB, TCP_NODELAY | `protocol.rs:137-142` | **not counted anywhere** |
| 9 | record layer (length + body, AEAD when PIN) | `protocol.rs:148-175`, `180-183` | none |
| 10 | socket read → decode dispatch | `receiver.rs:2000-2085` | `recv->decode` p50 11.04 |
| 11 | decode workers (2–8) + orderer | `receiver.rs:1846-1917`, presenter `1919-1982` | decode p50/95/99 |
| 12 | pacer (one frame + adaptive jitter, ≤150 ms) | `receiver.rs:1583-1686` | delay inside the latency |
| 13 | timeline (≤32 due-order pictures) + idle trim | `receiver.rs:465-646` | `frames_dropped`, `frames_idle_skipped` |
| 14 | consumer poll (compositor tick) | `receiver.rs:602-645`, engine `8181-8185` | hand-off p50 29 / p95 50 |
| 15 | audio delay line → mixer | `receiver.rs:1047-1229`, `ferrous-engine:8535-8538` | ratio 0.999, A/V offset **unmeasured** |

### 1.1 Latency budget, decomposed from the numbers we have (1080p60, loopback)

| component | value | where it comes from |
|---|---|---|
| engine → sender stamp | ≥ 0, up to 1 tick | `push_frame` stamps at hand-over (`sender.rs:1233`); `VideoFrame` carries **no capture stamp** (`sender.rs:1216-1219`) |
| ingest channel (bounded 1) | 0–16.7 ms | `sender.rs:696` |
| job-queue + worker pick-up | ≈ 1 encode period (2 queued ÷ 14 workers) | `sender.rs:233`, `789-847` |
| JPEG encode | **? (measure)** — `codec_stages` prints q90 1-core 1080p | `examples/codec_stages.rs:45-52` |
| network (loopback) | ~0; +rtt/2 in the *estimate* | `receiver.rs:2230` (see L15) |
| decode | 11.04 ms p50 (loopback, 8 workers on the sender's CPU) | `REPORT.md:109` |
| pacer delay | **16.7 ms at rest**, adaptive to 150 ms | `receiver.rs:1608-1623`, `1670-1683`, `MAX_DELAY_US:1599` |
| consumer poll | 0–16.7 ms (mean 8.3 at 60 Hz) | `receiver.rs:602-645` |
| **= hand-off p50 / p95** | **29 / 50 ms** | `RESULTS-PERF-BATCH.md:41` |

The pacer's own delay is the single largest term and is deliberate (AUDIT-LINK §2). B11's
"low-latency mode" lever is exactly this number: floor `period/2` = 8.3 ms (`receiver.rs:1677`), so a
low-latency mode has ~17 ms of p50 to win and a drop/judder price to pay. Nothing here needs to
change to prove that; the A/B is `-MaxLatencyP95Ms` plus `frames_dropped`/`late_permille`.

---

## 2. Status of C1–C14 on this tree (read this before opening any of them again)

| C | state today | evidence in code |
|---|---|---|
| C1 audio denominator | **closed** | `soak-link.ps1:115-118` sums the connected span; `RESULTS-PERF-BATCH.md:44` = 0.999 |
| C2 send-queue gauge | **closed** | `sender.rs:89-105` fields, `sample_queues:473-489`, FFI `outputs.rs:949-957`, dock `docks.rs:708-786` |
| C3 hand-off series | **closed** | `receiver.rs:331-367`, `393-401`; gate on the per-picture series `soak-link.ps1:941-986` |
| C4 stale JPEG jobs | **closed** | `JPEG_JOB_QUEUE:233`, `push_jpeg_job:260-268`, dispatcher `818-844`, tests `1643-1702`; evidence `RESULTS-PERF-BATCH.md:60-67` |
| C5 idle ring + decode skip | **closed for JPEG only** | `IDLE_AFTER_US:491`, `trim_idle:532-556`, skip `receiver.rs:2062-2065`; lossless/STREAM still decode and only cap the ring (`2059-2061`) |
| C6 lossless decode allocs | **closed 2026-12-08** | the decoder decompresses into a reused buffer that only grows (`codec.rs:456-481`) and the per-chunk `Vec` + copy are gone (`decompress_into`); one copy remains for the frame the caller keeps (`codec.rs:497`), which is the payload itself |
| C7 AEAD copies | **closed 2026-12-08 (L2)** | `protocol.rs::Cipher::seal_region` seals the body **in place** in the writer's staging buffer and appends the tag; `open` decrypts in place (`protocol.rs:128-167`). No per-message `Vec`, no per-message flush (`MessageWriter`) |
| C8 permanent GPU fallback | **closed (14.17), measured (14.19)** | `gpu_path::GpuPath` decides per picture: a failed publication reads that picture back and the next one retries on a stated schedule; six failures in a row give up **with a counter and a state** (`GpuPathStatus`, `EngineStatus::link_gpu`). `mfdec.rs` no longer has `gpu_failed`. The loopback A/B puts the saving at **-1.4 to -2.0 ms of receiver CPU per 1080p picture**. |
| C9 audio drop counter | **half closed** | counter exists (`receiver.rs:106`) but is **not published** (`ferrous-engine:78-124`, `outputs.rs:975-993`) → **L12**; second, invisible drop path → **L6** |
| C10 flat 2 s reconnect | **fixed (Phase 2 of this batch — §14.9)** | `receiver.rs` backoff + state: `retry_delay`/`FAST_RETRY`, `LinkSession`, stall watchdog; blocker L4 already in |
| C11 per-frame payload copies | **closed 2026-12-08** | `receiver.rs:3684` moves the record body to the decoder (no `to_vec`) and the `BodyPool` recycles it into the next read (`receiver.rs:2982-3110`); `protocol.rs::Cipher::open` decrypts in place, so the read buffer is the payload. The JPEG encoder compresses into its own buffer (`codec.rs:152-155`). |
| C12 CPU downscale in the worker | **closed (verified here; was fixed in §14.16)** | A Program JPEG link at a non-canvas size now gets the compositor's JFIF pass **at the link's size**: `JpegLinkNeed { size: link, .. }` + `plan_nv12_served` → `Nv12Plan::Scaled(link)` with `jfif = true` (`ferrous-engine/src/lib.rs:821-874`, applied together at `6941-6951`), the render pass writes the NV12 planes at `nv12_size` (`ferrous-render/src/gpu.rs:1140-1171`, `8141-8169`), and the sender proves the plane set by **length**, not by the canvas (`sender.rs:46-70`), so `encode_jfif_nv12`/`encode_jfif_i444` is taken with no BGRA read-back and no `codec::scale`. Measured: `frames_from_gpu_yuv` 600/600, `frames_from_bgra` 0 on both the 720p 4:2:0 and 4:4:4 lanes (§14.16). Still on the CPU for: a **non-Program** link target (`LinkSourceTarget::Scene`/`Source` get no `JpegLinkNeed`), a video consumer winning the single pass, two JPEG links at different sizes, the 4:4:4 side of a mixed 4:2:0/4:4:4 set, and `FERROUS_LINK_GPU_YUV=0`. |
| C13 PCM 1.54 Mbps | **open (post-beta)** | `sender.rs:167`, `1240-1255` |
| C14 30 ms accept poll | **closed 2026-12-08** | the accept is blocking and a stop wakes it with one loopback connection (`sender.rs:1302-1305`, `:2253-2256`, tests `an_accepted_connection_is_taken_without_a_poll_delay` and `stopping_a_blocked_accept_returns_promptly`), so a join is taken when its SYN arrives instead of within 0–30 ms |

---

## 3. Ranked findings

Rank = user-visible damage ÷ effort, judged on the **real** topology (§0.3), not on loopback.
**S1** = ships wrong or looks broken on the beta path · **S2** = costs real latency/CPU on a common
config · **S3** = trust/diagnosis risk or a latent freeze · **S4** = polish/post-beta.
Class: **L** latency, **T** throughput/CPU, **M** memory, **O** observability, **R** robustness.

| # | finding | class | sev | beta | size |
|---|---|---|---|---|---|
| L1 | 4 MB `SO_SNDBUF`/`SO_RCVBUF` pin the socket buffers (no autotuning) and park up to **0.3–0.4 s of 1080p60** in the kernel, outside every counter and outside the newest-wins drop policy | L/T | **S1** | yes | S |
| L2 | ~~Record layer: >256 KB messages bypass the `BufWriter` and get the 4-byte length as its own segment; 2–3 payload copies per frame~~ **fixed 2026-12-08**: one staging buffer per connection, the body copied in once, sealed **in place** (`Cipher::seal_region`/`open`), length filled into the reserved 4 bytes, and a frame's records written in **one** `write_all` (`protocol.rs::MessageWriter`). No `BufWriter`, no per-message flush, no per-frame allocation; handshake records are one `write_all` too (`write_raw`) | T | - | - | - |
| L3 | A JPEG Link at a non-canvas size, or any 4:4:4 JPEG link, loses the zero-copy YCbCr path: full BGRA read-back **plus** a per-worker CPU box downscale (extends C12) | T | **S1** | yes | M |
| L4 | The handshake limiter counts *successful* attempts too, so C10's fast retry window would self-lock a healthy receiver in ~3 s | R | **S2** | blocker for C10 | S |
| L5 | ~~`frames_late`/`late_permille` count "handed over >5 ms after due", which is **smaller than one consumer tick** → the counter saturates at ~0.7 at 60 Hz and cannot gate anything~~ **fixed in Phase 1 (§14.3)**: late = "missed its own slot", `age_us > frame_period + 5 ms` (`receiver.rs:682`); the poll phase no longer counts | O | - | - | - |
| L6 | Link audio batches every due chunk into one sink call; the mixer keeps ≤60 ms and **silently** drops the rest → an audible gap with `audio_chunks_dropped == 0` | R/L | **S2** | yes | S |
| L7 | `decode_errors` counts decoder-backlog drops as decode failures, and that is the number the engine/FFI/dock call "decode errors" | O | **S2** | yes | S |
| L8 | Receiver memory with a Link has never been measured; worst case at 1080p BGRA is ~660 MB (pools 398 + timeline 265) on top of the app's ~900 MB | M | **S3** | yes | S→M |
| L9 | ~~GPU-resident Link pictures are a one-shot decision~~ **fixed (14.17), measured (14.19)**: per-picture decision, retry schedule, adapter follows the compositor's LUID (rebuilt at a keyframe), a poll is a 2 s request the engine re-asserts - and the loopback A/B puts the receiver-side saving at **-1.4 to -2.0 ms per 1080p picture** (~-7 % to -12 % of a core at 60 fps), for +33.7 MiB of VRAM for the ring. The `slot_busy` tail is handled by the timeline cap (index: `slot_busy` tracks the ring depth). **§14.20**: the cap is clamped to `ring - 2`, so the fallback went **13 -> 0 per 1000** and drops *fell* with it, at no VRAM | T/R | - | - | - |
| L10 | ~~GPU Link path does video-processor Blt → BGRA texture → `CopyResource` into the ring slot~~ **fixed (14.18), measured (14.19)**: the blit writes the ring slot itself (`direct 1.00/frame`, `slot copies 0.00`), with the old path as a driver fallback; forcing that path back costs **+8.5 MiB of dedicated VRAM** and no measurable CPU (the copy is GPU work) | T | - | - | - |
| L11 | ~~No bandwidth estimate and no quality adaptation; the product default is **q92** while every measured run is **q85** (and the harness cannot express 92)~~ **closed 2026-12-08 by evidence**: the sender runs a 1 Hz bandwidth EWMA (what the socket accepted vs what was offered) and an adaptive quality controller (`FERROUS_LINK_ADAPT=0` disables it); q92 is measured in `LINK-QUALITY-MEASURED.md` (**+28.7 % bytes, +31 % CPU, no adaptive step** on loopback, contended p95 worse than q85). The default stays q92; whether q92 fits a real 1 GbE link is the pair's (`LINK-PAIR-MATRIX.md`) | T | S3 | post | M (+S harness) |
| L12 | The Qt/FFI Link entry cannot show what the egui dock shows: no hand-off, no idle/stale, no audio drops, no connect/reconnect | O | S3 | yes | S |
| L13 | ~~`frames_skipped` now means two different things and the dock's hover text describes one~~ **fixed (§14.17, 2026-12-08)**: `frames_skipped_in_flight` (the hand-over slot) and `frames_encode_shed` (a queued picture displaced at the 2-picture cap), both published, the sum kept for the soak's gate, and the dock draws them as two rows | O | - | - | - |
| L14 | ~~Any Link settings apply tears down and rebuilds the sender, so every receiver reconnects; quality/fps/audio could hot-apply~~ **fixed 2026-12-08**: `sync_links` hot-applies **quality** and the **audio on/off** flag through `apply_link_settings` + `hot_apply_link_audio`, so those no longer reconnect a receiver. The fields that genuinely cannot change under live receivers still restart, by design and with the reason logged: name, codec, size, fps, port, PIN, the encoder source, the target scene/source and the audio track (they are in the Hello/beacon, key material, the encoder command or the mixer subscription) | R | S3 | partial | M |
| L15 | ~~The hand-off estimate adds rtt/2~~ **withdrawn**: the half-RTT is the sender-sampling correction; subtracting it would under-report latency | O | — | — | — |
| L16 | Either side's orderer can stall for ever (a dead worker skips one seq) and the picture freezes while `connected` stays true — **fixed (§14.10)**: 1 s bound, `orderer_stalls`, skip to the newest (JPEG) or reconnect for a keyframe (lossless) | R | S3 | yes | S |
| L17 | ~~Receiver decode/orderer threads ran at **normal** priority while the 3900X also encodes~~ **fixed, on by default (§14.13, measured §14.21)**: the decode workers, the orderer/presenter and both hardware-stream decoders run **below normal**, the way the sender's own workers already do; `FERROUS_LINK_DECODE_PRIORITY=normal` (or `0`/`off`) turns it off. The pair still owes the p95/game check, not the switch | T | - | - | - |

Detail follows, grouped by area (§4 scheduling/drops, §5 network, §6 receiver, §7 GPU, §8 quality,
§9 robustness); the table above is the ranked view. Each item: **Today** (file:line) · **Cost**
(measured or bounded, with the arithmetic shown) · **Prove** (exact command + acceptance) · **Fix**
(size) · **[2PC]** where a second machine is required.

---

## 4. Scheduling and drops (L16, plus the C4/C5 residuals)

### L16 — a stalled orderer freezes the picture and nothing notices (S3, R, S) — **fixed in Phase 1 (§14.10)**

**Today.** Both sides put decoded/encoded frames back in order through a `BTreeMap` keyed by
sequence number, and wait for `next`:

* sender: `let mut pending = BTreeMap::new(); let mut next = 0u64; ... while let Some(..) =
  pending.remove(&next)` (`sender.rs:772-782`);
* receiver: identical (`receiver.rs:1931-1946`).

If one worker dies (panic, `Vec` allocation failure in a 4K keyframe, a driver abort inside
turbojpeg), its `seq` is never answered and the orderer stops emitting for the rest of the session.
Nothing times out:

* the sender keeps accepting clients, keeps its beacon, keeps answering PINGs (`sender.rs:1399-1444`);
* the receiver therefore keeps `connected == true` and `last_rx` advancing (`receiver.rs:2005-2013`),
  so the 3 s silence watchdog cannot fire;
* `frames_received`/`frames_decoded` keep climbing while `frames_displayed` stops — but the UI shows
  only totals (`docks.rs:839-859`), and a total that stops rising is not a stall detector.

This is the failure mode AUDIT-LINK §2 protects against with `Timeline::clear` (the last picture must
not outlive the connection); the picture here outlives the *stream* rather than the *socket*.

**Cost.** Zero in a healthy run. When it fires: a permanently frozen picture that the UI reports as
healthy, and only a reconnect (or the user) recovers it. On the sender side, every receiver freezes.

**[H]** Likelihood is low (it needs a panic/OOM), which is why it is S3 and not S1. It is cheap to
make impossible, and the C4 work (a queue that drops) makes "some seq is silently never produced" a
more plausible accident than it used to be.

**Fixed (Phase 1, §14.10).** Both orderers are now `Orderer`/`SenderOrderer` structs with a
`last_advance`, a `stalled_for(now)` check against `ORDERER_STALL` (**1 s** — a 1080p decode p99 is
~14 ms and the deepest queue in front is a few pictures, so a second is unambiguous), a
`skip_ahead()` that counts the event, and a presenter that — for JPEG — clears the timeline (so the
frozen picture cannot be handed out again) and delivers everything that was waiting, in order. For
**lossless** a skipped delta would corrupt every later picture until the far-away keyframe, so the
receiver instead ends the session: reconnecting makes the sender force a keyframe for the joining
client, which is the only "keyframe request" the protocol needs. Observability: `orderer_stalls` +
`orderer_stall_ms` on both `ReceiverStats` and `SenderStats` (engine state, FFI, soak), a `warn!` line
naming the wait, and a `picture orderer` report in the soak.

**Prove.** `cargo test -p ferrous-link orderer` (both orderers: a missing `seq` is skipped, counted,
and the waiting pictures still go out in order) plus the soak line
`pwsh -File tools/soak-link.ps1 -Minutes 10` → `picture orderer: 0 skipped sequence(s) ...` on a
healthy run. A **non-zero** count is the finding (a worker died); the soak cannot provoke it, which is
why it is reported and never gated.

---

### C4 residual — what the newest-wins fix leaves behind (no new finding)

C4 is fixed and measured (`RESULTS-PERF-BATCH.md:60-67`). Three residual observations:

1. `frames_skipped` is now two counters in one (§L13).
2. The bound "a couple of encode periods" (`sender.rs:225-233`) is only true because there are 14
   workers for a 2-deep queue (`sender.rs:717`, `cpu.rs:105-107`). It should stay a *queue-depth*
   bound, not a frame-count bound, if the worker count ever drops (a 4-core sender: 2 workers,
   2 queued + 2 in flight = 4 pictures = 2 encode periods — still fine).
3. The join refresh is protected (`must_send`, `sender.rs:236-268`) but there is **no bound** on how
   many protected jobs can queue: a burst of 4 clients joining on a 2-worker box queues 4
   unavoidable encodes ahead of live pictures (`sender.rs:256-259` documents this deliberately). With
   `MAX_CLIENTS = 4` (`sender.rs:1288`) the worst case is 4 protected pictures ≈ 2 encode rounds —
   acceptable, and it is a recorded decision, not an accident.

### Does a dropped picture ever leave a stale state? (the brief's question, answered)

Walked every drop path; **no path leaves the protocol or the timeline holding a picture it thinks is
current**. The accounting that makes that true:

| drop | where | what is preserved |
|---|---|---|
| ingest channel full (newest wins) | `sender.rs:1232-1236` | the frame was never assigned a sequence, so nothing downstream expects it |
| JPEG job queue (oldest shed) | `sender.rs:821-840` | the dropped job's `seq` is answered with a **placeholder** (`done_tx.send((dropped.seq, Vec::new(), ..))`), so `link-order`'s `next` advances and later pictures are not held behind a hole (`sender.rs:834-838`) |
| per-client video deque (older than 3) | `sender.rs:436-455` | for `Key`/`Delta` the client is marked `needs_key`, so the next delta is not applied to the wrong predecessor; `Repeat` never displaces a waiting picture (`:438-440`) |
| decoder backlog full (JPEG) | `receiver.rs:2074-2083` | `seq` is **not** incremented on that branch, so the next message reuses the same sequence and the orderer never sees a gap |
| idle skip (nothing drawing) | `receiver.rs:2062-2065` | `continue` before sequencing — same property |
| timeline superseded / overflow / idle trim | `receiver.rs:573-585`, `612-623`, `532-556` | the newest due picture becomes `current`; the rest are counted dropped; `handed_seq` prevents double-counting a picture that is displayed twice |
| disconnect | `receiver.rs:594-600`, test `2298-2318` | `Timeline::clear` drops queue **and** `current`; `session` is bumped so a decoder that outlives the session cannot repaint (test `2745-2771`) |

The one exception is L16: a sequence that is never answered at all (not "dropped", "lost") freezes the
orderer. That is why L16 is the only scheduling finding in this section.

---

### C5 residual — idle skipping is JPEG-only; lossless and hardware links still hold 32 pictures (S3, M, S) — **fixed: C5(b), `kind::WANT_KEY`**

**Fixed (C5(b)).** The skip now covers every codec, and a lossless link can resume without a broken
chain: `IdleGate` (`receiver.rs`) shares `IDLE_AFTER_US`/`Timeline::trim_idle` so the CPU and ring
decisions cannot disagree, and after a resume a chained codec drops until a **keyframe** arrives —
asked for with `kind::WANT_KEY` (protocol 4, additive: both parse paths ignore a kind they do not
know, proven by `an_unknown_message_kind_is_ignored_and_the_session_keeps_decoding`). A peer that
ignores the request still makes a keyframe every 120 pictures; past `KEY_WAIT_MAX` (3 s) the session
reconnects, which forces one on the join path. Hardware streams need no request (a new GOP each
second). Measured in-process, lossless 320x180@30: **30 received / 30 idle-skipped / 0 decoded in a
1 s undrawn window, resumed 134 ms after the request**. The pre-fix state follows.

**Today.** The decode skip is gated on the codec:

```rust
// receiver.rs:2057-2065
if hello.codec == CodecKind::Jpeg && timeline.lock().trim_idle() { stats.record_idle_skip(); continue; }
```

with the reason in the comment at `receiver.rs:2059-2061`: a missed lossless delta breaks the chain
and the stream decoder cannot be asked for a keyframe from the receive side. So for a **Lossless**
link the receiver still decodes every picture (8.29 MB each) and the ring is capped at
`TIMELINE_MAX = 32` (`receiver.rs:486`) → **265 MB** held while nothing draws it; for a **Hardware**
link, NV12 pictures → **~100 MB**, or 4 shared textures (~33 MB) with GPU frames on.

The engine does stop an unseen source after `IDLE_GRACE = 10 s`
(`ferrous-engine:1130`, `8450-8476`), so the 265 MB case needs a source that is *still being composed*
but not consumed — a Link target scene nobody watches, a multiview tile that is off, or a canvas that
is not recomposing. Those are real but narrower than AUDIT-LINK's original framing.

**Cost.** 265 MB (lossless) / 100 MB (NV12) per undrawn lossless/hardware Link, plus a full decode per
frame. Unmeasured with a Link in the app; the C5 harness proves the JPEG path only.

**Fix (S).** For Lossless, the receiver could stop decoding safely if it could ask for a keyframe:
`broadcast_video` already handles `needs_key` (`sender.rs:432-435`) and `force_key`
(`sender.rs:803`, `876-886`), but there is no wire message for the receiver to ask, and dropping a
delta corrupts the chain. So the honest options are (a) keep decoding (one 8.29 MB BGRA per frame,
bounded) and only shrink the idle ring for the non-JPEG codecs (saves ~180 MB of the 265), or (b) a
`kind::WANT_KEY` message (protocol 5, post-beta). Recommend (a) now, (b) with the beta's protocol slot
if one opens.

**Prove.** `tools/link-idle-check.ps1` already drives the pause; run it with `-Mode idle` against a
lossless link by hand:

```powershell
target\release\examples\link_soak.exe --role sender --port 47901 --state $env:TEMP\s.jsonl --codec lossless --seconds 45
target\release\examples\link_soak.exe --role receiver --target 127.0.0.1:47901 --state $env:TEMP\r.jsonl --seconds 45 --display-fps 60 --pause-poll-at 15 --pause-poll-for 10
```

Acceptance after (a): `frames_decoded` flat during the pause **and** the timeline holds ≤10 pictures;
working set drops ≥150 MB. Today it is flat only for JPEG.

---

## 5. Network (L1, L2, L4, L15; the reconnect number is C10's)

### L1 — 4 MB socket buffers are 0.3–0.4 s of 1080p60, invisible to every counter and outside the drop policy (S1, L/T, S) — **fixed in Phase 1 (§14.1)**

**Fixed in Phase 1 (§14.1)** — the paragraph below is the pre-fix state that motivated the change.

**Before.** Both directions get a fixed 4 MB send **and** receive buffer, and TCP_NODELAY:

```rust
// protocol.rs:137-142
let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
let _ = s.set_nodelay(true);
```

called on the sender's accepted socket (`sender.rs:1341`) and on the receiver's (`receiver.rs:1750`).

On Windows, setting `SO_RCVBUF` explicitly **disables receive-window autotuning** for that connection,
and `SO_SNDBUF` pins the send buffer at the value asked for instead of letting the stack size it. The
buffer then is a fixed amount of stale video the application cannot see or drop:

| link rate (1080p60) | 4 MB of buffering |
|---|---|
| 1 Gbps | 32 ms |
| 100 Mbps | **320 ms** |
| 40 Mbps (the Hardware "Gaming" preset, `settings_ui.rs:1086`) | **800 ms** |
| 20 Mbps | **1.6 s** |

A 1080p60 q85 frame is ~150–250 KB (AUDIT-LINK C7), i.e. 9–15 MB/s; 4 MB is **0.27–0.44 s** of video
at full rate — more than the 250 ms hard bound the soak enforces (`soak-link.ps1:119`).

Why this defeats the design: the newest-wins deque sheds *only* what is still in the app
(`sender.rs:436-455`). A blocking `write` (`protocol.rs:159-169` → `sender.rs:1390`) means the deque
drains as fast as the kernel accepts, so under a slow peer or a momentary stall the stale frames sit
in the kernel where nothing can drop them; they are then delivered as a burst, decoded
(`receiver.rs:2066-2084`) and mostly discarded by `take_due` (`receiver.rs:612-623`). The user sees a
fast-forward of old pictures and a spike in `frames_dropped`, and `queue_bytes` stays at 0 KB the whole
time (`RESULTS-PERF-BATCH.md:43` is therefore not evidence that nothing buffered).

**Cost.** Not measured (loopback never fills it). The arithmetic bound above is the cost; on the real
pair the question is whether a Wi-Fi hiccup costs 0.3 s or 1.6 s of catch-up. **[2PC]**

**Prove [2PC].** Two PCs, 1 GbE, `jpeg85`, then repeat with the router's bandwidth limit (or a
`netsh int tcp set global autotuninglevel=disabled` + a shaped link) at 40 Mbps:

```powershell
# sender PC (7950X3D)
$env:FERROUS_PERF_LOG="1"
target\release\examples\link_soak.exe --role sender --port 47900 --state D:\link\sender.jsonl --codec jpeg85 --seconds 300
# receiver PC (3900X)   (run each in its own shell; firewall must allow the exe)
$env:FERROUS_PERF_LOG="1"
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 --state D:\link\receiver.jsonl --seconds 300 --display-fps 60
```

Acceptance for the change: worst-window `handoff_ms_p95` ≤ 150 ms at 40 Mbps, and after a deliberate
1 s stall (disable the NIC for 1 s, or on one box use `soak-link.ps1 -SuspendSec 1`, which suspends the
sender process) the recovery burst is ≤ 2 pictures (`frames_dropped` delta ≤ 2) instead of 30+.
**Falsifier:** the 4 MB buffer never fills at 40 Mbps with a healthy receiver — then the number
only matters on packet loss, and L1 stays a documentation line.

**Fix — as built (S).** The pin is gone: `tune_socket` sets `TCP_NODELAY` and nothing else, so the
stack autotunes the window to the path's bandwidth-delay product. `FERROUS_LINK_SNDBUF` /
`FERROUS_LINK_RCVBUF` pin a size when a measurement needs one (opt-in, parsed by `parse_buffer`), and
`protocol::socket_buffers()` reports what the connection actually got. Both ends publish it (see
§14.1), so the UI/soak can print `app queue + kernel send + kernel receive` instead of implying
`queue_bytes` is the whole backlog. The alternative considered (a fixed 512 KB–1 MB) was rejected:
a fixed size is still a fixed amount of stale video on a slow path, and it would need its own tuning
per link. **This is the only change in this audit that can look *better* on loopback while making a
real link worse**, which is why the two-PC gate is not optional.

**Prove — as built.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -Keep` prints the kernel buffer sizes
and the worst-case backlog in the `send-queue depth` line; on the pair at 40 Mbps the post-hiccup
`frames_dropped` delta should be ≤ 2 instead of ~30.

---

### L2 — the record layer's >256 KB special case and its copies (S3, T, M) — **fixed 2026-12-08** — extends C7/C11

**Fixed 2026-12-08.** `MessageWriter` is one staging buffer per connection: `send` reserves 4 bytes,
copies the body in once, seals it **in place** (`Cipher::seal_region`, `protocol.rs:128-152`), fills the
length into the reserved bytes, and writes the batch with **one** `write_all` when the picture record
closes it (`protocol.rs:271-300`). Audio records ride along with the next picture, bounded by
`BATCH_MAX_BYTES`/`BATCH_MAX_HOLD` (20 ms) so audio-only stretches still leave. There is no
`BufWriter`, no per-message flush, and no per-frame `Vec`; `Cipher::open` decrypts in place and the
receive path hands that same buffer to the decoder (`receiver.rs:3684`), with `BodyPool` recycling it.
The nonce counter stays in lockstep because it advances exactly once per `seal_region`/`open` call
(`protocol.rs:120-126`), and the wire bytes are unchanged — `seal_and_open_happen_in_place_and_refuse_short_records`,
`the_nonce_counter_keeps_step_for_plaintext_links`,
`a_large_sealed_record_goes_out_whole_in_one_write_and_unchanged`, `one_frame_of_messages_costs_one_write`
and `the_record_buffer_is_reused_across_frames` pin all of it (`protocol.rs:668-850`). The pre-fix
description below is kept as the reason the change was made.

**Before.** `MessageWriter` wraps the socket in a 256 KB `BufWriter` (`protocol.rs:155`) and flushes
after **every** message (`protocol.rs:167`). `BufWriter` only buffers writes smaller than its capacity:
a 1080p q92 frame is frequently **300–600 KB**, and above 256 KB `std::io::BufWriter` writes the slice
straight through. `write_raw` is two calls (`protocol.rs:180-183`):

```rust
w.write_all(&(body.len() as u32).to_be_bytes())?;   // 4 bytes, own segment
w.write_all(body)
```

so for every large frame the 4-byte length is emitted as its **own TCP segment** and the body as
another — the very thing the comment at `protocol.rs:144-147` says was fixed. It is fixed only for
messages under 256 KB.

Copies per frame, PIN link (C7 still open at `protocol.rs:114-122`): `body.to_vec()` → AEAD → new `Vec`
→ `BufWriter` (bypassed above 256 KB) → kernel; on receive the body is allocated fresh
(`protocol.rs:204`) and then copied again for the decoder (`receiver.rs:2066`).

**Cost.** One extra small packet per large frame (1080p60: 60 extra segments/s — negligible bandwidth,
but it is a scheduling round trip per frame on a Wi-Fi link with power-save); the copies are
~0.5–1 MB/frame/client of memcpy (AUDIT-LINK C7: ~50–120 µs/frame). Not measured in-tree.

**Fix (M).** One buffer: `frame()` reserves 4 bytes at the front, writes `[len][kind][payload]`, seals
in place (`encrypt_in_place_detached`), sets the length, writes once. That closes C7 and C11 together
and removes the >256 KB branch. Risk: the nonce counter must stay in lockstep (`protocol.rs:164`), and
the wire bytes must be identical — the existing `seal_open_roundtrip_and_wrong_pin`
(`protocol.rs:277-290`) plus a byte-equality test pins it.

**Prove.** A test asserting `encode_record(300 KB)` is byte-identical to today's
`[len][sealed]`; then `pwsh -File tools/soak-link.ps1 -Minutes 10 -Pin 1234` before/after, comparing
`kbps`, `bytes_sent` and CPU seconds (acceptance: identical bytes, ≥3 % sender CPU saving).

---

### L4 — the handshake limiter counts successes, so C10's fast retry self-locks the receiver (S2, R, S) — **fixed in Phase 1 (§14.2)**

**Fixed in Phase 1 (§14.2)** — the paragraph below is the pre-fix state.

**Before.** `HandshakeLimiter::check` is called on every accepted connection **before** the handshake
(`sender.rs:598-602`) and increments the counter unconditionally
(`receiver.rs:791-816`; `entry.count += 1` at `:814`). The limit is 12 per 10 s per IP
(`receiver.rs:737-739`). Nothing distinguishes a completed session from a failed guess.

Today the flat 2 s reconnect sleep (`receiver.rs:899-904`) keeps a flapping receiver at ~1 attempt per
2 s, i.e. 12 per 24 s — under the limit. **C10 proposes 250 ms retries for the first 10 s.** At 250 ms
that is 12 attempts in 3 s → the limiter refuses the peer for the rest of the window, and the user sees
"too many pairing attempts from 192.168.x.y (limit 12 per 10 s). Check the PIN…"
(`receiver.rs:752-759`) on a link whose PIN is correct. A receiver that is retrying because its decoder
watchdog fired (`receiver.rs:2210-2213`) would do exactly that.

So C10's "risk" note in AUDIT-LINK (`:418-419`) is now a concrete blocker, not a caution.

**Cost.** Zero today; a support case the day C10 lands. This is why L4 is ranked **above** C10's value.

**Fix (S).** Count **outcomes**, not attempts: keep a per-IP `Attempts` with `failures`, and only
increment on a failed handshake (the `Err(e)` arm at `sender.rs:629-647` already receives the result);
optionally keep a *concurrency*-only check for the pre-handshake path. Two lines moved, one test
(`twelve_handshakes_per_window_then_a_refusal_with_advice`, `receiver.rs:2897-2917`, needs a
"successful handshakes do not count" case). **Do this before C10, not after.**

**Prove.** `cargo test -p ferrous-link handshake` (new case), then
`pwsh -File tools/soak-link.ps1 -Minutes 10 -KillAtSec 120` with `-MaxReconnectSec 1.5`: the reconnect
gate must pass with **zero** "too many pairing attempts" lines in the sender log.

---

### L15 — withdrawn: the rtt/2 term is the sender-sampling correction, not a bias (examined, correct)

**Status: withdrawn 2026-12-07, before any code was written for it.** Re-reading the PING/PONG
construction shows the half-RTT is not phantom latency:

* the receiver stamps its PING with its own wall clock (`sent`, `receiver.rs:2223-2231` block) and
  measures `rtt = now - sent` when the PONG arrives;
* `remote` is the **sender's** clock when it *received* the PING, i.e. ~rtt/2 before the receiver read
  the PONG;
* so `offset = remote + rtt/2 - now` estimates `remote_clock(now) - local_clock(now)` — the sender's
  clock *at the receiver's now*, which is exactly what `lat = shown_wall + offset - ts` needs.

Subtracting the term, as this audit first proposed, would make every reported latency ~rtt/2 too
**low** and let a link that is actually late pass the 150 ms target. The only real residue is path
**asymmetry** (downstream ≠ upstream delay), which no RTT-based method can measure; a dedicated
one-way echo (`kind::ECHO` carrying the receiver's receive time) would be needed, and it is not worth a
protocol change for a few milliseconds.

**What to keep from the original finding:** `due` is built from the pacer's sliding minimum transit
(`receiver.rs:1635-1660`) while `latency_ms` uses the ping offset, so the two halves of the published
number rest on two different delay estimates. They agree on a symmetric path and can differ by the
asymmetry; that is documented in `timing.rs`, not fixed.

**Prove (already true).** The unit test `handoff_latency_is_scheduled_plus_the_consumers_lateness`
(`receiver.rs`) pins the arithmetic; no change is needed. **[2PC]** only if the asymmetry ever matters:
inject 10 ms egress-only delay and compare against 10 ms symmetric — the residue is the asymmetry.

---

### Packet sizes, pacing, and what is *not* reordering

* **One frame = one record.** A 1080p q85 picture (~150–250 KB) is 100–170 TCP segments of 1460 B; the
  q92 default (~300–600 KB) is 200–410. The sender writes them back-to-back
  (`sender.rs:1390` → `protocol.rs:159-169`); there is **no application pacing** — the kernel paces by
  the congestion window, and the receiver reassembles and decodes one picture. That is correct for
  latency; the price is that a single lost segment stalls the whole record (below).
* **Pacing exists at two ends only:** the engine's tick cadence
  (`ferrous-engine:6126-6133`) decides *when* a frame is offered, and the receiver's pacer
  (`receiver.rs:1627-1685`) decides when it is shown. Nothing paces *bytes*.
* **Reordering is not a network event here.** TCP preserves order, so the only "reordered" the
  receiver can observe is a sender wall-clock step backwards
  (`quality.rs:23-26`, detected at `receiver.rs:1693-1700` and deliberately not counted as reorder).
  The orderer at `receiver.rs:1931-1946` reorders *decode completions*, not packets. Any future
  datagram transport (QUIC, a "Link over UDP" mode) removes that assumption and makes
  `quality.rs`'s reorder/loss counters mean what their names say.
* **Frame-level recovery after loss is the retransmit RTO, not the app.** Windows' minimum RTO is
  ~300 ms; a lost segment at 1080p60 therefore shows up as one ~300 ms stall followed by the burst
  described in §"what a 0.5 s hiccup actually does". There is no FEC, no slicing, no partial decode
  (`protocol.rs:19` allows a 64 MB record; nothing is split). **[2PC]** to quantify at 1 % loss.

### Network items already judged correct — do not "optimise"

| thing | where | why |
|---|---|---|
| `TCP_NODELAY` on both ends | `protocol.rs:141`, `sender.rs:597` | a 17-byte REPEAT must not wait for a delayed ACK |
| one record per frame, never split | `sender.rs:757`, `protocol.rs:180` | keeps a frame atomic for the decoder; the cost is §L1 (buffer), not framing |
| discovery beacon on every interface + subnet broadcast + localhost, 1 Hz, TTL 1 | `discovery.rs:129-163` | the laptop-with-a-VPN case; 2–3 UDP packets/s is cheap |
| `last_known_address` (64 names) so a saved link reconnects without beacons | `discovery.rs:171-207`, `receiver.rs:661-681` | a firewall change must not orphan a saved Link |
| connect timeout 3 s, session silence 3 s, sender liveness 5 s | `receiver.rs:1749`, `:2004`, `sender.rs:1404-1417` | distinct, deliberate deadlines |
| the queue budget and its codec-dependence | `sender.rs:169-188` | 2 s of the codec's own stream, not a flat 48 MB |

**MTU:** there is no application-level MTU assumption and none is needed for correctness (TCP
segments). The cost is entirely L1 + the fact that one lost segment stalls a whole JPEG (there is no
slicing, no FEC, no partial decode). On Wi-Fi that is the difference between "JPEG is the low-latency
codec" and "JPEG is a 300 ms-recovery codec"; the settings text already tells users to pick Hardware
on Wi-Fi (`settings_ui.rs:1050`, `:1092`). Do not add slicing in the beta.

**What a 0.5 s hiccup actually does** (the question the brief asks), end to end:

1. sender's writer blocks in `write` (`sender.rs:1390`); the ordered channel keeps accepting audio
   (`sender.rs:362`, unbounded) and accumulates ~96 KB;
2. the per-client video deque fills to 3 and then drops the oldest (`sender.rs:441-455`) —
   `frames_dropped` rises ~30;
3. up to 4 MB of video sits in the kernel (§L1); nothing counts it;
4. when the socket drains, the receiver decodes the burst up to its bounded job queue (`workers * 2`,
   `receiver.rs:1852`; the excess is dropped at `:2074-2083`), then `take_due` shows only the newest
   due picture and counts the rest dropped (`receiver.rs:612-623`) — so the display **resyncs to
   live** rather than replaying 0.5 s. That is correct behaviour and it is the receiver's only resync
   mechanism;
5. the pacer is unaffected (`base` is a sliding minimum, `receiver.rs:1651-1658`), so no permanent
   latency shift;
6. audio: the ordered queue holds at most 2 s of PCM (`sender.rs:185-187`), so a 0.5 s hiccup stays
   inside the sender's budget; at the receiver every chunk's due time is now in the past, so
   `run_audio` releases them all in **one** batch (`receiver.rs:1208-1221`). The mixer keeps 60 ms and
   drops the rest silently (`ferrous-audio/src/lib.rs:1126`), so the user hears ~60 ms, loses ~0.44 s,
   and `audio_chunks_dropped` stays 0 (§L6). The line then resumes on the picture clock, so there is no
   permanent A/V shift.

---

## 6. Receiver (L5, L6, L7; C5 residual above; C6/C11 still open)

### L5 — `frames_late` / `late_permille` saturate by construction (S2, O, S) — **fixed in Phase 1 (§14.3)**

**Fixed in Phase 1 (§14.3)** — the paragraph below is the pre-fix state.

**Before.** A picture counts as late if the pacer had to move its due time forward **or** if the
consumer took it more than `DISPLAY_LATE_US = 5_000` µs after its due time:

```rust
// receiver.rs:357-364
let age_us = displayed_us.saturating_sub(stamp.due_us);
self.handoff_age.record(age_us);
let late = stamp.late || age_us > DISPLAY_LATE_US;
if late { self.frames_late.fetch_add(1, ...); }
```

`due_us` is set by the pacer (`receiver.rs:1684`) on a cadence of one frame; the consumer polls on its
own tick (`receiver.rs:602-610`) and `take_due` hands over whatever is due *now*. So `age` is
uniformly distributed over one poll interval, and **at 60 Hz the mean age is 8.3 ms**: the counter
labels ~70 % of the pictures late on a perfectly healthy link.

The recorded run is exactly that: `late 523‰` with `latency p50 25 ms`, `drop 11` of 3 609
(`REPORT.md:108-110`). It is not a fault of that run; it is the instrument.

The adaptive delay is **not** affected — `Pacer::due` computes its own `late` from
`ready > due` (`receiver.rs:1666`), i.e. decode lateness, before the clamp. So this poisons the
counters and `quality.rs`'s `late_permille` (`quality.rs:292-297`, denominator at `:354-362`), not the
latency control loop.

**Cost.** Every future decision that reads `late_permille` — the perf log's `late` field
(`receiver.rs:410-415`), the soak's quality block (`REPORT.md:110`), any "is this link healthy"
question — is reading a number that is ~0.7 when nothing is wrong and cannot go above 1.0. It hides a
real late-frame problem inside its own baseline.

**Fix (S).** Define late as "missed its slot", not "not shown the instant it was due": late iff
`age_us > period_us + DISPLAY_LATE_US`, where `period_us` is the **link's own** frame period (the
receiver already has it from the Hello, and `Timeline` can be given it). Then a picture that slipped
past its own slot is late, and the consumer's poll phase — which is what the current number measures —
no longer matters.

**Prove.** Unit test in `receiver.rs`'s test module: push pictures at 16.7 ms spacing, sample
`take_due` at 60 Hz and 240 Hz, assert the late fraction is < 5 % in both. Today the two differ by an
order of magnitude (~0.7 at 60 Hz, ~0.05 at 240 Hz) — **that poll-rate dependence is the bug's
signature**, and removing it is the acceptance. Then `pwsh -File tools/soak-link.ps1 -Minutes 10` and
read the perf-log `late_permille`: it must drop from ~500 to < 20 with `handoff_ms_*` unchanged.

---

### L6 — the mixer silently drops Link audio that the link crate thinks it delivered (S2, R/L, S) — **fixed in Phase 1 (§14.5)**

**Fixed in Phase 1 (§14.5)** — the paragraph below is the pre-fix state.

**Before.** `run_audio` pops **every** chunk whose due time has passed and hands them to the sink in one
call:

```rust
// receiver.rs:1208-1221
Some(due) if due <= now => {
    let mut out: Vec<f32> = Vec::new();
    while let Some(c) = q.chunks.front() { if c.due_us > now { break } ... out.extend_from_slice(&c.samples) }
    if !out.is_empty() { (line.sink)(&out); }
}
```

The sink is the mixer channel: `ferrous-engine:8535-8538` (`c.push(samples)`). The mixer keeps at most
**60 ms** per channel and **discards the oldest excess with no counter**:

```rust
// crates/ferrous-audio/src/lib.rs:1126 (cap), :1161 (call), :1365-1372 (drain)
max_queue: n * 6,                       // 480 frames * 2 ch * 6 = 60 ms
if q.len() > max_queue { q.drain(..excess - excess % CHANNELS); }
```

So after any stall longer than 60 ms, the link hands over e.g. 300 ms in one call, the mixer keeps the
last 60 ms and silently drops 240 ms. `audio_chunks_dropped` (`receiver.rs:106`) stays **0**, because
the drop happens after the sink returned. The soak's audio gate counts *samples handed to the sink*
(`soak-link.ps1:115-118` via `link_soak`), so it cannot see this either.

Second, smaller effect: a batch larger than one mixer tick makes the first audible chunk start up to
10 ms late (the mixer's tick is 10 ms, `ferrous-audio/src/lib.rs:995`).

**Cost.** One audible gap per stall > 60 ms, invisible in every number the product publishes. On a
healthy loopback run: zero (nothing stalls). On the 3900X with a game and a decoder burst: plausible.

**Fix (S).** Two changes: (1) cap the batch in `run_audio` to ≤ 3 chunks (60 ms) and count the rest in
a new `audio_samples_cut` counter on `ReceiverStats`; (2) add a `dropped_samples` counter to the
mixer's `drain` (audio lane) so the second path is attributable. (1) alone makes the loss visible and
keeps the sink call at the natural size.

**Prove.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -Width 3840 -Height 2160` with
`$env:FERROUS_PERF_LOG=1`: acceptance `audio_chunks_dropped == 0` **and** `audio_samples_cut == 0` in
a quiet run; under `-SuspendSec 2` both may be non-zero and must equal the gap. **Falsifier:** the
mixer never trims in a 1080p60 run — then (2) is the only useful half.

**Two-machine note.** The real A/V offset is still unmeasurable from the public API (the sink receives
`&[f32]` with no timestamp, `receiver.rs:24`); the harness reports a proxy only
(`link_soak.rs:34-40`). **[2PC]** with a recorded clip (`CHECKLIST.md`) is the only real check, and
§L6's 60 ms mixer queue is part of whatever that offset turns out to be.

---

### L7 — `decode_errors` is not decode errors (S2, O, S) — **fixed in Phase 1 (§14.4)**

**Fixed in Phase 1 (§14.4)** — the paragraph below is the pre-fix state.

**Before.** Two different events increment it:

* a real decode failure: `receiver.rs:1937-1940` (`d.frame.is_none() && !d.repeat`);
* the decoder's job queue being full: `receiver.rs:2078-2081` (`TrySendError::Full`).

The second is a *backlog* drop — the 3900X at 1080p120 or 4K will do this routinely with a perfect
JPEG decoder. It is published as `decode_errors` in `LinkReceiverState` (documented "Decode attempts
that failed", `ferrous-engine:99-100`), in the FFI (`outputs.rs:990`), and read by the docks/soak as an
error.

**Cost.** A wrongly-diagnosed receiver: the first thing anyone looks at after "the picture stutters" is
decode errors, and they are non-zero for a perfectly working decoder that is merely behind.

**Fix (S).** Split: `decode_errors` (the `None` path) and `decode_backlog_drops` (the `Full` path,
which is also already counted in `frames_dropped`). Publish both. One test.

**Prove.** `-Width 3840 -Height 2160 -Fps 120` loopback (or
`pwsh -File tools/link-idle-check.ps1 -Mode overload -OverloadPreset uhd120`): acceptance
`decode_errors == 0` while `decode_backlog_drops > 0`.

---

### C6 / C11 still open on the receive path (no new finding, current lines)

* `LosslessDecoder::decode` allocates `vec![0u8; total]` per frame (`codec.rs:389`) and
  `lz4_flex::decompress_size_prepended` allocates a `Vec` per chunk (`codec.rs:403`, 16 chunks at
  1080p). AUDIT-LINK C6 stands; the *encoder* side was already fixed with reusable scratch
  (`codec.rs:255-284`), so only the decode half remains.
* `let job = (seq, arrived, p.to_vec());` (`receiver.rs:2066`) still copies the payload, and
  `protocol.rs:204` allocates the body. `docs/archive/PERFORMANCE.md:85-87` still claims the copy is gone.

---

## 7. GPU path (L9, L10; C8 folded in)

### L9 — GPU-resident Link pictures are a one-shot, process-wide decision (S3, T/R, M)

**Today.** Four independent switches decide whether a hardware-link picture stays on the GPU, and each
of them can only be answered once:

1. **The adapter is fixed when the decoder is built.** `MfDecoder::build` reads `crate::gpu_frames()`
   once and creates its D3D11 device on that adapter (`mfdec.rs:88-107`). Turning the setting on later
   does nothing until the stream session restarts — which the UI admits (`settings_ui.rs:883`: "Takes
   effect when the Link reconnects or on restart").
2. **A single failed publication disables it for the session.** `publish_shared` returning `None`
   because all 4 ring slots are still referenced (`gpu_ring.rs:205-212`, `mfdec.rs:333-335`) sets
   `gpu_failed = true` (`mfdec.rs:229`) and every later picture takes the `CopySubresourceRegion` +
   `Map` + per-row CPU copy path (`mfdec.rs:234-283`). That is C8, still open.
3. **Any CPU consumer disables it for every receiver in the process.**
   `LinkReceiver::latest_frame` finds a `frame.gpu`, logs once and calls
   `crate::set_gpu_frames(None)` (`receiver.rs:925-934`) — a *global* static (`lib.rs:57`). One Link
   source drawn by a CPU path (a plugin filter needing pixels `ferrous-engine:8152-8160`, a
   `LinkSourceTarget::Source` target, the CPU compositor) turns GPU frames off for every other
   hardware Link on that PC. The engine re-derives the flag on the next device probe
   (`ferrous-engine:6565-6567`, `6792-6800`), so it can flip on again — a slow oscillation if both
   consumers keep running.
4. **The ring is 4 slots** (`gpu_ring.rs:22`) and the timeline may hold 32 (`receiver.rs:486`), so
   slots run out whenever a consumer is a few pictures behind, i.e. exactly when the fallback is most
   expensive.

**Cost.** With GPU frames off (the default): per 1080p frame, `CopySubresourceRegion` to a staging
texture + `Map`/`Unmap` + a 3.11 MB row-by-row CPU copy (`mfdec.rs:259-281`) and then an upload in the
compositor. With them on: none of that — 3.11 MB read-back + ~3.11 MB upload removed per frame
(≈ 370 MB/s at 60 fps of PCIe traffic and one full-frame CPU copy). B7 measured the same trade for
media: "4K60 ~3-8 % CPU, 0 readbacks, 60 fps vs 19-31 % and 38-52 fps on the readback path"
(`BEYOND-OBS.md:421`). A Link at 1080p60 should show a smaller but real version of that. **Not
measured for Link in this tree** — the harness cannot enable it (no `--gpu-frames` in
`link_soak.rs:192-299`).

**Why it is off.** The default is `gpu_link_frames: false`
(`D:\soak\b2-30m\seed-settings.json:16`), the setting requires GPU capture to be on as well
(`ferrous-engine:6792`), and both C8 and (3) above are reasons not to turn it on until the fallback and
the "who wants pixels" question are per-receiver.

**Fix (M).** (a) Make the fallback temporary: count consecutive `None`s and retry `publish_shared`
every 1 s (C8). (b) Replace the global `set_gpu_frames(None)` from a poll with a per-receiver
"pixels wanted" flag, or a consumer count the engine maintains. (c) Rebuild the decoder when the
setting flips (or apply it per picture). (d) A harness flag `--gpu-frames` in `link_soak` so the
feature can be measured at all — and in that mode the harness's receiver must poll
`latest_nv12_frame` (`link_soak.rs:705` currently uses `latest_frame`, which by itself disables GPU
frames at `receiver.rs:925-934`).

**Prove.** After (d), on one machine:
`target\release\examples\link_soak.exe --role sender ... --codec nvenc:6000` and a receiver with
`--gpu-frames` on: compare receiver CPU seconds and `working set` against the same run with the flag
off; then stall the receiver's poll for 2 s (`--pause-poll-at`) and assert the CPU rate returns within
1 s and exactly one fallback line is logged (C8's acceptance). **[2PC]** for the 2070S number
(the 4070 Ti SUPER's decode engine is not representative).

---

### L10 — the GPU path pays an avoidable full-BGRA copy (S4, T, S/M)

**Today.** `publish_shared` converts NV12→BGRA into `GpuOut::bgra` with the video processor
(`mfdec.rs:329`), then hands that texture to `Ring::publish`, which `CopyResource`s it into a ring slot
(`mfdec.rs:333-335` → `gpu_ring.rs:226-239`). `Ring::publish_current` exists precisely to publish a
slot the caller has drawn into (`gpu_ring.rs:243-277`) and is used by capture, not by the decoder here.

**Cost.** One extra 8.29 MB GPU-to-GPU copy per frame (0.02–0.05 ms of GPU time and ~0.5 GB/s of VRAM
bandwidth at 60 fps), plus one more full-size texture resident. `GPU-BUDGET.md` classifies this as
*removing* work, so it is allowed, but it must be measured before claiming.

**Fix (S/M).** Give `GpuOut` one output view per ring slot (four `D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW`s
over `Ring::slot_texture(i)`), `acquire()` a slot, `VideoProcessorBlt` into it, `publish_current(i)`.
Saves the copy; keeps one texture instead of two.

**Prove.** `pwsh -File tools/gpu-probe.ps1 -Launch` with a hardware Link and GPU frames on, before/after
GPU pass time and frames/s; and `pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec nvenc:6000` for
pixels (SSIM against the readback path). Acceptance: GPU time per frame lower, `handoff_ms_p95` within
1 ms, no dropped frames.

---

### JPEG decode offload does not exist (statement of fact for §4 of the brief)

There is no hardware JPEG decode path and no offload to add to one: JPEG is always decoded by
`JpegDecoder` on a CPU worker (`codec.rs:207-240`, `receiver.rs:1885-1891`), and the only "GPU decode"
is the Media Foundation H.264/HEVC path for the `Stream` codec (`mfdec.rs`, `native.rs`).
So on a `jpeg85` link the receiver's decode cost is entirely CPU (p50 11.04 ms on the *sender's* 16-core
box with 16 encoders running, `REPORT.md:109`), and `gpu_link_frames` buys nothing for JPEG links — it
only removes the read-back for hardware links.

---

## 8. Quality (L3, L11; C12 folded in)

### L3 — a scaled or 4:4:4 JPEG link loses the zero-copy YCbCr path (S1, T, M) — extends C12 — **fixed in §14.16**

**Fixed in this batch (§14.16).** The GPU pass now writes the Link's size and either chroma layout, so
a scaled 4:2:0 link and a 4:4:4 link both encode from the GPU's YCbCr with no BGRA read-back. Measured
(1920x1080 canvas → 1280x720 JPEG at q85): the fallback's ~36 ms of sender CPU a frame (≈2.2 cores at
60 fps) falls to ~4.7 ms (≈0.28 cores, receiver included); the path counters go `bgra 600 → 0`,
`gpu_yuv 0 → 600`. Decoded against a Lanczos-3 reference the GPU picture is **better** at 1080p→720p
(+0.49 dB / +0.005 SSIM at 4:2:0, +3.57 dB / +0.005 at 4:4:4) and parity at 3:1 (−0.24 dB, both
≈23 dB). The paragraphs below are the pre-fix state that motivated it; §14.16 has the implementation,
the pixel evidence and the tests.

**Before.** The engine only produces JPEG-ready YCbCr when the Link's size **equals the canvas** and
chroma is 4:2:0:

```rust
// ferrous-engine/src/lib.rs:5115-5140
let canvas_size = |l: &ActiveLink| l.cfg.width == 0 || l.cfg.height == 0
    || ((l.cfg.width & !1), (l.cfg.height & !1)) == (video.base_width, video.base_height);
let jpeg_420 = |l: &&ActiveLink| matches!(l.cfg.codec, LinkCodec::Jpeg { full_chroma: false, .. }) && canvas_size(l);
```

and `jpeg_needs_bgra = jpeg_yuv_links && !jfif` (`:5204`) turns on the full BGRA read-back for
everything else. The sender then finds `(f.width, f.height) != (w, h)` and scales on the CPU, inside the
worker:

```rust
// sender.rs:745-753
Some(yuv) if f.nv12_jfif && !full_chroma && (f.width, f.height) == (w, h) => enc.encode_jfif_nv12(...)
_ => enc.encode(&codec::scale(&f, w, h), q, ts),
```

`codec::scale` is a float-per-pixel 4×4-sampled box filter with nested rayon (`codec.rs:51-87`).

So a 1080p canvas sent as a 720p Link (the obvious way to save bandwidth on Wi-Fi) costs, per frame:
8.29 MB GPU→CPU read-back (`compositor.set_bgra(true)`, `:5208-5215`), 8.29 MB read + 3.69 MB write in
the box filter, in whichever worker takes the job. At 60 fps that is ~0.7 GB/s of extra memory traffic
plus a full-frame filter — of the order of one core **[H]**, and the box filter's 4×4 sampling is also
the reason a downscaled JPEG link can look softer/aliasier than the Hardware path.

**Cost.** Not measured (no Link in any app soak; `frames_from_gpu_yuv` is published
(`sender.rs:71`, `outputs.rs:945`) but the egui dock does not show it (`docks.rs:708-786`), so nobody
sees whether the zero-copy path is even active). **[H]** ≈ one core at 1080p→720p60.

**Fix (M).** Extend the compositor's sized NV12 pass (`set_nv12_size`, `ferrous-engine:5199-5203`, used
by hardware links) to the **JFIF** variant: set `set_nv12_jfif(true)` *and* `set_nv12_size(link_size)`
so `nv12_jfif` frames arrive at the Link's size and `encode_jfif_nv12` is taken. Keep `codec::scale`
for lossless and for the rare mismatch. Crosses into `ferrous-render` (the JFIF shader already scales:
`gpu.rs:7429-7449`); coordinate with the render lane.

**Prove.** `pwsh -File tools/soak-link.ps1 -Minutes 5 -Width 1280 -Height 720` vs
`-Width 1920 -Height 1080`, same content, `$env:FERROUS_PERF_LOG=1`: acceptance ≥ 15 % lower sender CPU
seconds at 720p and `frames_from_gpu_yuv > 0` on the scaled link. Pixels: SSIM of the decoded 720p
picture against today's box-filter output (a different kernel changes the picture, so this is a
*parity* gate, not an equality gate).

---

### L11 — no bandwidth estimate, no adaptive quality, and the default is untested (S3, T, M) — **closed by evidence 2026-12-08**

**Status 2026-12-08: closed by evidence; the product default is unchanged.** The three facts below are
the 2026-12-07 state. Since then:
* the shipped default **is measured**: `link_bench` gained `--quality N` / `--adapt 0` and
  `docs/archive/wip/perf/LINK-QUALITY-MEASURED.md` records q92 at **+28.7 % bytes and +31 % CPU over q85**
  (loopback, 30 s and 75 s rows, contention marked). `link_soak` still only knows `jpeg85`/`jpeg95`
  and the pair matrix stays at q85;
* the sender is no longer blind: `SenderStats` carries a 1 Hz EWMA of bytes accepted vs offered
  (`sender.rs` `estimate_kbps`/`wire_kbps`) and a `QualitySteps` up/down counter, and
  `FERROUS_LINK_ADAPT=0` is the product's escape hatch. On loopback the controller **never stepped**
  (the socket absorbed ~511 Mbps), which is the honest result: the band protects a saturated socket,
  not CPU or decode latency;
* the default stays **q92** — a product call the measurement informs rather than overrides. Whether
  q92 fits a real 1 GbE link is the pair's question (`docs/archive/wip/perf/LINK-PAIR-MATRIX.md`).

The 2026-12-07 description and its fix plan are kept below.

**Today.**

* Quality is a static per-link setting: `LinkCodec::Jpeg { quality, full_chroma }`
  (`ferrous-core/src/settings.rs:901-919`), default **92** (`settings.rs:961-964`), UI slider 30–100
  (`settings_ui.rs:1042`), switching codec resets it to 92 (`settings_ui.rs:1028`).
* The sender measures its own rate (`kbps`, `sender.rs:1174-1178`) and the receiver its own
  (`receiver.rs:2234-2246`) and **nothing reads either** to change anything.
* Every measured Link number in this tree is at **q85** (`link_soak` default, `link_soak.rs:130-134`;
  soak default `soak-link.ps1:88`), and the harness cannot even express 92 — `parse_codec` knows only
  `jpeg85`, `jpeg95`, `jpeg85-444`, `lossless`, `*:kbps` (`link_soak.rs:148-176`).

So the shipping default is 30–60 % more bytes and more encode time than the number that was validated,
and there is no path back down when a network cannot carry it.

**Cost.** **[H]** at 1080p60, q92 vs q85 is roughly +35 % bytes (≈ 12–20 MB/s ≈ 100–160 Mbps) and
+20–40 % encode time; on a 100 Mbps link q92 simply does not fit, and the failure mode is L1's kernel
buffering, not a clean fallback. Prove it in 10 minutes with `link_bench` (below).

**Fix.** Two halves:
* **S, harness only (do first):** add `jpeg92` and `--quality N` to `link_soak`/`link_bench` so the
  shipped default can be measured. No product code.
* **M, post-beta (owner decision):** a 1 Hz controller in the sender: if the receiver's hand-off p95
  (it would need to come back over the wire — a protocol addition) or the local
  `queue_bytes`/`kbps` say the link is over its budget, step quality down 92→85→78→70 with hysteresis
  and back up after 30 s clean. A wire-free v1 can use only local signals (queue cuts, `queue_bytes`,
  `frames_dropped`) — cheaper, still useful: it can see the *sender's* congestion but not the
  receiver's decode. Product decision; do not do it in the beta without the owner.

**Prove.** `cargo run --release -p ferrous-link --example link_bench -- jpeg85 30 1920x1080 60` and the
same with `jpeg95`/`jpeg92`: record kbps, receiver fps, sender drops. Acceptance for the harness change:
the default can be benchmarked. Then **never** ship a quality the benchmark has not covered.

**Two-machine [2PC].** The trigger thresholds only mean something with a real NIC: 1 GbE never
congests at q92, Wi-Fi does.

---

### Colour, chroma and artefacts (measured comparison the brief asks for)

The two paths use different matrices **by design and consistently**: JFIF YCbCr is BT.601 full range
(`gpu.rs:949-951`, `7430-7449`; `codec.rs:161-165`), NV12 is BT.709 limited
(`ferrous-core/src/frame.rs:136-161`, `mfdec.rs:365-370`). Both round-trip correctly, so there should
be **no colour shift** between a JPEG link and a Hardware link — but that has never been measured, and
the pieces live in different lanes (render shader, turbojpeg, MF video processor).

Artefacts that are *expected* and documented rather than bugs: 4:2:0 chroma smears coloured text/HUD
edges (why `full_chroma` exists, and why it costs a read-back, §L3); q92 banding in gradients at 4:2:0;
and the box-filter softening of a scaled link (§L3).

**Prove (one machine, 20 min).** Send the same static test picture through `jpeg85`, `jpeg85-444` and
`nvenc:20000`, decode each with the receiver, and compare against the local canvas grab: mean ΔE
(CIEDE2000) and SSIM per path. Acceptance: ΔE p95 ≤ 3 for both lossy paths and no hue rotation
(Δh ≤ 2°) — a shift above that is a matrix bug, not a bitrate effect. Record it once in the bench
folder; it is a one-off, not a gate.

---

## 9. Robustness (L8, L12, L13, L14, L17, plus clock/generation/multi-receiver)

### L8 — receiver memory with a Link has never been measured; the bounded worst case is large (S3, M, S→M) — **instrumented in Phase 1 (§14.6)**

**Instrumented in Phase 1 (§14.6)** — the paragraph below is the state before the gauge existed.

**Before.** Three sets hold decoded pictures at 1080p BGRA (8.29 MB each):

| holder | bound | bytes at 1080p BGRA |
|---|---|---|
| `Timeline` queue + current | `TIMELINE_MAX = 32` (`receiver.rs:486`) + 1 | **265–273 MB** |
| `FramePool` per JPEG decode worker | 6 buffers (`ferrous-core/src/frame.rs:180`), one pool per worker (`receiver.rs:1883`), 2–8 workers (`receiver.rs:1846-1851`) | up to **398 MB** (8 × 6) |
| `LinkReceiver::bgra` cache | 1 | 8 MB |

`FramePool` only keeps buffers whose `Arc` it handed out (`frame.rs:185-212`), and `take` reuses one
only at strong_count 1 (`frame.rs:189-193`), so the 398 MB is a *ceiling*: buffers also referenced by
the timeline are not extra memory. The realistic steady state is 1–2 buffers per worker plus the
timeline. But 32 pictures in the timeline is reachable by design — a 4 MB kernel burst (§L1) is ~16–30
frames — and that alone is 265 MB transient.

None of this has been measured with a Link: the app soaks have `links: []`, and the Link soak's
2-minute rule leaves receiver memory **UNMEASURED** (`RESULTS-PERF-BATCH.md:47`).

**Cost.** Worst case ~400–660 MB on the 3900X, on top of an app that already averages ~900 MB
(`D:\soak\b2-30m\soak.md:25`). Typical much lower. The question the brief asks — "memory growth over
2 h" — is unanswerable today.

**Fix (S, measurement first).** Run the 30-minute Link soak with memory enforced
(`soak-link.ps1` needs ≥2 min of 1 s samples; 30 min gives 1 800) and record the slope. The ring cap
is now **adaptive** (§14.12) — sized from the measured p95 between 4 and 32 pictures — so a quiet
link no longer sits at the 265 MB ceiling; the remaining lever is (b) make `FramePool` cap by bytes
(e.g. ≤2 buffers per worker for BGRA) — saves up to 250 MB. The 30-minute run now also asserts the
retained count against the published cap.

**Prove.**
`pwsh -File tools/soak-link.ps1 -Minutes 30 -Codec jpeg85 -Keep` and read the "receiver memory" line:
acceptance slope ≤ 3 MB/min (the script's own gate) **and** `start ≈ end`; plus
`Get-Process link_soak | Select Id,CPU,WorkingSet64` once a minute, identifying roles by
`(Get-CimInstance Win32_Process -Filter "Name='link_soak.exe'").CommandLine`.
Do it with a 4K120 burst in the middle (`-Fps 120`) so the 265 MB transient is exercised, not just the
steady state.

**[2PC]** for the 2 h run: the growth question is about the real pair, and a leak in a decoder pool
shows up over hours, not 30 min.

---

### L17 - receiver CPU contention is the wrong way round (S3, T, S) - **fixed, on by default (§14.13, measured §14.21)**

**Today.** The sender lowers every encode worker to below-normal priority
(`sender.rs:732`, `855`, `1013` → `ferrous_core::cpu::background_thread_priority`, `cpu.rs:110-118`).
The receiver's JPEG decode workers did **not**:

```rust
// receiver.rs — the decode worker spawned with no priority call
thread::Builder::new().name(format!("link-decode-{i}"))
```

and neither did the presenter/orderer nor the two hardware-stream decoders. On the real pair the
receiver is the **3900X that is also encoding** (NVENC host + game), so 8 normal-priority decode
workers compete with the encoder's feed threads and the render thread, while the sender's equivalent
work is politely backgrounded.

Secondary contention: the consumer's `take_due` takes the same `Timeline` mutex the presenter and the
socket thread take, on the **render thread**. A burst push/trim holds it while dropping up to the cap,
so a hiccup can put a few hundred microseconds on a render tick. Bounded, but on the frame-critical
path.

**Cost.** **[H]** 5–15 % of the receiver's frame budget during a burst, and one possible source of the
decode p95 tail (`p99 13.72 ms` on a faster CPU, `REPORT.md:110`). Not measurable on one machine
because the decode workers and the encoder share the same box in a loopback run — which is precisely
why the loopback number is pessimistic *and* cannot be attributed. **[2PC]**.

**Fixed, and on by default (§14.13, measured §14.21).** `receiver::WorkerPriority` +
`apply_decode_priority()` (thread priority, not process) at the top of the decode workers, the
presenter/orderer and the two hardware-stream decoders. The default is **below normal** (owner
decision 2026-12-08): on the pair the receiver is the encoder host, and the sender already backgrounds
its own workers, so giving way is the right way round. `FERROUS_LINK_DECODE_PRIORITY=normal` (or
`0`/`off`) turns it off. What was measurable on one machine is in 14.21 (the OS priority of every
worker kind, and the direction of the trade under contention); the p95/game check is still the pair's.

**Prove [2PC].** Receiver side: `Get-Process link_soak | Select CPU` seconds/min before and after, with
the app's encoder running, plus `decode_p50/p95/p99` from `FERROUS_PERF_LOG=1`, run once with the switch
off (`=normal`) and once with the default. Acceptance: p99 not worse, p50 unchanged (a priority change
must not slow the common case), no `frames_dropped` increase, and the game/encoder keeps its frame
rate.
**Falsifier:** p50 and p99 unchanged → the contention is elsewhere (the render thread's mutex, above);
the default stays on anyway (it costs nothing without contention), but the *gain* claim is withdrawn.

---

### L12 — the shell cannot show what the link crate measures (S3, O, S)

**Today.** The egui Stats dock renders seven receiver rows (`docks.rs:801-901`) from
`LinkReceiverState` (`ferrous-engine:78-124`). Three gaps:

1. `audio_chunks_dropped` exists on `ReceiverStats` (`receiver.rs:106`) but is **not** in
   `LinkReceiverState` and not mapped (`ferrous-engine:174-197`) — so C9's counter, added for exactly
   this, is invisible to both shells.
2. The FFI's receiver entry emits only `connected, error, fps, kbps, rtt_ms, latency_ms,
   frames_dropped, frames_late, decode_errors, receiver_quality` (`outputs.rs:975-993`). Hand-off
   p50/p95/max, `frames_idle_skipped`, `stale_frame_polls`, `connected_secs`, `connect_ms`,
   `reconnect_ms`, `reconnects`, `unexpected_disconnects` are **not** there — the Qt shell cannot build
   the dock the egui shell has.
3. No receiver-side queue gauge at all (acknowledged at `ferrous-engine:74-76`), so "sender backlog or
   receiver backlog?" is still only half answerable — C2 fixed the sender half.

**Cost.** On the shipping shell (Qt) the Link receiver card is a fraction of the information the
product already computes, and the audio-drop counter (the one thing that would explain a gap) is
unreachable from any UI. The egui dock is not complete either: it renders seven rows
(`docks.rs:801-901`) but hides `fps`, `kbps`, `rtt_ms` and `decode_errors`, all of which
`LinkReceiverState` already carries — so a receiver's bitrate is invisible while a sender's is on
screen (`docks.rs:1250-1270`).

**Fix (S).** Add `audio_chunks_dropped` and `timeline_frames`/`timeline_bytes` to `ReceiverStats`
(cheap: length of the `VecDeque` under the existing lock, sampled like `sample_queues`) and to
`LinkReceiverState`; emit the full state in `receiver_link_json`; add the two rows to `docks.rs`. All
additive, no protocol change; `include/ferrous.h` gets a doc regen.

**Prove.** `cargo test -p ferrous-ffi` (JSON shape), `cargo test -p ferrous-engine link`, and a
`ferrous_outputs_get_json` capture with a live receiver showing the new keys. In Qt, the Link card
renders them (one more field read in the QML/plugin).

---

### L13 — `frames_skipped` is two counters (S4, O, S) — **fixed 2026-12-08**

This tree increments it from the 1-slot ingest channel (`sender.rs:1232-1236`) **and** from the JPEG
job-queue drop (`sender.rs:834-840`). The dock's hover text describes only the first
(`docks.rs:765-771`, "because the previous one was still being encoded"). `RESULTS-PERF-BATCH.md:61`
reads "327 frames skipped by the sender's newest-wins path" for the job-queue case, which is the same
counter. Fix: `frames_skipped_in_flight` and `frames_encode_shed`, keep the sum for the soak's
`frames_skipped > 0` gate. One test. **S.**

**Fixed.** The two events are genuinely different, so they were **split**, not renamed:

| counter | event | why it is its own number |
|---|---|---|
| `frames_skipped_in_flight` | the one-frame hand-over slot still held the previous picture | the encoder never asked for this picture; it was never assigned a sequence number, so nothing downstream expects it |
| `frames_encode_shed` | a picture already queued for a worker was displaced by a newer one at the 2-picture cap | its sequence is answered with an empty entry, so the wire order still advances; this is the "newest wins" shed C4 measured |

`frames_skipped` stays as their **sum** (both named counters move it), so the soak's
`frames_skipped > 0` gate, the summary table and any old consumer keep their meaning. Published through
`SenderStats::stats_line` (`skipped N (in-flight X shed Y)`), `sender_link_json`
(`frames_skipped_in_flight`, `frames_encode_shed`; additive keys) and `LinkSenderStats`, which is
`Arc<SenderStats>` so the engine needed no copy. The dock draws them as two rows — `Skipped · newest
wins` (the hand-over slot, the text that was already there) and `Skipped · queue full` (the queued
picture) — with distinct hovers. Test: `the_two_skip_events_count_separately_and_still_sum` (a real
`push_frame` fills the slot and moves only the in-flight counter; the queue-shed path moves only its
own; the total is the sum).

### L14 — a Link settings apply reconnects every receiver (S3, R, M) — **fixed 2026-12-08**

**Fixed 2026-12-08.** `sync_links` no longer stops a sender whose settings changed: it calls
`apply_link_settings`, which overlays the live `SenderConfig` and applies it through
`LinkSender::apply` (`ferrous-engine/src/lib.rs:9549-9583`), plus `hot_apply_link_audio` for the on/off
flag (`:9585-9600`). The fields that can be absorbed are **quality** and the **audio on/off** flag
(`sender.rs:164`, `:183`); every other field still reports `needs_rebuild` with its reason — name,
codec, size, fps, port, PIN, the encoder source (in the Hello/beacon, key material or the encoder
command), and the engine adds the target scene/source and the audio track before the apply
(`link_rebuild_reason`, `:9521-9541`). A quality or audio change therefore no longer reconnects a
receiver, and the warning that names a restart reason is still logged. Evidence: the engine's
settings-apply comment (`:3294-3298`) and `sync_links`'s hot/restart split (`:9614-9664`); the
classification is `SenderConfig::apply`'s `ApplyReport`, pinned by `sender.rs:2978-3024`. The pre-fix
description below is kept.

**Before.** Any change to `settings.links` calls `sync_links` (`ferrous-engine:2427-2428`), which stops every
sender (`stop_links:7034-7044`, waiting up to 500 ms for the audio thread to release its `Arc`) and
starts new ones (`7117-7128`). Receivers then reconnect — measured 1.87 s plus 3.00 s to a new picture
(`RESULTS-PERF-BATCH.md:45`, `REPORT.md:95`). So dragging the quality slider and pressing Apply costs
every viewer ~2–3 s of black.

Quality, fps, bitrate, preset, PIN, audio track and the audio on/off flag could all be hot-applied:
quality is read per job (`sender.rs:829`, `quality`), bitrate/preset need an encoder restart (which is
a session), fps is in the Hello (session), PIN is per connection (hot), audio track is engine-side
(`ferrous-engine:7081-7091`). A `SenderConfig` diff that only touches quality/audio/track should skip
the restart. **M**, and it needs care in `stop_links` (the port).

**Prove.** Apply a quality change with a receiver connected; acceptance: no `disconnected` line in the
receiver JSONL, `handoff_ms_*` continuous, and the next `stats.quality` is the new value.

---

### Items examined and judged correct

| thing | where | why it is right |
|---|---|---|
| clock-step handling | `receiver.rs:1642-1650`, `1693-1700`, `quality.rs:193-202` | a ±500 ms step re-anchors instead of poisoning the sliding minimum; a backward step restarts the quality window instead of counting 30 reorders. Tests `2681-2743`. |
| generation / session change | `Timeline::clear:594-600`, `PlayOut::session:1270-1274`, test `2745-2771` | a decoder thread that outlives its session cannot repaint the next one. |
| source removal mid-stream | `LinkReceiver::drop:964-974`, engine retire `8587-8597` | socket shut, thread joined; the source is dropped on a `source-stop` helper thread, so the render thread does not pay the join. |
| multi-receiver | `MAX_CLIENTS = 4` (`sender.rs:1288`), one encode shared, per-client deques | four receivers cost one encode and 8 threads; over-cap is refused **after** the handshake (`sender.rs:1456-1465`) — acceptable (costs one PAKE, not one encode). |
| zombie receiver | `sender.rs:1399-1444` | reader with a 5 s liveness deadline prunes a client that sends nothing, so `has_clients()` cannot stay true for a ghost (which would keep the engine composing). |
| idle source in the engine | `ferrous-engine:1130`, `8450-8476` | an unseen Link source stops after 10 s; re-shown, it reconnects from `last_known_address`. |
| audio drop bounds | `receiver.rs:1024-1030`, `1146-1170` | 400 ms span / 64 000 samples, oldest dropped, counted. Bounded and visible *in the crate* (§L6 for the second path). |

**One non-perf note, so it is not lost in an end-to-end pass:** `resolve()` prefers a live beacon over
the remembered address (`receiver.rs:661-676`), and a beacon is unauthenticated plaintext JSON on the
LAN (`discovery.rs:129-163`). A receiver configured by name with **no PIN** will therefore accept
pixels from whoever answers to that name first; with a PIN, `validate_encryption` refuses an
unencrypted impostor (`receiver.rs:1702-1711`) and the PAKE fails on a wrong key — which is the correct
behaviour, and the reason the product should keep nudging users to set one (`sender.rs:555-564` warns
once on the sender side, but only in the log). Not a performance item: it is
`docs/LINK_THREAT_MODEL.md` L-5, whose documented answer is "connect by an explicit address, and set a
PIN".

---

## 10. Phased fix order

Dependencies are real: **L4 before C10**, **L12 before any Qt work on the Link card**, **L8's
measurement before any memory constant changes**.

### Phase 0 — evidence, no code (~45 min, one machine)

Nothing in phase 1 should start before these exist, because three of the findings are "the number is
wrong, not the code".

```powershell
# 1. single-core codec cost (the only missing latency term)
cargo run --release -p ferrous-link --example codec_stages

# 2. throughput / bytes per quality (this is how the q92 default gets bounded)
cargo run --release -p ferrous-link --example link_bench -- jpeg85 30 1920x1080 60
cargo run --release -p ferrous-link --example link_bench -- jpeg95 30 1920x1080 60
cargo run --release -p ferrous-link --example link_bench -- jpeg85-444 30 1920x1080 60
cargo run --release -p ferrous-link --example link_bench -- lossless 30 1920x1080 60

# 3. the 30-minute baseline (memory is only enforced at >= 2 min)
$env:FERROUS_PERF_LOG = "1"
pwsh -File tools/soak-link.ps1 -Minutes 30 -Codec jpeg85 -Keep

# 4. the shipping (encrypted) path, to size L2
pwsh -File tools/soak-link.ps1 -Minutes 10 -Pin 1234 -Keep

# 5. idle (C5) and overload (C4) — unchanged, but re-run once for the new baseline
pwsh -File tools/link-idle-check.ps1
pwsh -File tools/link-idle-check.ps1 -Mode overload -OverloadPreset uhd120

# 6. lossless receive path (C6) and the idle residual for lossless (§C5)
pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec lossless -Keep
```

Record per run: hand-off p50/p95/max, scheduled p50/p95, `late_permille`, decode p50/95/99, kbps,
`frames_skipped`, `frames_dropped`, receiver memory slope, audio ratio **and**
`audio_chunks_dropped`, connect/reconnect. Paste into §12.

### Phase 1 — cheap and in-repo (1–2 days, no wire change)

**Status 2026-12-07/08: the thirteen implemented items are on `ui/modern-shell`'s working tree; the rest
of this table is deferred with its reason.** Each row says what changed, how it is tested, and what the
pair still owes.

| order | item | state | what landed / why not |
|---|---|---|---|
| 1 | **L5** late definition | **done** | `ReceiverStats::period_us` (from the Hello, `begin_quality`) + `frame_period_us()`; `record_displayed` is now late iff `stamp.late \|\| age > period + 5 ms`. Test `late_means_missing_a_slot_not_the_poll_phase` (60 Hz and 240 Hz poll phases, pacer flag still counts). |
| 2 | **L7** split decode counters | **done** | `decode_backlog_drops` on `ReceiverStats`, incremented at the `job_tx` full branch (`decode_errors` now only the real decode failure). Published through `LinkReceiverState`, `receiver_link_json`, `link_soak`'s state line; the soak reports both and gates `decode_errors == 0`. |
| 3 | **L4** limiter counts failures | **done** | `HandshakeLimiter::check` is read-only; `failed(ip)` is the only spender, called from the sender's handshake error arm. Tests: `twelve_failed_handshakes_per_window_then_a_refusal_with_advice`, `successful_handshakes_never_spend_the_budget` (300 reconnects in a minute, map stays empty). |
| 4 | **C10** reconnect policy | **done (§14.9)** | 250 ms fast step for the first 10 s, then 250/500/1000/2000 ms with ±20 % jitter; permanent failures (wrong PIN, version) go straight to 2 s so they do not bury the message. New `LinkSession` state (`connecting`/`live`/`recovering`/`stalled`/`reconnecting`/`stopped`), `connected` false from 1.5 s of silence, `attempts`/`retry_in_ms` published. Found and fixed a pre-existing bug on the way: the session's **reader clone kept the handshake's 5 s timeout** (Windows duplicates do not inherit later option changes), so the 3 s silence deadline had never worked on Windows. Tests: fake-transport reconnect (below), `only_transport_failures_use_the_fast_retry`, `the_state_says_recovering_until_a_picture_is_displayed`. **Still owes:** the pair. |
| 5 | **L15** rtt/2 bias | **withdrawn** | Re-derived: the half-RTT is the sender-sampling correction; subtracting it would *under*-report latency. See §L15. No code. |
| 6 | **L12** publish audio drops + ring depth, **and draw them** | **done (§14.11)** | Engine/FFI: `audio_chunks_dropped`, `audio_samples_cut`, `decode_backlog_drops`, `timeline_frames/bytes`, `socket_*_bytes`, `state`/`attempts`/`retry_in_ms`/`orderer_stalls`. Dock (`app/src/docks.rs`): a Link health row (state chip + p95 + drops) that opens the detail on hover or on anything warn, the state chip replacing the old connected/not pill, `Decode failures` vs `Decode backlog` as separate rows (red vs amber), `Ring memory` with its `<= 33 pictures` bound, `Orderer stalls`, `Socket receive`, and the sender's `Queue bound`. **Left over then:** the two audio counters were published and shown in the soak/FFI but not drawn in the dock (this row listed the six receiver items only); they are drawn now as one `Audio drops` row (§14.11). |
| 7 | **L6** cap the audio batch + count it | **done** | `trim_batch` cuts a post-stall batch to 60 ms (`AUDIO_BATCH_MAX_SAMPLES`/`_SPAN_US`) and counts `audio_samples_cut` + `audio_chunks_dropped`; tests `a_post_stall_batch_is_cut_to_what_the_mixer_holds_and_counted`, `trim_batch_keeps_the_newest_sixty_milliseconds`. The soak now fails on a non-zero cut. |
| 8 | **L16** orderer watchdog | **done (§14.10)** | Both orderers are now `Orderer`/`SenderOrderer` with a 1 s stall bound, a counted `skip_ahead`, `orderer_stalls`/`orderer_stall_ms` on both stats types, and the receiver's JPEG path clearing the frozen picture and delivering what waited. Lossless reconnects for a keyframe instead of skipping a delta. Tests: `a_missing_picture_is_skipped_and_counted_not_frozen`, `a_missing_encode_sequence_is_skipped_not_frozen`. |
| 9 | **L13** split `frames_skipped` | **done (§14.17)** | `frames_skipped_in_flight` (the hand-over slot still held the last picture: the encoder never asked) vs `frames_encode_shed` (a queued picture was replaced at the 2-picture cap); `frames_skipped` stays their sum for the soak's gate, both are in `sender_link_json`, and the dock draws two rows. The audio-drop row L12 left over is drawn too (§14.11). |
| 10 | **L14** hot-apply quality/audio | **done 2026-12-08** | `sync_links` hot-applies through `apply_link_settings` + `hot_apply_link_audio` (`ferrous-engine/src/lib.rs:9549-9600`, `:9614-9664`); a restart is only for a `needs_rebuild` field or a replaced pipeline. A receiver no longer reconnects for a quality or audio change. |
| 11 | **L17** decode/orderer priority | **done, on by default (§14.13, measured §14.21)** | `receiver::WorkerPriority` + `apply_decode_priority()` on the decode workers, the presenter/orderer and the two hardware-stream decoders; **the default is below-normal** (owner decision 2026-12-08), `FERROUS_LINK_DECODE_PRIORITY=normal`/`0`/`off` disables it, and any unrecognised value keeps the default. Sender encode threads were already below normal. Tests read the OS priority back per worker kind (`GetThreadPriority`) and prove the process class is untouched; a synthetic fully-subscribed run shows the direction (a below-normal worker's CPU share falls). **The pair confirms, or reverts with the switch.** |
| 12 | **C14** 250 ms accept poll | **done 2026-12-08** | The accept is blocking and a stop wakes it with one loopback connection, so a join is taken when its SYN arrives instead of within 0–30 ms (`sender.rs:1302-1305`, `:2253-2256`; `an_accepted_connection_is_taken_without_a_poll_delay` measures the wake, `stopping_a_blocked_accept_returns_promptly` the stop). No idle-CPU measurement was needed: the new loop sleeps in `accept()` instead of waking 33×/s. |
| 13a | **audio path** (§14.14) | **done** | Receives: arrival-jitter window (256 chunks), an extra jitter hold `clamp(p95 + 5 ms - video delay, 0, 50 ms)` with raise-at-once/lower-5 ms hysteresis (0 on loopback), counted underruns (`>30 ms` starvation, silence policy), late/played/received counters, published queue depth, drift ppm from the queue slope, and the A/V offset (`audio_hold_ms`, 0 on a clean link). Tests: hold arithmetic, jitter window vs a constant offset, A/V offset constant over 10 min, drift arithmetic, a 120 ms gap that underruns and resumes without repeating, duplicate/old timestamps, depth publication. |
| 13b | **L8** ring size 32 → adaptive (§14.12) | **done** | The timeline cap is sized from the measured hand-off p95 and the frame period: `ceil(p95 × 1.5 / period) + 2`, floor 4, ceiling 32, with raise-at-once / lower-one-frame-per-second hysteresis. Published as `timeline_cap` + `timeline_cap_p95_ms` (engine, FFI, soak prints "p95 29 ms, display 16.7 ms → 5 frames"); the soak now gates the retained count against the published cap instead of a fixed 33. Tests: the floor/ceiling grid, the settle-without-oscillation simulation, and a quiet link walking 32 → 6. |
| 14 | **audio device hot-plug** (§14.15) | **done; hardware check owed** | A watchdog on the audio thread: the OS is re-enumerated once a second, a stream error is handled on the next 50 ms tick. The system default is followed **only when the selection is "Default"**; a selected device that disappears **falls back to the default with a named notice** and **returns when it reappears**; a stream error (unplug, driver or format change) **reopens that slot in place** with a resampler built for the new rate (44.1 kHz to 48 kHz is converted, never passed through); the **monitoring device is live-switchable** and no longer restarts the pipeline, so it works while recording or streaming. Every slot publishes `open`/`generation`/`followed`/`lost`/`returned`/`error`, and every automatic change is a serialised `DeviceNotice`. Tests: a fake OS (follow vs explicit selection, unplug to fallback to return with notices, reopen in place, empty enumeration, failed-fallback dedup, 44.1/48 kHz both directions). |
| 15 | **L3** zero-copy for scaled and 4:4:4 JPEG links (§14.16) | **done; pair run owed** | The compositor's NV12 pass writes the Program JPEG link's own size (`set_nv12_size`) and either chroma layout (new `set_nv12_chroma`: full-resolution Cb/Cr for 4:4:4), with the JFIF flag, size and chroma applied as one unit and asserted together. The sender takes the GPU planes when their length proves the link's size/layout (a canvas-sized BGRA frame was the old rule), so `frames_from_bgra` is 0 on both paths and the 8.29 MB BGRA read-back plus the CPU box scale are gone; a separate target/format or a video consumer still falls back. Measured: ~36 ms → ~4.7 ms sender CPU a frame at 1080p→720p q85 (≈2.2 → ≈0.28 cores, receiver included; 4:4:4 37 → 7.2 ms), `bgra readbacks 1.00 → 0.00` and `nv12 passes 0 → 2` in `render_bench heavy`, −70 % process CPU. Pixels vs a Lanczos-3 reference: +0.49 dB / +0.005 SSIM (4:2:0) and +3.57 dB / +0.005 (4:4:4) over the CPU path, parity at 3:1. Tests: the full-chroma pass (per-pixel chroma, 3 bytes/pixel, the pair assertion), the sender's length/layout rule, the i444 JPEG round trip, and the five planner cases (canvas 4:2:0 unchanged). |

**Also landed with the six, because they were the same edit:** `SenderStats::frames_from_bgra` (L3's
fallback counter), `SenderStats::kernel_sndbuf_bytes`/`kernel_rcvbuf_bytes` and the receiver's
`socket_send_bytes`/`socket_recv_bytes` (L1's honest backlog bound), and a `recursion_limit` bump in
`link_soak` for the larger state lines.

Gate for the phase: `cargo test -p ferrous-link` (**91 unit + 15 e2e**, green), `cargo test -p
ferrous-engine --lib` (**118/118**), `cargo test -p ferrous-ffi` (119 + 39 + 5, green), `cargo clippy
-p ferrous-link -p ferrous-ffi --all-targets --no-deps -D warnings` and `-p ferrous-engine --lib
--no-deps` clean, `cargo fmt -p ferrous-link -p ferrous-ffi -p ferrous-engine --check` clean. The soak
gate (`handoff_ms_p95` not worse, `late_permille` down an order of magnitude, `state flips on a dead
transport`, `reconnect`, `receiver ring memory` against the published cap) is the operator's run, not
this batch's, and the L17 priority trade is the pair's to confirm (§14.13, measured where it can be in
§14.21).

### Phase 2 — sender CPU and the scaled-link path (2–3 days, crosses lanes)

1. **L3 / C12**: JFIF YCbCr at the Link's size (render lane); `frames_from_gpu_yuv` visible in the dock.
2. **C6**: lossless decode pools + `decompress_into`.
3. **L2 / C7 / C11**: one-buffer record layer (byte-identical wire).

Gate: 720p vs 1080p sender CPU (≥15 % at 720p), lossless decode p50 −15 %, `kbps`/`bytes_sent`
identical across the record-layer change.

### Phase 3 — product decisions (post-beta, owner)

* **L11** adaptive quality (needs a slow receiver→sender signal if it is to see decode; a local-only
  v1 first).
* **C13** Opus (protocol 5) — needs C9/L12 instrumented first.
* **§C5 (b)** a `WANT_KEY` message so lossless can idle without corrupting the chain.

### Phase 4 — GPU path (post-beta, gated on measurement)

1. `--gpu-frames` in `link_soak` (the missing capability).
2. **C8 / L9**: temporary fallback, per-receiver "pixels wanted", apply-on-change.
3. **L10**: Blt straight into the ring slot.
4. Only then re-run `docs/GPU-BUDGET.md`'s probe.

### The two-machine track (parallel, gates L1/L8/L15/L11 and every A/V claim)

See §11. Nothing in §"latency" ships as *proven* without it; loopback may only ever say "not worse".

---

## 11. Two-machine run sheet (the same commands on both PCs)

`tools/soak-link.ps1` starts **both** roles locally, so the pair is driven by hand; the two roles write
the same JSONL the script parses, so the metrics are comparable to the loopback baselines.

```powershell
# --- sender PC (7950X3D / 4070 Ti SUPER) ---
$env:FERROUS_PERF_LOG = "1"
cargo build --release -p ferrous-link --example link_soak
target\release\examples\link_soak.exe --role sender --port 47900 `
  --state D:\link\sender.jsonl --codec jpeg85 --seconds 600
# Hardware variant (needs ffmpeg on PATH):
#   --codec nvenc:20000        # or x264:20000 to isolate the CPU
# PIN variant: add --pin 1234 on both sides

# --- receiver PC (3900X / 2070S) ---
$env:FERROUS_PERF_LOG = "1"
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 `
  --state D:\link\receiver.jsonl --seconds 600 --display-fps 60
```

Then, per configuration, record from `receiver.jsonl`: worst-window `handoff_ms_p95`, `handoff_ms_max`,
last `handoff_ms_p50`, `decode_ms` percentiles (perf log), `frames_dropped`, `frames_idle_skipped`,
`stale_frame_polls`, `audio_chunks_dropped`, `rtt_ms`; from `sender.jsonl`: `kbps`, `queue_bytes_max`,
`queue_frames_max`, `queue_cuts`, `frames_skipped`; and from `Get-Process` on both: CPU seconds/min and
`WorkingSet64`.

| # | configuration | what it decides |
|---|---|---|
| 1 | 1 GbE, `jpeg85`, 1080p60, 10 min | the honest baseline for every loopback number in this file |
| 2 | 1 GbE, `jpeg85`, 720p60 | L3 (sender CPU, `frames_from_gpu_yuv`) |
| 3 | 1 GbE, `nvenc:20000`, GPU frames on/after phase 4 — **now `--gpu-frames` (2026-12-08)**: `link_soak` has the flag and row 3 passes it | L9/L10, and the 2070S decode capability |
| 4 | Wi-Fi, `jpeg85`, 1080p60 | L1 (buffering), the packet-loss recovery time, L15 (rtt/2) |
| 5 | Wi-Fi, `nvenc:20000` | the product claim "on Wi-Fi use Hardware" |
| 6 | either, `--pin 1234` | L2's AEAD cost at the real rate |
| 7 | either, kill the sender at t=300 s | C10's reconnect on a real network |
| 8 | 2 h, `jpeg85`, 1080p60 | L8 (memory slope, no plateau) |
| 9 | recorded clip, both PCs, soundboard/lip-sync content | the only real A/V offset check (`CHECKLIST.md`) |

**Firewall**: allow `link_soak.exe` (or open 47777/udp + 47900/tcp) on the sender. **Discovery**:
beacons are sent on every adapter; if the receiver's `discovered()` list is empty, use the IP
explicitly (that path is covered at `receiver.rs:661-681`).

---

## 12. Result log (fill in from phase 0; one row per run)

| run | codec / size / fps | handoff p50 / p95 / max | late ‰ | decode p50/95/99 | kbps | skipped | dropped | mem slope | audio ratio / drops |
|---|---|---|---|---|---|---|---|---|---|
| 30 min jpeg85 | | | | | | | | | |
| 10 min +PIN | | | | | | | | | |
| 10 min lossless | | | | | | | | | |
| link_bench q85 | | | | | | | | n/a | n/a |
| link_bench q95 | | | | | | | | n/a | n/a |
| link_bench 444 | | | | | | | | n/a | n/a |
| 2PC 1GbE jpeg85 | | | | | | | | | |
| 2PC Wi-Fi jpeg85 | | | | | | | | | |
| 2PC 2 h jpeg85 | | | | | | | | | |

---

## 13. What this audit cannot conclude (and must not pretend to)

1. **Any real-network latency, loss or buffering number.** Every measured value here is loopback
   (§0.2), on a faster CPU than the real sender (§0.3). L1, L15, L11's thresholds and the whole
   "0.5 s hiccup" story are arithmetic until run #4 above.
2. **Decode cost on the 3900X.** The 11.04 ms p50 was measured with the decoder sharing the sender's
   cores and 16 JPEG encoders (`REPORT.md:118`, AUDIT-LINK caveat 1). Run `codec_stages` there
   (`cargo run --release -p ferrous-link --example codec_stages` on the receiver) before quoting it.
3. **A/V offset.** The sink gets `&[f32]` with no timestamp (`receiver.rs:24`); the proxy in
   `link_soak.rs:34-40` cannot settle it, and §L6's mixer queue is part of the unknown. A recorded clip
   is the only evidence.
4. **Whether 14 encode workers is the right number on the 7950X3D's X3D split** — `cpu.rs` places Ferrous
   on the frequency CCD, which is what `PERFORMANCE.md:117` documents; the worker count follows the
   background CCD. Measure the sender's CPU at q85 and q92 before changing it.
5. **GPU frames on the 2070S.** ~~No harness flag exists (§L9), so the feature has never been measured
   on any machine, let alone the receiver.~~ **Updated 2026-12-08:** `link_soak` has `--gpu-frames`, and
   §14.17/§14.19 measured the loopback path (receiver CPU −1.4…−2.0 ms per 1080p picture, +33.7 MiB
   VRAM). The 2070S itself is still the pair's row 3 (`LINK-PAIR-MATRIX.md`).
6. **Whether an un-drawn Link source is *stopped* or merely idle** in the real app. The engine stops it
   after `IDLE_GRACE` (`ferrous-engine:1130`, `8450-8476`), which makes C5's 265 MB a narrow case (a
   composed-but-unconsumed source). Confirm by watching `frames_idle_skipped` against `connected` with
   a Link item in an inactive scene in the app — no code change needed.

---

## 14. Phase 1 implementation log (2026-12-07)

All of this is in the working tree on `ui/modern-shell`: `ferrous-link` (protocol, sender, receiver,
`link_soak`), `ferrous-engine` (the published receiver state), `ferrous-ffi` (the Link JSON),
`docs/archive/PERFORMANCE.md` and `tools/soak-link.ps1`. **No wire change** (`PROTO_VERSION` is still 4), no
`app/`, no `ui-qt/`, no output/audio crate. Tests at the time of writing: `cargo test -p ferrous-link`
= **86 unit + 15 e2e** green; `cargo test -p ferrous-engine --lib` = **115/115** (the capture lane's
`cursor_overlay_tests::the_cursor_follows_the_source_transform` was red mid-batch and is green after
their `ferrous-capture` change settled — it was never this batch's code); `cargo test -p ferrous-ffi`
= 119 + 39 + 5 green; clippy `-D warnings` clean on `ferrous-link`/`ferrous-ffi` (all targets) and
`ferrous-engine --lib` with `--no-deps`; `cargo fmt` clean for those three packages. Both `soak-link`
checks (`state flips on a dead transport`, `picture orderer`) were added to the script and it parses.

### 14.1 L1 — socket buffers (**fixed**)

**Before.** `tune_socket` pinned `SO_SNDBUF` and `SO_RCVBUF` at 4 MiB on both ends
(`protocol.rs:137-142`), which also disables receive-window autotuning. 8.39 MB of combined kernel
buffering is, at 1080p60 q85 (9-15 MB/s): **0.27-0.44 s one way, 0.55-0.88 s both**; at 40 Mbps
0.8 s; at 20 Mbps 1.6 s — against a 250 ms enforced bound, and invisible to `queue_bytes`.

**After.** No pin; `TCP_NODELAY` only, plus opt-in `FERROUS_LINK_SNDBUF` / `FERROUS_LINK_RCVBUF`
(bytes) for experiments, and `protocol::socket_buffers()` reports what the OS actually granted.
Measured by `tuning_leaves_the_buffers_to_the_os_and_reports_them` on this box:
**65 536 / 65 536 bytes** at connect, i.e. **4.4 ms** of 1080p60 q85, and the stack grows it with the
path's bandwidth-delay product on a real NIC instead of a fixed 0.27-0.44 s.

**Published.** `SenderStats::kernel_sndbuf_bytes` / `kernel_rcvbuf_bytes` (the sender's end, stored per
accepted client), `ReceiverStats::socket_send_bytes` / `socket_recv_bytes` (the receiver's end, set in
`session()`), both in `LinkReceiverState`, `sender_link_json`, `receiver_link_json`, `link_soak`'s
state lines and the soak's report. The soak now prints the honest bound:
`worst-case backlog = app queue budget + sender kernel send + receiver kernel receive`.

**Caveat, stated in the code:** these are **capacities, not occupancy** — no TCP stack exposes "bytes
queued in the kernel", and with autotuning on the window the stack actually uses can grow past the
baseline during a session, so the published number is a *floor* for the bound, not a ceiling.

**Accept.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -Keep` → the `send-queue depth` line gains
`worst-case backlog N KB = app budget + X KB kernel send + Y KB kernel receive`; X/Y are the OS's
numbers (64 KB each on loopback here). On the pair at 40 Mbps, the post-hiccup `frames_dropped` delta
must be <= 2 instead of ~30.

### 14.2 L4 — handshake limiter counts failures (**fixed**)

`HandshakeLimiter::check` no longer spends budget (read-only, rotates the window); `failed(ip)` is the
only spender and is called from the sender's handshake `Err` arm. A wrong PIN still costs 12 per 10 s
per IP; a healthy receiver can now retry at any rate — the new test drives **300 successful
reconnects in one minute** and asserts the limiter's map stays **empty**, then that 12 failures still
lock the address out. This is the precondition C10 needed (and C10 itself is deferred to a soak run).

**Accept.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -KillAtSec 120` → `reconnect` PASS, and
`Select-String -Path <sender log> -Pattern "too many pairing attempts"` returns nothing.

### 14.3 L5 — late means missing a slot (**fixed**)

`ReceiverStats` now carries the link's frame period (`period_us`, set from the Hello in
`begin_quality`; `frame_period_us()` is public), and `record_displayed` counts a picture late only when
`stamp.late || age > period + 5 ms`.

| consumer rate | old threshold | pictures late on a healthy link | new threshold |
|---|---|---|---|
| 60 Hz | 5 ms | ~70 % (523 permille observed, `REPORT.md:110`) | 21.7 ms → ~0 % |
| 240 Hz | 5 ms | ~5 % | 9.2 ms → 0 % |

The pacer's own flag (decode finished after `due`) still counts regardless of age, so a genuinely held
picture is never hidden by the change. Test: `late_means_missing_a_slot_not_the_poll_phase`.

**Accept.** `pwsh -File tools/soak-link.ps1 -Minutes 10` → `late_permille` in the perf log drops from
~500 to < 20 with `handoff_ms_p50/p95` unchanged (that equality is the proof the change is a metric
fix, not a pipeline change).

### 14.4 L7 — decode failures vs decode backlog (**fixed**)

`decode_errors` counts only a decoder that returned no picture; the `job_tx` full branch increments
`decode_backlog_drops` (and still `frames_dropped`). Both are on `LinkReceiverState`, the FFI JSON and
the soak's state line; the soak now **fails** on a non-zero `decode_errors` and reports the backlog
beside it.

**Accept.** `pwsh -File tools/link-idle-check.ps1 -Mode overload -OverloadPreset uhd120` (or
`soak-link.ps1 -Minutes 2 -Width 3840 -Height 2160 -Fps 120`): `decoder failures` PASS with
`decode_backlog_drops > 0` — the machine is behind, the decoder is fine.

### 14.5 L6 — post-stall audio batch (**fixed**)

The release loop now takes every due chunk, then `trim_batch` keeps the **newest 60 ms**
(`AUDIO_BATCH_MAX_SAMPLES = 5 760` interleaved samples / `AUDIO_BATCH_MAX_SPAN_US = 60 000`), counts
the chunks into `audio_chunks_dropped` and the samples into `audio_samples_cut`, and hands the mixer
one batch it can actually hold.

**Arithmetic (the test's case).** A 300 ms stall leaves 30 x 10 ms chunks due at once: 28 800 samples.
Before: all 28 800 go into one sink call, the mixer keeps 5 760 and **silently** discards 23 040 with
`audio_chunks_dropped == 0`. After: 5 760 handed over, **24 chunks / 23 040 samples (240 ms) counted**.
The soak now fails a run whose `audio_samples_cut` is non-zero, so the gap can no longer hide behind a
0.99x ratio.

**Accept.** quiet run: `audio reached the sink` PASS with `0 chunk(s) dropped / 0 sample(s) cut`;
`pwsh -File tools/soak-link.ps1 -Minutes 3 -SuspendSec 2`: the cut is non-zero and the report says how
much (2 s suspended, 3 s session silence, so no disconnect).

### 14.6 L8 — receiver ring memory (**instrumented**)

`Timeline` publishes `timeline_frames` / `timeline_bytes` on every push, poll, idle trim and clear
(recomputed from the queue + `current`, so it cannot drift), counting BGRA + NV12 bytes and 0 for a
GPU-only picture. Published via `ReceiverStats` -> `LinkReceiverState` -> FFI -> `link_soak`, and the
soak has a new `receiver ring memory` check (PASS if the peak is within the cap the receiver publishes
— see §14.12; 33 pictures is the fallback for a harness without the field).

**2 h projection.** Every term that holds decoded pictures is bounded: the ring at the adaptive cap
(+ the picture shown, so ≤ 33 pictures even at the ceiling: 1080p BGRA **273 MB**, NV12 100 MB,
GPU-resident 0; a quiet link now settles near the floor, ~5 pictures), the per-worker `FramePool` at 6
buffers but only while a buffer is otherwise unreferenced (steady state 1-2 per worker), and the BGRA
cache at 1 picture. Nothing on that list grows with time, so the expected 2 h shape is a flat
`timeline_bytes` **at or below 273 MB at 1080p** and a working-set slope within the soak's 3 MB/min
gate after the 20 s warm-up. The 2 h run that proves it is still owed (the operator holds it); what
changed is that a soak can now assert the ring instead of inferring it from `Get-Process`.

**Accept.** `pwsh -File tools/soak-link.ps1 -Minutes 30 -Keep` -> `receiver ring memory` PASS
(peak <= 33 pictures) plus the existing `receiver memory` slope gate.

### 14.7 L3 — the zero-copy fallback is now visible (**visibility only; fix deferred**)

`SenderStats::frames_from_bgra` counts every JPEG that could not use the GPU's YCbCr (a link scaled
from the canvas, a 4:4:4 link, a frame with no GPU YCbCr); it is the exact complement of
`frames_from_gpu_yuv`, is in `stats_line`, `sender_link_json` and `link_soak`'s sender line, and
`docs/archive/PERFORMANCE.md` now states that only a canvas-sized 4:2:0 JPEG link is zero-copy.

**Why the fix was not in that batch.** (It is in §14.16.) Producing JFIF YCbCr at the Link's size means setting
`set_nv12_jfif(true)` *and* `set_nv12_size(link)` on the compositor together — a `ferrous-render` change
that alters pixels for every scaled JPEG link. Proving it needs an SSIM comparison against today's box
filter on the GPU, i.e. the app and the pair, which this batch may not run. Deferred to Phase 2 with
that gate.

**Accept (follow-up).** `pwsh -File tools/soak-link.ps1 -Minutes 5 -Width 1280 -Height 720` vs
`-Width 1920 -Height 1080` on the same content: `frames_from_bgra == 0` on the scaled link,
`frames_from_gpu_yuv == frames_sent`, sender CPU seconds >= 15 % lower, and SSIM within the agreed
parity band of today's output.

### 14.8 The commands that accept this batch

```powershell
$env:FERROUS_PERF_LOG = "1"

# L5 (late), L7 (decode counters), L1 (kernel buffers in the report) — read the perf log + report.
pwsh -File tools/soak-link.ps1 -Minutes 10 -Keep

# L8 (ring memory gauge + the 30-minute memory slope).
pwsh -File tools/soak-link.ps1 -Minutes 30 -Keep

# L4 + C10 (a reconnect must not hit the limiter, and the state must flip before the socket is
# declared dead): the report gains "state flips on a dead transport" and "reconnect".
pwsh -File tools/soak-link.ps1 -Minutes 10 -KillAtSec 120

# C10 on a *silent* (not closed) transport: the sender is suspended, so only the stall watchdog can
# notice. The state must read stalled/reconnecting while the socket is still open.
pwsh -File tools/soak-link.ps1 -Minutes 4 -SuspendSec 3

# L6 (a 2 s stall bursts audio; the cut must be counted).
pwsh -File tools/soak-link.ps1 -Minutes 3 -SuspendSec 2

# L7 under a deliberately starved encoder/decoder.
pwsh -File tools/link-idle-check.ps1 -Mode overload -OverloadPreset uhd120

# C10 + L16 without the script: a two-process pair where the sender is killed and restarted by hand,
# and the receiver's JSONL is read for `state`, `attempts`, `retry_in_ms` and `orderer_stalls`.
target\release\examples\link_soak.exe --role sender   --port 47900 --state $env:TEMP\s.jsonl --codec jpeg85 --seconds 60
target\release\examples\link_soak.exe --role receiver --target 127.0.0.1:47900 --state $env:TEMP\r.jsonl --seconds 60

# Throughput baseline for anything that follows (L3's follow-up compares against this).
cargo run --release -p ferrous-link --example link_bench -- jpeg85 30 1920x1080 60
cargo run --release -p ferrous-link --example link_bench -- jpeg95 30 1920x1080 60
```

Read in the report: `send-queue depth` (the worst-case backlog now includes the kernel buffers),
`decoder failures` (must be 0) with the backlog beside it, `receiver ring memory` (<= 33 pictures),
`audio reached the sink` (0 cut on a quiet run), `picture orderer` (0 skipped on a healthy run) and
`picture hand-off latency` (unchanged from `RESULTS-PERF-BATCH.md`: p50 29 / p95 50 ms on loopback).
The two C10 checks are `state flips on a dead transport` (first non-live state within 2 s of the
forced exit) and `reconnect` (the existing gate, now expected well under its 3 s limit).

### 14.9 C10 — reconnect policy and the state a UI can trust (**done; pair still owed**)

**What landed.**

1. **Schedule** (`receiver.rs`, `retry_delay`): a flat **250 ms** step for the first
   `FAST_RETRY_WINDOW` = **10 s** of an outage, then 250/500/1000/2000 ms (cap `RETRY_CAP` = 2 s —
   never worse than the fixed 2 s it replaces), with **±20 %** jitter from `jitter_bp` so two
   receivers do not retry in lockstep. `wait_unless_stopped` keeps a dropped receiver from sleeping
   out the backoff (20 ms slices, stop-aware).
2. **Permanent failures are not retried fast** (`is_transient_failure`): refused/reset/aborted/EOF/
   broken-pipe/timeout, our own `TransportLost` silence deadline and `DecodeStalled` are transient;
   a wrong PIN, a version mismatch, "needs a PIN" or an unusable picture size go straight to the 2 s
   step. Without this, the 250 ms window turned the *useful* "needs a PIN" message into an opaque EOF
   in ~3 s (found by `wrong_or_missing_pin_is_refused` when it started failing against the new
   schedule) and spent the sender's 12-per-10 s handshake budget for nothing.
3. **The transport is declared dead early** (`STALL_AFTER` = 1.5 s): the session read loop now uses a
   `FrameReader` that keeps partial framing across deadline wake-ups, so it can publish `Stalled`
   (and set `connected` false) at 1.5 s and still end the session at `SESSION_SILENCE` = 3 s. The
   pinger also shuts the socket down on a failed write, which is the earliest proof the peer is gone.
4. **A pre-existing bug found and fixed:** the reader is a *clone* of the socket, and on Windows a
   duplicated socket keeps the options it had **when it was duplicated** — the `set_read_timeout(200
   ms)` that follows the handshake never reached the reader, so the reader kept the handshake's **5 s**
   timeout. Measured: a session whose peer went silent was only noticed after 5.00 s, i.e. the 3 s
   silence watchdog *never worked on Windows*. The fix sets the timeout on the reader's own socket
   (`reader.get_ref().set_read_timeout(..)`) and is the reason the new stall check can pass at all.
5. **State** (`LinkSession`, `ReceiverStats::session_state`): `connecting` | `live` | `recovering` |
   `stalled` | `reconnecting` | `stopped`, derived from the stored state plus `awaiting_picture`.
   `set_state` keeps `connected` in step — false in every state but `live`/`recovering` — so an old
   consumer that only reads the flag also cannot show "live" through a dead socket. `attempts` and
   `retry_in_ms` are published while waiting (`begin_retry_wait`).
6. **Recovery** (`recovering`): a session that is up but has not handed a picture over yet is
   `Recovering`, not `Live`. The first picture of a session is also **exempt from the C5 idle skip**,
   so a source re-drawn exactly when its link reconnects gets the new session's one picture instead of
   sitting black until the next decode.
7. **Keyframe/recovery without a wire change** (as asked): the sender already sets `force_key` for
   every joining client (`add_client` → `force_key.store(true)`), which makes the first picture after
   a reconnect a real encode (JPEG) or a keyframe (lossless), and the hardware stream joins at the
   next keyframe (the engine emits one per second). **No `PROTO_VERSION` change and no new message
   type**; a true on-demand IDR over the wire would need one and is therefore *not* done — see "still
   needs the pair" below, it is not needed for the beta's recovery bound.

**Numbers.** A 60 s loopback soak with the sender killed at 24 s: before, the reconnect gate measured
1.87–1.89 s and the picture came back 3.00 s after the restart; with the fast step the same kill is
retried within **≤ 250 ms** of the session ending (worst case 250 ms + handshake), so the e2e test now
asserts `reconnect_ms ≤ 2 000` and the fake-transport test asserts the second connection arrives
**≤ 1.5 s** after `Reconnecting` is observed. A dead-but-open socket is reported at **1.5–1.7 s**
(1.5 s + one 200 ms socket timeout) instead of 5.0 s, and the session still gets its 3 s budget to
recover data before reconnecting.

**Tests (one machine).**
`a_silent_transport_is_stalled_then_reconnected` (fake sender: handshake, one JPEG, then silence →
`Stalled` with `connected == false` inside the stall bound, `Reconnecting` with a countdown, a second
connection on the fast step, a picture from the new session, `reconnects == 1`,
`unexpected_disconnects == 1`), `the_state_says_recovering_until_a_picture_is_displayed`,
`the_retry_schedule_is_fast_then_backs_off`, `only_transport_failures_use_the_fast_retry`,
`the_stall_deadline_is_between_one_and_two_seconds`, and the extended e2e
`a_dropped_sender_counts_an_unexpected_disconnect_and_the_next_one_a_reconnect` (now also asserts the
picture returns after the reconnect and the session reads `Live`).

**What still needs the 3900X pair.** (a) The *shape* of a real outage — Wi-Fi RTO, a cable pull, a
switch flap: the fast step is only right if a real sender returning is reachable within 250 ms, and
whether the 10 s fast window is long enough for a PC reboot is a pair question. (b) The limiter
interaction under genuine failures (packet loss → EOFs) — on loopback, failures are our own kills.
(c) Whether `stalled` at 1.5 s is too eager on a Wi-Fi link that bursts (the sender's PING is 1 Hz;
a 2 s Wi-Fi power-save stall would flip the UI to `stalled` briefly) — measure `state` transitions over
a 30 min pair run before tightening `STALL_AFTER`.

### 14.10 L16 — the orderer no longer freezes the picture (**done**)

**What landed.** `Orderer` (receiver) and `SenderOrderer` (sender) replace the two inline `BTreeMap`
loops. Both keep `last_advance`, expose `stalled_for(now)` against `ORDERER_STALL` = **1 s**, and
`skip_ahead()` returns how many sequence numbers were skipped and how many stalls have been counted.
The presenter and the sender's orderer drive themselves with `recv_timeout(ORDERER_TICK = 100 ms)`
instead of a blocking iterator, so a stall is noticed with no traffic at all:

* **JPEG (receiver):** `Timeline::clear()` first — the frozen picture cannot be handed out again —
  then everything that was waiting is delivered in order (all due in the past, so the consumer's next
  poll shows the newest). One `warn!` names the wait and the skip.
* **Lossless (receiver):** a skipped delta would corrupt every later picture until the natural
  keyframe (120 frames away), so the presenter sets `DecodeStalled` and the session ends;
  reconnecting makes the sender force a keyframe for the joining client. The error text says so.
* **JPEG (sender):** skip and keep broadcasting; the missing picture is simply never sent (counted).
  Every receiver keeps moving instead of all of them freezing while the sender still answers PINGs.

**Bound and what the user sees.** The freeze is bounded by **1 s + up to 100 ms** of orderer tick, and
from then on the picture is the newest decodable one (receiver) or the next one the sender produces.
The UI reads it from `orderer_stalls` / `orderer_stall_ms` (engine state, FFI, soak's `picture
orderer` check): a non-zero count is "a worker died", not "the link is slow", and the picture moved
instead of stopping.

**Tests (one machine).** `a_missing_picture_is_skipped_and_counted_not_frozen` (receiver: 0 delivered,
1 missing, 2 and 3 waiting → `stalled_for` is None immediately and Some after the bound, `skip_ahead`
= (1, 1), then 2 and 3 are delivered in order and 4 continues normally) and
`a_missing_encode_sequence_is_skipped_not_frozen` (sender: the same with encoded bodies). The soak
reports the counters; it cannot kill a worker, so it never gates them.

**What still needs the pair:** nothing structural. A 30 min pair soak is the place to confirm the
count stays 0 in normal use (a non-zero count there would mean real worker deaths on the 3900X under
load, which is worth knowing).

### 14.11 L12 — the Link dock shows the new telemetry (**done**)

All of it is `app/src/docks.rs`; the engine and FFI half landed in §14.3–14.6 and §14.9–14.10, and the
dock reads it through `StatsInput.links` (`Engine::link_stats()`) and `StatsInput.receivers`
(`Engine::link_receivers()` — the same pair `Engine::link_telemetry()` returns). **Nothing was needed
from `app.rs`**: it already passes both lists.

**Layout.** The Link section now starts with one honest row, `Link  [chip]  <numbers>`; the per-Link
blocks (sender table + detail, receiver cards) are drawn when that row is hovered **or** whenever
anything asks for attention (`link_health().compact == false`). Compact is a pure function of the
published numbers, so the rule is testable and cannot drift from the rows.

**The chip** (`link_state_chip`) is the engine's `state`, not `connected`:

| `state` | chip | tone | extra |
|---|---|---|---|
| `live` | Live | green | — |
| `recovering` | Recovering | amber | "session up, no picture yet" (first frame / keyframe) |
| `stalled` | Stalled | amber | "no data for 1.5 s" |
| `reconnecting` | Reconnecting | amber | `attempt N, retry in 250 ms`, counting down |
| `connecting` | Connecting | muted | — |
| `stopped` | Stopped | muted | — |
| anything else | Unknown | muted | an old engine must not read as live either |

**Green only ever means `live`**, and a test asserts exactly that for every state (C10's whole
point). The old "connected / not connected" pill in the receiver header is gone.

**Rows added to the receiver card:** `Decode failures` (red when > 0) and `Decode backlog` (amber,
"decoder busy · not an error") as separate numbers (L7); `Ring memory` as `N pictures · M MB` with
`bound: <= 33 pictures` (L8); `Orderer stalls` with `skipped sequence(s)` and the "a worker died, not a
slow link" hover (L16); `Socket receive` as capacity, not occupancy (L1). `Hand-off latency`,
`Stale polls`, `Connect · reconnect` and `Unexpected disconnects` were already there and stay.

**Rows added to the sender card:** `Queue bound` — `budget + kernel send + kernel receive = total KB`,
with the three terms printed and the hover saying the kernel numbers are *capacity, not occupancy* and
that the receive term is the receiving PC's buffer (shown only when this PC also runs that receiver:
`link_peer_receiver` matches the receiver's configured sender name); and `Orderer stalls`. When a term
is not reported the row shows `-`, never a sum with a zero in it (`link_backlog_bound` returns `None`
unless all three are real).

**Tests.** `link_state_chips_are_only_green_when_a_session_is_live`,
`link_retry_detail_counts_down_without_inventing_a_number`,
`the_backlog_bound_needs_all_three_terms`,
`link_health_stays_compact_only_when_everything_is_fine` (nine separate openers, each asserted lone),
`link_health_without_a_receiver_never_claims_live` (a sender is never green; an over-budget queue or a
cut opens the block even with no receiver on this PC),
`link_peer_receiver_matches_the_configured_sender_name`,
`receiver_rows_separate_decode_failures_from_the_backlog` (red vs amber, the ring bound and the `-`
for an unreported socket). `cargo test -p ferrous link` runs them (plus the pre-existing codec/queue
tests); the whole `docks::tests` module is 22 tests.

**Audio drops, now drawn (2026-12-08).** The two audio counters (`audio_chunks_dropped`,
`audio_samples_cut`) were published and drawn by the soak but not by the dock; the receiver card now
has one compact row, `Audio drops  N chunks · N ms` (the sample count is 48 kHz stereo, 96 a
millisecond), red as soon as either counter is non-zero, with the hover stating that the playout line
cuts a post-stall batch to the 60 ms the mixer holds and that the missing time plays as a real gap.
It sits with the decode rows; the row order is pinned by `receiver_rows_are_ordered_and_counted` and
the tone by `receiver_rows_flag_audio_drops_only_when_audio_was_lost`.

### 14.12 L8 — the receive ring is adaptive, not a fixed 32 (**done; numbers for the pair**)

**Mechanism.** `Timeline` keeps a `cap` instead of a constant. Once a second (`TIMELINE_ADAPT`) it
re-derives the cap from the **measured hand-off p95** (the 512-picture `handoff` window, which already
contains the pacer's jitter delay) and the link's own frame period:

```
target = clamp( ceil(p95_us × TIMELINE_COVER / period_us) + TIMELINE_SLACK,
                TIMELINE_FLOOR ..= TIMELINE_CEILING )
```

Named constants (`ferrous-link/src/receiver.rs`), so the pair adjusts numbers, not code:

| constant | value | meaning |
|---|---|---|
| `TIMELINE_FLOOR` | **4** | the smallest cap: the picture shown, one decode in flight, the pacer's minimum hold and a burst |
| `TIMELINE_CEILING` | **32** | the largest cap **and the memory bound**: 32 + 1 pictures = ≤ 273 MB at 1080p BGRA (100 MB NV12) |
| `TIMELINE_COVER` | **1.5** | how much of the p95 the ring must cover (p95 × 1.5) |
| `TIMELINE_SLACK` | **2** | fixed headroom on top (shown + finishing decode) |
| `TIMELINE_ADAPT` | **1 s** | how often the cap is re-derived from the p95 window |

Example with the loopback numbers: p95 29 ms, display 16.7 ms → ceil(29 × 1.5 / 16.7) = 3, + 2 = **5
frames** (57 MB at 1080p BGRA instead of 273 MB). At the pacer's 150 ms worst case it sizes to 16; a
1 s p95 of 1 s hits the ceiling.

**Hysteresis** (`timeline_cap_step`): **raise at once** — a jittery link must never drop a picture it
could hold — and **lower one frame per adapt tick**, only when the target is more than one frame below
the current cap (a one-frame dead band). A stable link therefore settles at the target or one frame
above it and then stops moving; a p95 that wobbles by a frame cannot make the cap flap. The cap only
*ever* changes on the adapt tick, never per picture.

**Published.** `ReceiverStats::timeline_cap` (the enforced cap) + `timeline_cap_p95_us` (the p95 behind
it) → `LinkReceiverState::timeline_cap` / `timeline_cap_p95_ms` → `receiver_link_json` →
`link_soak`, which also writes the human sentence `timeline_cap_reason`:
`"p95 29.0 ms, display 16.7 ms -> 5 frames"`. `stats_line` carries `ring cap N (p95 X ms)`. The soak's
`receiver ring memory` check now gates `peak_frames <= max(published cap) + 1` instead of a fixed 33,
and prints the cap reason.

**Tests.** `the_timeline_cap_covers_the_p95_between_floor_and_ceiling` (a grid of p95 (0…u64::MAX) and
period (0…100 ms) asserts the result is inside [floor, ceiling]; monotone in p95, decreasing in
period; the documented 29 ms → 5 example), `the_timeline_cap_raises_at_once_and_lowers_without_
oscillating` (64 ticks to the target, then 32 ticks with no change; a ±1-frame target wobble does not
move it), and `a_quiet_link_tightens_the_ring_from_the_ceiling` (a real `Timeline` with 60 healthy
hand-offs walks 32 → 6 and publishes `timeline_cap = 6`, `timeline_cap_p95_us = 29 000`).

**What the pair still decides.** Whether the four constants are right for the 3900X: the loopback p95
(29 ms) sizes a 5-picture ring, and the question is whether a real link's bursts (Wi-Fi retransmit,
a slow render tick) ever need more than `p95 × 1.5`. Measure `timeline_frames` against the published
cap and `frames_dropped` on the pair; if drops rise with the cap below today's 32, raise
`TIMELINE_COVER` (1.5 → 2) or `TIMELINE_SLACK`, not the ceiling.

**Accept.**

```powershell
$env:FERROUS_PERF_LOG = "1"
# The cap and its reason are in every receiver line; the ring gate now uses the published cap.
pwsh -File tools/soak-link.ps1 -Minutes 10 -Keep
# Read `receiver ring memory`: peak <= cap+1, and `cap reason: p95 .. ms, display .. ms -> N frames`.
# A long run shows it settling: N stops changing after the first seconds.
pwsh -File tools/soak-link.ps1 -Minutes 30 -Keep
```

### 14.13 L17 - decode/orderer priority, now **on by default** (**done 2026-12-08; pair confirms**)

**Mechanism.** `SetThreadPriority` on the **calling worker thread** - thread priority, never process
priority, so only Link's own threads move and the engine's render/compose threads and the user's game
keep theirs. `receiver::apply_decode_priority()` is called at the top of:

* every JPEG/lossless decode worker (`link-decode-{i}`),
* the presenter/orderer (`link-present`),
* the FFmpeg-fed hardware decoder (`link-stream-dec`) and the in-process one (`link-native-dec`).

Not on `link-receive` (the socket must stay responsive), not on `link-audio` (audio should stay
ahead), and not on `link-stream-write`. The sender's encode workers were **already** below normal
(`link-jpeg-{i}`, the lossless encoder, the FFmpeg feed) — a comment there now names the trade.

**The comment, in code:** *a late picture is a dropped frame on the display; a starved game is a
stutter the user feels.* On the 3900X receiving and encoding, the decode workers are the second half
of the sender's own decision.

**The default is now `below` (owner decision, 2026-12-08).** The reasoning the code states: on the
product's own pair the receiver **is** the encoder host (the 3900X runs the game and the NVENC feed),
the sender already backgrounds every encode worker, and the receive side was the one half still asking
for the same cores at normal priority. Under contention, giving way is the right way round - the worst
case is a picture that arrives a millisecond or two later on a 16.7 ms tick, in exchange for the game
and the encoder keeping theirs, which is where a hiccup is visible to the user.

**The switch turns it off:** `FERROUS_LINK_DECODE_PRIORITY=normal` (or `0`, or `off`), read once.
Any other value - and the variable being unset - leaves the default, below-normal, so a typo cannot
silently change the policy. Nothing else moved: it is still thread priority (never process priority),
still not applied to `link-receive`, `link-audio` or `link-stream-write`.

**What it costs when the receiver is the only workload:** nothing in principle. Thread priority is a
tie-breaker between *runnable* threads; with nothing competing for a core it does not change how much
CPU a thread gets. **What it would look like if the trade were wrong:** a picture that misses its due
time exactly when something else on this PC is busy - `handoff_ms_p95` and `frames_dropped` rising with
the policy on and not with it off, on the same link. That is what the pair run below looks for.

**Tests (all on the kernel's own reading, `GetThreadPriority`).**
`the_default_is_below_normal_and_the_switch_turns_it_off` (unset/empty/`below`/`1` are below-normal;
`normal`/`0`/`off`/case/whitespace turn it off; junk keeps the default);
`every_worker_kind_runs_below_normal_by_default` spawns one thread per worker kind the mechanism claims
- `link-decode-0`, `link-decode-7`, `link-present`, `link-stream-dec`, `link-native-dec` - and asserts
each observed priority is `THREAD_PRIORITY_BELOW_NORMAL`;
`the_off_switch_keeps_every_worker_kind_at_normal_priority` the same with the switch off;
`the_decode_priority_moves_the_worker_thread_not_the_process` also asserts `GetPriorityClass` of the
process is unchanged; `the_below_normal_worker_yields_to_a_normal_priority_competitor` is the
measurement in 14.21.

**What the pair must still confirm (or revert).** With the receiver also capturing/encoding (or a game
saturating the 3900X), run the same link twice - the switch off and the default on - and compare
`decode_p50/p95/p99`, `handoff_ms_p95`, `frames_dropped`, and the *game's* frame rate. Acceptance: p50
unchanged (the common case must not move), p95/p99 not worse than the target, no increase in drops, and
the game/encoder keeps its frame rate. If p95 worsens, the revert is one environment variable, not a
rebuild.

**Accept (pair).**

```powershell
# receiver PC, first run (the switch off = the old behaviour)
$env:FERROUS_PERF_LOG = "1"
$env:FERROUS_LINK_DECODE_PRIORITY = "normal"
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 --state D:\link\recv-normal.jsonl --seconds 300 --display-fps 60
# receiver PC, second run (the default), with the game/encoder running for both
Remove-Item Env:FERROUS_LINK_DECODE_PRIORITY
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 --state D:\link\recv-below.jsonl --seconds 300 --display-fps 60
```

Compare `decode_p50/p95/p99` and `handoff_ms_p95` from the two JSONLs (and the game's own frame rate);
on one machine the same pair of runs is **not** evidence - say so in the result, do not average it in.

### 14.14 The audio path — measured first, then a buffer sized by what it found (**done; drift owed to the pair**)

#### What existed before this batch (measured/reported from the code)

Audio is **not** played on arrival, and it is **not** a dedicated audio jitter buffer either. The
chain is:

1. **Sender** (`LinkSender::push_audio`): interleaved 48 kHz stereo f32 is converted to i16 LE PCM and
   sent as one `AUDIO` record every chunk. The engine feeds 10 ms chunks (the mixer's tick,
   `CHUNK_FRAMES = 480`); the soak harness deliberately sends 20 ms chunks on its own cadence
   (`link_soak.rs:524-527`).
2. **Receiver queue** (`AudioDelay`, `receiver.rs`): each chunk's due time is the *video pacer's*
   mapping — `due = ts + base + pacer delay`, clamped to `max(due, now)` — held in a `VecDeque`
   bounded at **400 ms of span / 64 000 interleaved samples (0.67 s)**. So the buffer depth *is* the
   pacer's delay (8.3 ms floor to 150 ms ceiling) plus whatever arrival spread it has already grown
   for; it was never measured from audio, never reported, and an empty queue was just silence.
3. **Release thread** (`run_audio`, 20 ms tick on a condvar): pops everything due, trims the batch to
   **60 ms per sink call** (L6) and hands the samples to the sink.
4. **Sink**: the engine's mixer channel (`ferrous-engine:8535-8538`), whose own per-channel queue is
   capped at 60 ms and trims silently.

So the answers to the brief's first question, plainly:

* **Is there a jitter buffer?** Yes, but it is the *video pacer's* delay applied to the audio
  timeline — not an audio buffer, and not visible. On loopback that is ~16.7 ms of hold.
* **What happens on 30 ms of out-of-order/late audio?** The chunk's due time is already past, so it
  plays immediately (`.max(now)`): the hold *shrinks*, nothing is dropped, and nothing was counted.
* **What happens on a 120 ms gap?** The queue empties, the sink is not called for 120 ms, and the
  mixer plays its own silence — an audible hole with no counter. When the backlog arrives it is cut
  to 60 ms per sink call (L6), so ~60 ms of content is dropped and counted. The underrun itself was
  invisible.
* **Buffer depth over time?** Not published at all before this batch.

Chunk counts and buffer depth are now first-class (see below); the pre-change run's audio ratio was
0.999× over 117.68 s connected (`RESULTS-PERF-BATCH.md:44`), which is consistent with "the path
works, the holes are rare and unexplained".

#### Measured baseline (loopback, this box, 2026-12-08 — the pre-change path)

`link_soak` sender + receiver on `127.0.0.1`, `jpeg85` 1920x1080@60, 20 ms audio chunks, 25 s
(the box was building other lanes at the time, which is why the video hand-off reads high):

| audio | value |
|---|---|
| chunks received / played | **1 249 / 1 247** (about 50/s, the 20 ms cadence) |
| late chunks (arrived after their due time) | **0** |
| dropped / cut samples | **0 / 0** |
| underruns / silence | **0 / 0 ms** |
| queue depth | min 0, **avg 35.4 ms**, max 60 ms — the pacer's ~17 ms hold plus ~1 chunk |
| jitter p95 / hold | **0 ms / 0 ms** (the harness sends exactly every 20 ms: nothing to absorb) |
| release lateness | **0 ms** |
| drift estimate | **0 ppm** |
| video hand-off (same run) | p50 43.6 / p95 60.2 ms, ring cap adapted to 9 |

So on a clean link the path is exact: nothing is late, dropped or starved, and the depth is the video
pacer's delay. The buffer is sized at **0 ms extra** — which is the point: the new machinery is inert
where nothing is wrong.

#### What changed

**1. Measurement.** Every `AUDIO` chunk now updates an arrival-jitter window (256 chunks ≈ 2.6 s at
10 ms) — the deviation of arrival spacing from sender-timestamp spacing, exactly `quality.rs`'s rule
for video. A **constant** offset (a fixed transit, or the two machines' clocks differing) contributes
nothing; only the spread does.

**2. A minimum jitter hold, sized from that spread, on top of the pacer's mapping:**

```
extra = clamp(jitter_p95 + AUDIO_JITTER_SLACK_US - video_delay, 0, AUDIO_HOLD_MAX_US)
due   = ts + base + pacer_delay + extra
```

| constant | value | meaning |
|---|---|---|
| `AUDIO_HOLD_MAX_US` | **50 000** | the most extra hold (the A/V offset it can add): inside the usual ±80 ms lip-sync tolerance, ~3 frames at 60 Hz |
| `AUDIO_JITTER_SLACK_US` | **5 000** | headroom above the measured p95 |
| `AUDIO_JITTER_WINDOW` | **256** | chunks in the jitter window |
| `AUDIO_ADAPT_US` | **1 s** | how often the hold is re-derived |
| `AUDIO_HOLD_STEP_DOWN_US` | **5 000** | lowering cap; raising is immediate (the ring's rule) |
| `AUDIO_UNDERRUN_AFTER_US` | **30 000** | starvation longer than this is an underrun (the mixer's 60 ms queue covers less) |

On loopback the numbers come out at **extra = 0** (jitter p95 ≈ 1 ms, video delay ≈ 16.7 ms), so the
shipped default changes nothing there — every earlier audio number stays comparable. With 30 ms of
spread the hold is 18.3 ms (one 60 Hz frame); a 120 ms burst clamps to 50 ms.

**3. A deliberate underrun policy: silence, counted.** Nothing is repeated and nothing is stretched.
A repeated sample is a DC step (a click) and a hold is a tone; the next chunk is scheduled on the same
absolute clock, so audio resumes in sync and the gap is reported (`audio_underruns`,
`audio_silence_ms`) instead of being silent in both senses. The threshold is 30 ms, not one chunk,
because the mixer's own 60 ms queue absorbs anything shorter.

**4. Published** (`ReceiverStats` → `LinkReceiverState` → FFI → `link_soak` → the soak report):
`audio_chunks_received`, `audio_chunks_played`, `audio_late_chunks` (arrived after its due time: a
shorter hold, never a drop), `audio_underruns`, `audio_silence_ms`, `audio_buffer_ms` (current depth —
the series a long run plots), `audio_hold_ms` (the A/V offset the buffer adds), `audio_jitter_ms`, and
`audio_late_play_ms` (how late the newest sink call was against its due time). `stats_line` carries
`audio recv/played/late/dropped/cut` and `buffer N ms (hold N of jitter N)`.

**5. Clock drift.** The audio timeline is the sender's timeline mapped through the pacer, so the two
ends' crystals show up as the **queue depth** moving: `audio_drift_ppm` is published from the depth
slope over a one-minute window (positive = the queue is growing). The arithmetic is a pure function
(`drift_ppm`, `time_to_fill`) and is stated here:

* 50 ppm (a typical crystal mismatch) = **3 ms/min → 90 ms in 30 min**;
* the 400 ms queue therefore buys **2.2 h** before a drop is needed — on loopback the drift is 0 by
  construction (one clock), and the 30-minute pair run is the measurement;
* the *sink* has a 60 ms queue of its own, so a 50 ppm mismatch there costs one 20 ms trim every
  ~20 min. That is a tick, not a drift you can hear, and a correct fix (a small sample-rate trim or a
  resampler) costs far more than the tick. **No resampling is added by default.** If the pair's
  30-minute run shows the audio queue creeping at more than a few hundred ppm (a pathological crystal,
  not normal), the cheapest correction is a 1-in-N sample fade/skip at the release loop — deliberately
  not built on a guess.

**6. A/V sync.** The link adds exactly `audio_hold_ms` of offset between the audio and the picture
(both are scheduled from the same `ts + base + delay` mapping), so the *scheduled* offset is the hold
and does not grow with time; the *release* lateness (`audio_late_play_ms`) is the only other term this
end can see. On loopback both are ~0, i.e. well inside one frame. The mixer's own 10 ms tick and
device buffer are below this layer and still unmeasured (the sink carries no timestamp) — that is the
pair's job with a recorded clip, as before.

#### Tests (all one machine)

`the_audio_hold_covers_jitter_above_the_video_delay` (0/2/30/120 ms of spread against a 16.7 ms video
delay; clamped; monotone; never above the ceiling) · `the_audio_hold_raises_at_once_and_lowers_slowly`
· `the_audio_jitter_window_ignores_a_constant_transit` (a permanent 40 ms offset reads as 0, an
alternating 30 ms burst reads as ~30 ms, a duplicate timestamp is ignored) ·
`the_av_offset_is_the_extra_hold_and_does_not_drift` (ten minutes of timestamps, constant offset) ·
`the_drift_arithmetic_matches_the_queue_slope` (90 ms / 30 min = 50 ppm; 400 ms at 50 ppm = 8 000 s) ·
`a_gap_underruns_counts_silence_and_resumes_without_repeating` (a real `AudioDelay`: 120 ms of
starvation → ≥1 underrun and ≥50 ms of silence, then audio resumes and **not one sample is repeated**
— the total played equals exactly the chunks pushed) ·
`a_duplicate_or_old_timestamp_is_counted_late_not_dropped` · `the_audio_buffer_depth_is_published`
(≥60 ms while queued, 0 after playing).

#### What the pair still has to decide

1. **The hold on a real link.** Wi-Fi jitter is the case the buffer exists for; the loopback cannot
   produce it. Run the pair with the buffer's counters and compare `audio_underruns` /
   `audio_silence_ms` / `audio_late_chunks` at `AUDIO_JITTER_SLACK_US` = 5 ms vs 10 ms, and confirm
   `audio_hold_ms` stays ≤ the lip-sync you accept.
2. **Drift over 30 minutes** (`audio_buffer_ms` slope, `audio_drift_ppm`): expect tens of ppm. Only if
   it exceeds the 400 ms budget inside a session is a correction justified — and then it is the
   release loop's fade/skip, not a resampler.
3. **The sender's timestamp is the send time, not the capture time** (`push_audio` stamps
   `protocol::now_us()`). A late mixer tick therefore compresses several chunks' stamps into one burst,
   which the receiver maps to ~one instant: the content still plays in order, but the batch lands in
   the mixer's 60 ms queue. The link cannot see the mixer's own trim. Fixing this properly needs a
   capture stamp on the mixed chunk — an engine/audio-lane change — and is **not** done here.
4. **A/V by recording** (the existing `CHECKLIST.md` clip) is still the only end-to-end check; the
   numbers this batch publishes bound the link's own part of it.

#### Commands that accept it

```powershell
$env:FERROUS_PERF_LOG = "1"
# Loopback: extra hold 0, 0 underruns, depth settles near the pacer delay.
pwsh -File tools/soak-link.ps1 -Minutes 10 -Keep
# Read "audio buffer": depth p95/max, hold + jitter, underruns/silence, late chunks, drift ppm,
# and "audio reached the sink" (ratio, cut, dropped) as before.
# A 2 s sender suspend bursts audio: the cut is counted (L6), the gap is a counted underrun.
pwsh -File tools/soak-link.ps1 -Minutes 4 -SuspendSec 2

# Pair, 30 minutes: the drift and the real-link jitter are the numbers this needs.
# sender PC
target\release\examples\link_soak.exe --role sender   --port 47900 --state D:\link\s.jsonl --codec jpeg85 --seconds 1800
# receiver PC  (plot audio_buffer_ms and audio_drift_ppm from this file)
target\release\examples\link_soak.exe --role receiver --target <sender-ip>:47900 --state D:\link\r.jsonl --seconds 1800 --display-fps 60
```

### 14.15 Audio device hot-plug - the four silent failures, made explicit (**done; hardware check owed**)

#### What existed before (read, not assumed)

All cpal streams were opened **once**, at `AudioEngine::start`: `open_desktop` / `open_mic` /
`open_monitor` each read the device's `default_*_config()` and wrap it in a resampler (`typed`:
device rate → 48 kHz stereo; the monitor: 48 kHz → the device's rate). After startup nothing looked at
the OS again. The three stream error callbacks existed, but all they did was log. So, by case:

1. **Default output device changes** (headset plugged in, Windows moves the default). Nothing
   observes the default. The only path that could change a device is `apply_settings`, which restarts
   the whole audio engine when `desktop_device`/`mic_device` change - and that restart is refused
   while any output is live (`LiveOutputs::restart_refusal`: "recording", "streaming", "the replay
   buffer", "the virtual camera"). With the selection **"Default"** the settings value is `None` and
   does not change at all, so even offline the app keeps the endpoint it opened at startup until it
   is restarted. Net: **not noticed, not followed, no message**, audio keeps coming from the old
   device (Windows usually keeps that stream alive).
2. **Selected microphone unplugged.** The error callback logs `audio stream error: ...` and the
   stream is dead. The mixer channel's buffer simply stops filling; `active` had been set to `true`
   at open and was never cleared, so the UI's "active" flag lied. No fallback, no notification, no
   recovery: the only way back was a settings change, which the refusal above blocks mid-stream. A
   silent dead track.
3. **Sample-rate/format change** (driver re-enumerates the endpoint). The same log-only error path;
   the stream dies and stays dead. When a *new* engine opens the device the resampler is built from
   the new config (so no wrong-rate buffer at open), but there was no mid-stream reopen at all.
4. **Monitoring device switched in Settings.** `audio_devices_changed` included `monitor_device`, so
   the change restarted the audio engine *and* the render thread - and was refused outright while
   anything was live. The user could not move monitoring during a stream; offline it was applied by
   restarting the engine at the next (successful) apply.

Rate safety was already right *when a device opens* (capture converts to 48 kHz, monitor converts
from it); the missing piece was any path that reopens one. Extra channels (`extra_inputs`, the GoXLR
channels) are **not** watched in this batch: they are not in the UI's device list and share the same
limitation; they can be moved to the same slot machine later.

#### What changed

**A watchdog on the audio device thread** (the thread that owns the cpal streams, so it can replace
one without touching the mixer or render threads):

* a **50 ms tick** for commands and for stream errors - the fast path when a stream is invalidated;
* a **1 s enumeration** (`DEVICE_POLL`) of the output list (desktop + monitor) and input list (mic):
  two COM enumerations a second, a few hundred microseconds each, on a thread that is otherwise
  asleep. Never on the mixer or render thread;
* a **pure decision function** (`device_step`) and a **pure apply** (`apply_device_step`) so every
  rule below is tested without a sound card;
* a **5 s retry backoff per slot, keyed by target** (`DEVICE_RETRY`): a device that stays unplugged
  costs one open attempt per five seconds, and the *fallback to a different target is never delayed
  by it*;
* **notices** (`DeviceNotice`) with a serial, a slot and an error flag: logged once and published for
  the UI; identical consecutive messages are collapsed so a flapping device cannot spam.

| constant | value | meaning |
|---|---|---|
| `DEVICE_POLL` | **1 s** | how often the OS device lists are re-enumerated |
| device tick | **50 ms** | command latency and stream-error detection |
| `DEVICE_RETRY` | **5 s** | backoff before the same failed target is retried |
| `DEVICE_NOTICE_CAP` | **32** | notices kept for the UI; a flapping device cannot grow memory |

**The policy, case by case, and why:**

1. **The system default is followed only when the user's selection is "Default"** - and then it *is*
   followed while streaming, because "Default" is the user saying "use whatever Windows uses"; the
   switch is gapless (the new stream is opened and playing before the old one is dropped, the same
   rule `set_device` always had) and it is announced, not silent. An **explicit** selection is a
   deliberate routing decision (a stream PC's interface, a specific headset); Windows changes the
   default for unrelated reasons (a Bluetooth headset connecting), so moving an explicit selection
   would hijack the user's routing. The test asserts both halves.
2. **A selected device that disappears falls back to the system default**, with a notice naming the
   lost device, rather than leaving a dead track; the selection is remembered and the device is
   **returned to automatically** when its label reappears (checked on the same 1 s poll). If the
   default cannot be opened either, the slot goes silent and the error is named in the notice - not
   a silent dead track.
3. **A stream error (unplug, driver/format change) reopens that slot in place**, by the label it was
   on, with a resampler built for the *new* `default_*_config()`. So a device that comes back at
   44.1 kHz feeds a 44.1 → 48 kHz converter, never a 44.1 kHz buffer into a 48 kHz channel (tested
   in both directions). **No engine restart**: only that one `cpal::Stream` is replaced; the mixer,
   its subscribers, the other two devices and the link keep running.
4. **The monitoring device is live-switchable.** `monitor_device` was removed from
   `audio_devices_changed`; `apply_settings` calls `Mixer::set_device(DeviceKind::Monitor, ...)` on
   the device thread when only monitoring changed (and the monitoring device can also be opened by
   the watchdog like the others). It therefore works while recording or streaming, which it could
   not before. `set_audio_device_setting` handles `Monitor` too. The new monitor stream plays silence
   until it is started and the sender handle is swapped; the old stream is dropped only after that.

`DeviceKind` gained `Monitor`; `DeviceSlotState` publishes `selected`, `open`, `default_seen`,
`generation` (bumped per successful open), `followed`, `lost`, `returned` and the last `error`.
`EngineStatus::audio_devices` carries the three slots, and `Engine::take_audio_device_notices()`
drains the notices.

#### What the user sees and hears

* **Log**: `audio microphone: "USB Mic" was disconnected; using the system default "Mic (Realtek)"
  until it comes back`, `... is back; returned to it`, `... was reopened after a stream error`, and
  the refusal text for a manual switch.
* **Status**: per slot, the open label, its generation and the three counters; the last error text.
* **UI hook (not wired here)**: the shell should call `Engine::take_audio_device_notices()` next to
  `Engine::status()` and present each as a notification (the message already names the device), and
  may render `status.audio_devices`. The FFI is out of this batch's file scope, so the Qt shell
  cannot read it until a follow-up adds the field to `receiver_link_json`/engine JSON; the egui
  shell can call the engine method directly if a fix is wanted under soft maintenance.

#### Interruption bounds

| case | detection | audio effect | engine / stream effect |
|---|---|---|---|
| default follows (selection "Default") | <= 1 s | new endpoint opened and playing before the old is dropped; at most the old endpoint's last few ms are duplicated into the shared channel queue | none; no restart |
| selected device unplugged | <= 50 ms (error flag) to start the reopen; fallback <= 1 s | that channel is silent from the unplug until the fallback opens (<= 1 s + open time); the other channels and the stream are untouched | that slot's stream is replaced; no engine restart |
| format change / re-enumeration | <= 50 ms | reopened in place; new rate converted; no wrong-rate buffer is ever fed to the mixer | one stream reopened; no restart |
| monitoring device switched | immediate (command) | the monitor is the user's copy, not the stream; the old monitor queue (~100 ms) is discarded with the old stream | monitor stream replaced; **no pipeline restart, works while live** |

A failed open never replaces a working stream (the old one keeps playing) except where the old
stream is already dead (unplug / invalidated): there the slot honestly reports `open = None` and the
error, and the retry is bounded at one attempt per 5 s.

#### Tests (all one machine, no sound card)

`device_watch_tests`: `a_default_change_is_followed_only_when_the_selection_is_default` (follows
with "Default", explicit selection stays, notice only for the follow) ·
`an_unplugged_selection_falls_back_notifies_and_returns` (open, pull, fallback to the default with a
notice that names "USB Mic", replug, automatic return; `lost`/`returned` counters and generation) ·
`a_stream_error_reopens_in_place_without_losing_the_selection` (`device_step(..., true) == Reopen`,
target is the open label, generation bumps, no follow/lost) · `an_empty_enumeration_is_not_a_mass_unplug`
(COM hiccup: nothing torn down, no notice) · `a_failed_fallback_is_retried_and_reported_once_per_target`
(no default: silent slot, error published, one message) ·
`a_device_at_another_rate_is_resampled_and_never_enters_the_mix_at_its_own_rate` (44.1k → 48k ≈ 48 000
frames/s, 48k → 44.1k ≈ 44 100, 48k pass-through unchanged). `device_step_failure_tests`:
`a_failed_return_keeps_the_fallback_reported_open`, `a_failed_reopen_reports_the_slot_silent`.
Engine: `a_monitor_switch_is_a_live_change_not_a_pipeline_restart` (monitor is not in
`audio_devices_changed`; a mic change still is).

#### Commands that accept it

```powershell
cargo test -p ferrous-audio                     # 65 unit + 1 e2e (2 ignored benches)
cargo test -p ferrous-engine --lib              # 120
cargo clippy -p ferrous-audio --all-targets --no-deps -- -D warnings
cargo clippy -p ferrous-engine --lib --no-deps -- -D warnings
cargo fmt -p ferrous-audio -p ferrous-engine -- --check
```

Hardware check (the fake OS cannot replace this; needs the box, no app launch required):

1. Select **"Default"** output and play audio; plug in a headset that Windows makes default: within a
   second the desktop loopback is on the headset's device, `followed` +1, one info notice.
2. Select a **USB mic**, start a local recording, pull the mic: within ~1 s the mic channel is on the
   default input, `lost` +1, one error notice naming the mic; re-plug: it returns, `returned` +1.
3. With a recording running, change the device's **default format** in Windows sound settings
   (44.1 → 48 kHz): the mic/desktop stream reopens, `generation` +1, the file is not interrupted and
   the mixer still receives 48 kHz buffers.
4. While recording/streaming, switch the **monitoring device** in Settings: it applies immediately
   (no pipeline restart, no refused apply) and the old monitor stops.

#### What the hardware still owes

1. **Real WASAPI labels and timing** - a fake list cannot show Windows renaming an endpoint on replug
   (`Headset (2)`), which an explicit selection does not follow (it falls back and returns only under
   the same label). Stated as the known limit; the notice names the fallback so the user can reselect.
2. **The actual interruption at unplug** - the 50 ms detection is the code path, but a USB device's
   driver may take longer to report invalidation; the bound to verify is "one second, not one
   session".
3. **A real format change** driven by Windows (the test proves the resampler, not the WASAPI event).
4. **Monitor switch while live through a shell** - the engine path is tested; the notification needs
   the UI hook above, and the FFI field is a follow-up outside this batch's files.
5. **Extra channels** (`extra_inputs`) are still opened once and not watched; if that matters, they
   reuse the same slot machine (they are not in the UI's device list today).

#### The parallel-run "meters were read twice" (2026-12-08): a tick, not a race

The workspace run failed `ferrous-ffi`'s `audio::tests::snapshot_reads_a_source_channels_meters_exactly_once`
("meters were read twice"); it passed alone. The test pushed a 0.5 burst, waited 300 ms, then took
two snapshots and required the second to report `levels.valid == 0`.

**Not the watchdog.** The device thread calls only `open_slot` (cpal), `store_stream` (sets
`AudioChannel::active`), `apply_device_step`/`note_device_switch`/`note_device_error` (the `watch`
and `devices` mutexes) and `device_states`/`device_state`/`set_device_state` (the `watch` mutex). It
never calls `Mixer::channels`, `LevelTap::take`/`feed`, `master_levels`, `AudioChannel::peak` or a
channel buffer, so it cannot produce or consume a meter reading. New guard:
`the_device_watchdog_never_touches_a_meter` hammers every one of those mixer methods from another
thread while 10 000 `take()` calls must stay `None` (no mixer tick runs in the test).

**The real cause is the meter's design.** `mix_loop`'s 10 ms tick drains each channel (silence when
nothing is queued) and calls `levels.feed` unconditionally, so **every tick is a reading**: a silent
channel returns `Some` with zero peaks (the bar must fall to zero, not freeze). `take` is
destructive *per accumulation* - the pushed 0.5 is delivered to exactly one reader - but two
snapshots taken across a tick boundary see a new zero reading, not the old peak. The two calls are
microseconds apart, so alone they almost always land in the same tick window; under a loaded
parallel workspace a 10 ms tick can be scheduled between them, which is exactly the failure. The
test's invariant ("no audio in ⇒ `valid == 0`") contradicted the documented meter behaviour
(`Levels::take`: `None` only when **no tick** ran between calls).

**Fix**: the ownership rule is unchanged (one destructive reader; the counter stays per channel in
`LevelTap`, not per snapshot). The FFI test now waits for the channel's meter to **fall** (a zero
reading after the audio stopped), sleeps one more tick, and requires the next snapshot to stay
silent: the 0.5 peak must never be reported again. `LevelTap::take` and the FFI module doc now state
the `valid` meaning. Deterministic reproductions at unit level:
`mix_tests::a_silent_tick_reads_zero_not_the_peak_again` (a tick between takes is `Some(0)`, never
0.5; no tick is `None`) and `level_tap_tests::one_accumulation_is_taken_by_exactly_one_reader` (8
racing readers, exactly one takes it). Evidence: `cargo test -p ferrous-ffi --lib` 119/119 and 10
consecutive runs of the failing test (10/10) afterwards; `cargo test -p ferrous-audio` 65 passed (2 ignored benches).
#### The Voicemeeter open/error spin (2026-12-08): a bounded reopen schedule

A capture-probe log showed **980 `audio stream error` lines in 2 000 log lines** (~10/s, continuous)
with the desktop device on `VB-Audio Voicemeeter VAIO` (480-frame buffer). Each cycle was
`desktop audio: ...` (open succeeded) followed immediately by `audio stream error: A buffer underrun
or overrun occurred`.

**Cause.** `watch_device` clears the open backoff on a successful open (`Ok(_) => retry = None`).
This device **opens successfully and then errors from the cpal callback a moment later**, so the
50 ms tick saw the error flag, reopened (success, backoff cleared), and the next tick repeated. The
5 s `DEVICE_RETRY` only ever applied to a failed *open*, which this never was.

**Fix: a reopen-after-error schedule separate from the open backoff** (`ReopenState`, one per slot,
keyed by target):

| consecutive reopen (after an error) | wait before it |
|---|---|
| 1, 2 | none (a device re-enumerating needs a moment) |
| 3 | 250 ms |
| 4 | 1 s |
| 5 | 5 s |
| 6th error observation | **give up** |

* **Give up** marks the slot honestly: `open = None`, `error = "keeps failing: <sentence>"`, the
  loss counted, the channel inactive, the dead stream dropped (so its callback cannot keep logging),
  and **one** notice. The sentence names the device and what to do:
  `"VB-Audio Voicemeeter VAIO (NO EQ)" keeps returning a stream error after 5 reopens in a row; not reopening it again. Check it in Windows sound settings, or choose another device in Settings (desktop audio device)`.
* The 1 s poll **does not resurrect** a gave-up target (`step_key` + `ReopenState::gave_up_for`):
  a FallBack/Return to the same device is skipped, so the slot stays silent and explained.
* **A different target is never delayed**: the guard resets when the target label changes, so a real
  unplug's fallback to the default, or the device returning by label, opens at once. A user switch
  (settings command) also resets the guard and both backoffs.
* **A stream that survives 5 s resets the count**: the next error is a new fault and gets the two
  fast retries again. The open time is consumed when an error is observed, so waiting out a 5 s
  backoff cannot be mistaken for a healthy stream.

**Before/after log rate.** Before: one open + one error per 50 ms tick, observed ~10 lines/s for as
long as the app ran (980 lines in the captured window). After: 5 opens + 5 stream errors + 1 give-up
warning in ~6.5 s (attempts at 0, 0.05, 0.35, 1.4, 6.45 s), then **0 lines/s** until the user picks a
device or the default changes to another one.

**Tests** (`cargo test -p ferrous-audio`): `the_reopen_delay_is_two_fast_tries_then_250ms_1s_5s`;
`an_open_that_errors_immediately_is_bounded_then_given_up` (simulated at the 50 ms tick: exactly 5
reopens in 10 s, one give-up, then `Ignored`); `a_single_error_recovers_on_the_first_retry` (and a
healthy 5 s stream resets the count); `a_different_target_is_not_delayed_by_the_failing_targets_backoff`;
`the_give_up_notice_names_the_device_and_what_to_do`; `giving_up_marks_the_slot_and_notifies_once_with_the_device`
(`open = None`, `"keeps failing: …"`, one notice); `the_poll_target_is_the_device_it_would_open`
(the skip rule). The fake-OS watchdog tests and the 10 000-read meter guard still pass.
### 14.16 L3 - the bandwidth-saving configuration is no longer the expensive one (**done; pair run owed**)

#### What existed before

A Program JPEG link only got the GPU's YCbCr when **all** of these held: the link was 4:2:0, and its
wire size equalled the canvas, and the frame carried `nv12_jfif` planes. Anything else - the obvious
1080p canvas → 720p link, or a 4:4:4 link - flipped `program_bgra` on in the engine: the compositor
copied the full canvas back as BGRA (8.29 MB a frame at 1080p), and each JPEG worker ran
`codec::scale` (a float-per-pixel 4x4-sampled box filter, nested rayon) and then turbojpeg's BGRA
conversion. The audit's estimate was **≈ one core [H]** at 1080p→720p60; it was **not measured** and
`frames_from_bgra` was published but not shown in any UI.

The band-aid was structural, not accidental: the sender's guard was
`f.nv12_jfif && !full_chroma && (f.width, f.height) == (w, h)`. `VideoFrame::width/height` are the
**canvas**, while the NV12 planes are written at the pass's target size, so the equality could only
hold when the link was at canvas size - and a 4:4:4 JPEG cannot come from the 4:2:0 pass at all.

#### What changed

**1. The pass writes the Link's size and chroma layout.** `GpuCompositor` already had
`set_nv12_size` (P1-1, the encoder's fused scale). It gains `set_nv12_chroma(full)`: the chroma
render target becomes full-resolution (one Cb/Cr pair per pixel) and the read-back is `n * 3` bytes
instead of `n * 3/2`. The shader is unchanged - its `fs_uv` already samples the colour at the output
pixel's centre, so at full size it is the per-pixel JFIF conversion (and it still scales with the
same filter). `nv12_chroma_is_jfif` is the one place the format invariant lives: full chroma is a
JPEG format, a debug build asserts `set_nv12_jfif` is on, and a release build normalises to 4:2:0
rather than writing a plane no consumer can read.

**2. The sender proves the plane size by length, not by the canvas.** `gpu_yuv_for` accepts the GPU
planes when `nv12_jfif` and `len == w*h*3/2` (4:2:0) or `len == w*h*3` (4:4:4), i.e. exactly the
link's picture; a plane set at another size (a recording's encoder target) still falls back. The
4:4:4 layout goes to the new `JpegEncoder::encode_jfif_i444` (planar split only, `Subsamp::None`),
never through a BGRA copy.

**3. One pass, one size, one format: `plan_nv12_served`.** The engine used to answer two booleans
("any canvas 4:2:0 JPEG link", "any link that needs BGRA"). It now gathers the video consumers
(outputs + Hardware links at canvas size) and one `JpegLinkNeed { size, full_chroma }` per Program
JPEG link, and chooses:
* a **video** consumer wins (the encoders' NV12 is the historical contract); JPEG links fall back;
* with no video consumer, JPEG links are served when they agree on **one size** (canvas or one
  scaled size). All 4:4:4 links get the full-chroma pass; a mixed 4:2:0/4:4:4 set serves 4:2:0 and
  the 4:4:4 links keep their BGRA fallback (never a 4:2:0 picture dressed as 4:4:4);
* two JPEG links at different sizes cannot share the pass: both fall back.

The JFIF flag, the size and the chroma layout are applied together and read back with
`debug_assert_eq!` (the renderer's getters) at the call site, so "set as a pair" is checked in code,
not just documented. `FERROUS_LINK_GPU_YUV=0` is the A/B switch that forces the pre-L3 fallback.

#### Cost (measured on this box, 2026-12-08)

`link_gpu_bench pixels/bench` (new example): 1920x1080 canvas → 1280x720 JPEG q85, 8 alternating
frames, 60 fps for 10 s (600 pushed), one real loopback receiver so `push_frame` does not skip (its
decode is identical in both runs). Process CPU is `Get-Process`'s `TotalProcessorTime` around the run:

| path | chroma | `frames_from_gpu_yuv` | `frames_from_bgra` | CPU s / 10 s | CPU / frame | ≈ cores at 60 fps |
|---|---|---|---|---|---|---|
| BGRA fallback (pre-L3) | 4:2:0 | 0 | 600 | **21.52** | **35.9 ms** | **≈2.15** |
| GPU YCbCr | 4:2:0 | **600** | 0 | **2.83** | **4.7 ms** | **≈0.28** |
| BGRA fallback | 4:4:4 | 0 | 600 | **22.20** | **37.0 ms** | ≈2.22 |
| GPU YCbCr | 4:4:4 | **600** | 0 | **4.34** | **7.2 ms** | ≈0.43 |

So the fallback is **≈31 ms of sender CPU a frame** at 1080p→720p - about **1.9 cores at 60 fps** -
and the GPU path removes essentially all of it: the whole harness (compose + JPEG encode + receiver
decode) is below half a core.

End-to-end `render_bench 8 gpu heavy` (the row with a 720p Program Link and a loopback receiver),
run back to back on the same box, alternating `FERROUS_LINK_GPU_YUV=0` and on:

| run | process CPU (10 s wall) | `nv12 passes` / frame | `bgra readbacks` / frame |
|---|---|---|---|
| off | 21.5 s | 0.00 | **1.00** |
| on | 5.92 s | **2.00** | **0.00** |
| off | 18.3 s | 0.00 | 1.00 |
| on | 5.39 s | 2.00 | 0.00 |

**−70 % process CPU** for the same 60 fps picture and the same link bitrate (47.98 vs 48.70 Mbps on
the harness's content - the two encoders produce near-identical sizes). The 8.29 MB GPU→CPU copy is
gone; in its place are the two 720p NV12 draws that were already in the pass (compose GPU stays
0.02 ms in both rows).

**The gate exception is recorded, not hidden.** `pipeline-budget` reports this as an **accepted,
capped trade** instead of a regression: `heavy` / `nv12PassesPerFrame` ≤ 2 in the baseline's
`accepted` list, with this section as the cited doc (the marker `pipeline-budget:accepts
heavy/nv12PassesPerFrame` is in `docs/GPU-BUDGET.md` §2). Above 2 the check still fails, and any
other new pass still fails — an accepted entry never disables a check. Mechanism and validation:
`docs/PIPELINE-BUDGET.md` ("Accepted trades").

#### Pixel evidence (the receiver's picture changes, so this is mandatory)

Same frames, both paths encoded at q85, decoded with the same turbojpeg decoder. "vs Lanczos-3
reference" compares each decoded picture with a Lanczos-3 downscale of the 1080p source - a quality
answer rather than "the two differ":

**1080p → 720p** (the case L3 is about), Auto filter (Q1 resolves the 1.5:1 tap):

| chroma | GPU vs CPU (decoded) | vs Lanczos ref, GPU | vs Lanczos ref, CPU | GPU JPEG bytes | CPU JPEG bytes |
|---|---|---|---|---|---|
| 4:2:0 | PSNR 30.77 dB, SSIM 0.99470 | **26.12 dB / 0.99702** | 25.63 dB / 0.99215 | 101 419 | 98 356 (+3.1 %) |
| 4:4:4 | PSNR 32.15 dB, SSIM 0.99477 | **33.83 dB / 0.99720** | 30.26 dB / 0.99210 | 137 223 | 139 443 (−1.6 %) |

The GPU picture is **better** than the box-filter path on both: +0.49 dB / +0.0049 SSIM at 4:2:0,
+3.57 dB / +0.0051 at 4:4:4 (4:4:4 gains most: the CPU path's box filter is what dulls chroma detail).
Colour agrees (mid-grey 235 vs 236; no range or matrix shift - both are BT.601 full range, the CPU
path through turbojpeg, the GPU through the JFIF shader).

Chroma siting: at 4:2:0 the pass is still the **2x2 block average** (the Q3 dump test is unchanged and
passes); the CPU path is "box-scale the BGRA, then turbojpeg 4:2:0", which is the one that differs.
The new full-chroma test pins 4:4:4 as **per-pixel** Cb/Cr: two adjacent pixels across a hard red/black
edge keep different Cr (≥20 codes) and the frame is 3 bytes a pixel.

Other scales, same harness (4:2:0, Auto):

| canvas → link | vs Lanczos ref, GPU | vs Lanczos ref, CPU | note |
|---|---|---|---|
| 3840x2160 → 1920x1080 (2:1) | 24.23 dB / 0.99380 | 24.22 dB / 0.99380 | identical: at 2:1 the tap is exactly the 2x2 box |
| 3840x2160 → 1280x720 (3:1) | 22.96 dB / 0.98067 | 23.20 dB / 0.98095 | **parity**: −0.24 dB / −0.0003 SSIM, same bytes (187 451 vs 187 119); Q1's area filter is in use |

A bicubic pass was measured as a possible improvement: at 1080p→720p 4:2:0 it reaches 26.33 dB /
0.99928 vs the reference but costs **130 012 bytes** for a 98 356-byte picture (+32 % at q85); at
4:4:4 it is 38.10 dB at 185 795 bytes (+36 %). Not chosen: the default (tap) is already better than
the path it replaces. At 3:1 bicubic reaches 24.09 dB (+9 % bytes); if the pair decides that 0.24 dB
matters, that is the one lever, and it is a product decision (GPU taps and bytes), not a correctness
fix - so it is not in this batch.

#### Tests

Render (`cargo test -p ferrous-render --lib`): `nv12_full_chroma_writes_one_cb_cr_pair_per_pixel` (3
bytes/pixel, per-pixel chroma across a hard edge, Y still per-pixel),
`full_chroma_is_refused_without_jfif` (normalisation math) and
`full_chroma_without_jfif_is_a_debug_bug` (the `debug_assert` fires). The Q3 siting tests and every
existing NV12 test are unchanged and pass, so the 4:2:0 path did not move a pixel.

Link (`cargo test -p ferrous-link`): `a_gpu_yuv_frame_is_taken_at_the_link_size_in_either_chroma_layout`
(a 720p plane set on a 1080p canvas is accepted; 4:4:4/4:2:0 lengths select their encoder; another
target size, video-range planes or no planes fall back),
`encode_jfif_i444_matches_the_bgra_path` (PSNR ≥ 40 dB / worst channel ≤ 8 against the 4:4:4 BGRA
encoder - measured 47 dB in the run).

Engine (`cargo test -p ferrous-engine --lib`): `a_scaled_jpeg_link_plans_jfif_at_the_link_size`,
`a_canvas_420_link_is_the_same_plan_as_before` (the common case is byte-for-byte the old plan),
`a_444_jpeg_link_gets_full_chroma_but_a_mixed_pair_serves_420`,
`a_video_consumer_wins_the_single_pass_over_a_jpeg_link`,
`two_jpeg_links_at_different_sizes_fall_back_rather_than_guessing`.

The invariant is asserted at the call site as well: the JFIF flag, size and chroma layout are applied
together and read back (`compositor.nv12_jfif()/nv12_size()/nv12_full_chroma()`) with
`debug_assert_eq!`; the render pass has its own `debug_assert` that full chroma is JPEG's.

#### Commands that accept it

```powershell
cargo test -p ferrous-link                     # 102 unit + 15 e2e
cargo test -p ferrous-engine --lib              # 125
cargo test -p ferrous-render --lib              # 159 incl. the new full-chroma tests
cargo clippy -p ferrous-link -p ferrous-render -p ferrous-engine --all-targets --no-deps -- -D warnings
cargo fmt -p ferrous-link -p ferrous-render -p ferrous-engine -- --check

# The cost and the pixels (needs the GPU, no app/window):
cargo run --release -p ferrous-link --example link_gpu_bench -- pixels 420 auto
cargo run --release -p ferrous-link --example link_gpu_bench -- pixels 444 auto
cargo run --release -p ferrous-link --example link_gpu_bench -- bench bgra 420 10
cargo run --release -p ferrous-link --example link_gpu_bench -- bench gpu  420 10

# End-to-end A/B (same box, back to back):
$env:FERROUS_LINK_GPU_YUV = "0"; cargo run --release -p ferrous-engine --example render_bench -- 8 gpu heavy --warmup 2
Remove-Item Env:FERROUS_LINK_GPU_YUV; cargo run --release -p ferrous-engine --example render_bench -- 8 gpu heavy --warmup 2
# expect: nv12 0.00 -> 2.00, bgra 1.00 -> 0.00, CPU ~-70 %
```

`link_soak` **cannot** show this path: its frames are made on the CPU, so they never carry GPU YCbCr
and the sink is the CPU scale by construction. A scaled-link row on the pair has to run the app or
`render_bench heavy` and read the sender's counters there (`frames_from_gpu_yuv == sent`).

#### What the pair still owes

1. **A real 1 GbE scaled link with the app** (`docs/LINK-PAIR.md` row 2, updated): `frames_from_bgra
   == 0`, `frames_from_gpu_yuv > 0`, sender CPU below row 1 and the receiver's picture unchanged in
   hand-off p95. `FERROUS_LINK_GPU_YUV=0` reproduces the baseline on the same build.
2. **The 4:4:4 link on the receiving side**: this batch changes what the receiver decodes (full-chroma
   JPEG instead of a 4:2:0 one). The brief's rule is SSIM/PSNR parity; here the GPU picture is better
   at both 1.5:1 and 4:4:4, which is the direction that needs no waiver. Confirm on the pair that the
   decoded 4:4:4 picture is the one the owner wants at the bandwidth it costs (67 Mbps on this
   content vs 48 for 4:2:0).
3. **A 4K canvas** (3:1): parity within 0.24 dB today; if the owner wants it better, the lever is the
   pass filter (bicubic: +9 % bytes), which is a product decision.
4. **GPU budget**: +2 NV12 passes and −1 BGRA read-back per frame for the link, with the compose
   GPU time unchanged in `render_bench` (0.02 ms). A 2070S (the pair's card) should confirm the
   conversion's own GPU time with `FERROUS_GPU_STATS=1`; the pass is two 720p draws.

### 14.17 L13, the audio-drop row, and C12 verified (**done 2026-12-08**)

| item | chosen | why |
|---|---|---|
| L13 | **split into two counters**, not renamed | the two events are not the same: the hand-over slot drops a picture the encoder never asked for (no sequence number was ever assigned), while the job queue shed drops a picture that was already sequenced and answers its sequence empty so the wire order advances. One name could not describe both honestly. |

**The counters.** `SenderStats::frames_skipped_in_flight` (the one-frame channel's slot still held the
previous picture) and `SenderStats::frames_encode_shed` (the 2-picture JPEG job queue displaced a
queued picture). Each is moved only by its own event; `frames_skipped` remains their **sum** so the
soak's `frames_skipped > 0` gate, the summary table and old consumers are unchanged (AUDIT-LINK C4).
`stats_line` prints `skipped N (in-flight X shed Y)`, and `sender_link_json` adds the two keys
`frames_skipped_in_flight` and `frames_encode_shed` next to the total. The engine publishes them for
free: `LinkSenderStats` is `(name, port, Arc<SenderStats>)`.

**The dock rows** (`app/src/docks.rs`): `Skipped · newest wins  N  before encoding` now reads the
in-flight counter and keeps its original hover ("the previous one was still being encoded"); the new
`Skipped · queue full  N  queued picture replaced` reads the shed counter and says the picture had
already been queued and its place is answered empty so later pictures still go out in order. The
receiver card gains `Audio drops  N chunks · N ms   mixer holds 60 ms`, red when either audio counter is
non-zero; the hover says the playout line cuts a post-stall batch to the 60 ms the mixer can hold and
that the lost time is a real gap, not slower audio. It is the same `stat_row` grid and tokens as its
neighbours and allocates nothing per frame (the rows are rebuilt for the dock, not the render loop).

**Tests.** `ferrous-link`: `the_two_skip_events_count_separately_and_still_sum` (a real `push_frame`
fills the hand-over slot and moves only `frames_skipped_in_flight`; `record_encode_shed` moves only
`frames_encode_shed`; the total is the sum) plus the existing C4 queue tests; `ferrous-ffi`:
`a_sender_link_entry_keeps_its_documented_keys` now asserts both published keys; `ferrous` (app):
`receiver_rows_flag_audio_drops_only_when_audio_was_lost` (tone at 0 / non-zero, sample→ms) and
`receiver_rows_are_ordered_and_counted` (13 rows, fixed order, the audio row with the decode rows).

**C12 verified closed.** A scaled Program JPEG link takes the GPU path end to end: the engine turns
each Program JPEG link into `JpegLinkNeed { size: the link's even size }`, and with no video consumer
`plan_nv12_served` returns `Nv12Plan::Scaled(link)` with `jfif = true` and the 4:2:0/4:4:4 layout; the
compositor applies size + JFIF + chroma together (`ferrous-engine/src/lib.rs:6861-6875`,
`6900-6951`), the render pass writes the planes at `nv12_size` (`ferrous-render/src/gpu.rs`
`set_nv12_size`/`read` at `8141-8169`), and the sender classifies them by plane **length** —
`w*h*3/2` or `w*h*3` — not by the canvas (`sender.rs` `jpeg_source`), so `encode_jfif_nv12` /
`encode_jfif_i444` is taken with no BGRA read-back and no `codec::scale`. That is why the L3 lane
measured `frames_from_gpu_yuv` 600/600 and `frames_from_bgra` 0 on the scaled 4:2:0 and 4:4:4 runs
(§14.16); `cargo test -p ferrous-link` pins the length/layout rule
(`a_gpu_yuv_frame_is_taken_at_the_link_size_in_either_chroma_layout`).

**What C12 does not cover** (same section as the C12 status): a link whose target is
`LinkSourceTarget::Scene` or `Source` never appears in `jpeg_links`, so it keeps the BGRA + CPU scale;
so does a scaled link while a video consumer (a recording/streaming output or a canvas-sized Hardware
link) wins the single NV12 pass, one of two JPEG links at different sizes, the 4:4:4 link of a mixed
4:2:0/4:4:4 set, and any run with `FERROUS_LINK_GPU_YUV=0`.

---

### 14.17 C8/L9 - GPU-resident Link pictures are decided per picture (**done; pair run owed**)

#### What existed before

Four one-shot decisions, each closing a door that could not be reopened:

1. `MfDecoder::build` read `gpu_frames()` once and created its D3D11 device on that adapter. If the
   compositor had not answered yet, the decoder landed on the default adapter with `luid = None`
   and was ineligible for the GPU path **for the session** - turning the setting on later did nothing.
2. One failed `publish_shared` set `gpu_failed = true` (`mfdec.rs:224-233`) and every later picture
   took the staging copy + `Map` path. A single picture the ring could not take (a consumer three
   pictures behind, the *normal* case when the fallback is most expensive) disabled the path.
3. `LinkReceiver::latest_frame` - a consumer that needs readable pixels - called
   `set_gpu_frames(None)`, a **process-wide** static. One CPU consumer downgraded every hardware Link
   in the process, permanently (the engine only re-derived the flag on the next device probe, so the
   two consumers could oscillate).
4. Nothing was counted or shown: the downgrade was a `warn!` line and a silent flag.

#### What changed

**`crates/ferrous-link/src/gpu_path.rs` (new, 14.17).** `GpuPath` is one decoder's decision state,
asked for one picture at a time; `GpuPathStatus` is what it publishes for the engine.

* **The retry schedule** (`retry_delay`): the first failure falls back for that picture and the
  **next picture** tries the GPU again; then 250 ms, 500 ms, 1 s, 2 s; the **6th failure in a row**
  gives up for the session (`MAX_CONSECUTIVE_FAILURES = 6`, ~3.75 s of retries). A picture that
  publishes clears the counter. A **full ring** (`SlotsBusy`) is *not* a failure: it is counted
  separately (`slot_busy`), does not back off and never gives up - it is a consumer a few pictures
  behind, not a broken GPU.
* **Give-up is a state, not a flag**: `state = "gave-up"` with `failures`, `consecutive_failures` and
  `last_error`, published through `ferrous_link::gpu_path::statuses()` and copied by the engine into
  `EngineStatus::link_gpu` (`LinkGpuState`). Give-up is undone by a **device change** (see below): a
  new compositor device is a new chance, and after a give-up no rebuild is re-attempted for the
  *same* adapter (no rebuild loop).
* **The adapter is not pinned.** `Parts::open` still tries the compositor's adapter first, but the
  decoder records the adapter its device **actually landed on** (`gpu_ring::adapter_luid`, the same
  check the ring makes for its own textures) and compares it with `gpu_frames()` **for every
  picture**. A mismatch is repaired by `MfDecoder::repair_adapter` at the next **keyframe** - a fresh
  Media Foundation decoder starts clean on an IDR, exactly like a receiver joining the stream, and
  the sender's hardware stream has a 1 s keyframe interval, so the repair is bounded. Keyframes are
  recognised from the Annex B NAL type (`is_keyframe`: H.264 type 5, HEVC 19-21). So the decoder
  follows a compositor that rebuilt on another adapter, and it picks up the compositor's adapter when
  the setting is turned on after the decoder opened. Repair attempts are on the same failure schedule
  and counted (`rebuilds`, `last_error`); the picture(s) until the keyframe read back.
* **The poll rule** (`latest_frame`). The receiver's clear is *not* touched (`receiver.rs` is another
  lane's this round); what changed is what it means and how long it lasts:
  - a poll only clears when the picture it took is a **shared GPU one it cannot convert**
    (`if f.gpu.is_some()`, `receiver.rs:1561-1570`). A poll that gets a JPEG, lossless or CPU-NV12
    picture never cleared anything and still does not - tested end to end
    (`a_poll_on_a_cpu_picture_leaves_the_gpu_preference_alone`);
  - when it does clear, the engine now treats that as **a request for readable pixels**, not the
    setting being switched off: `LinkGpuWatch` sees the preference cleared while its own intent
    (`gpu_link`) is still on, shows `"cpu-requested"`, and re-asserts the compositor's adapter after
    `ferrous_link::PIXELS_REQUEST_GRACE` (**2 s**, the same grace as the media source's `CPU_GRACE`).
    A consumer that still wants pixels asks again on the next GPU picture; one that stopped asking
    gets the path back. `cpu_requests` and `rearms` are counted, so a stale oscillation is visible.
  - **What the API cannot tell** (stated, not guessed): the clear carries no receiver identity, so
    while any CPU consumer is polling, *every* hardware Link on the machine serves memory pictures.
    The per-receiver split ("pixels wanted" per `LinkReceiver`) needs the flag to live on the
    receiver, which this round could not touch; §14.17's engine side is written so that split only
    changes where the flag is stored, not what the engine does with it.
* **L10's counters live here too** (see 14.18): `direct` (blits straight into the ring slot) versus
  `copies` (private target + `CopyResource`), because `GpuOut` can be dropped and recreated while
  the session counters must survive it.

**`crates/ferrous-link/src/mfdec.rs`.** `gpu_failed`, the build-time `luid` decision and the
`publish_shared` shape all moved: `Parts` (device + manager + transform) can be reopened,
`read()` asks `GpuPath::wants_gpu` for every picture, and `publish_shared` returns a typed
`PublishError` so "every slot is held" and "a Direct3D call failed" are handled differently instead
of sharing one `anyhow` string. `native.rs`'s contract is unchanged: a *decode* failure still fails
the session into FFmpeg; a *publication* failure costs one read-back.

**`ferrous-engine`.** `LinkGpuWatch` (the 2 s re-assert) and `link_gpu_state` (the aggregate) run on
the existing 500 ms supervise tick; the result is `EngineStatus::link_gpu`. The aggregate shows the
**worst** decoder state, so one path that gave up is never hidden by another that works. **UI hook
(not wired here)**: `ferrous-ffi` does not carry the field yet (its Link JSON is another lane's in
this round, and L12 already tracks that gap), so the Qt shell cannot show it until a follow-up adds
it; the egui shell can read `Engine::status()` directly if a fix is wanted under soft maintenance.

#### The harness can now measure it

`link_soak --gpu-frames` (receiver): turns the path on with this machine's default adapter standing
in for the compositor's, and polls with `latest_nv12_frame` (what a GPU consumer does - `latest_frame`
takes a shared picture as pixels it cannot read, and correctly asks for memory pictures instead). The
state lines then carry `gpu_state`, `gpu_pictures_on_gpu`, `gpu_pictures_in_memory`, `gpu_direct`,
`gpu_slot_copies`, `gpu_slot_busy`, `gpu_failures`, `gpu_rebuilds`, `gpu_last_error`; with
`FERROUS_GPU_STATS=1` the decoder also logs
`link gpu: vp blits 1.00/frame, slot copies 0.00/frame, direct 1.00/frame, ring 4x8.29 MB, ...` every
five seconds. Without the flag every existing soak run is byte-for-byte the same as before.

#### Evidence on one machine (this box, 4070 Ti SUPER, loopback, debug build, 2026-12-08)

`link_soak` sender `nvenc:6000` + receiver `--gpu-frames`, 16 s:

| field | value |
|---|---|
| `gpu_state` | `on` |
| `gpu_pictures_on_gpu` / `gpu_pictures_in_memory` | **497 / 0** |
| `gpu_direct` / `gpu_slot_copies` | **497 / 0** |
| `gpu_slot_busy`, `gpu_failures`, `gpu_rebuilds` | 0, 0, 0 |
| `frames_displayed` | 495 of 497 |

So the real Media Foundation decode path takes the per-picture GPU decision, publishes every picture
directly into a ring slot, and never falls back. What this does **not** measure is the CPU/GPU
saving (the 4070 Ti SUPER is not the pair's 2070S) or the fallback/retry behaviour under a lagging
consumer - see the owed list.

#### Tests

`cargo test -p ferrous-link` (135 unit + 16 e2e; the counts move with other lanes in this tree):

* `gpu_path::tests::a_failed_picture_falls_back_and_the_next_one_tries_again` - the failed picture
  goes to memory, the next one publishes, and a second failure in a row waits exactly 250 ms.
* `gpu_path::tests::the_retry_schedule_is_next_picture_then_250_500_1000_2000_then_give_up` - every
  step of the schedule, then give-up with `state = "gave-up"`, the counter and the last error.
* `gpu_path::tests::a_successful_retry_clears_the_counter_and_a_new_adapter_is_a_new_chance` - one
  good picture zeroes the counter; after a give-up a different compositor adapter re-opens the path.
* `gpu_path::tests::a_held_slot_is_not_a_failure_and_a_poll_on_a_memory_picture_does_not_disable_the_path`
  - 20 slot-busy pictures in a row leave `failures == 0`, the state `"on"`, and nothing latched.
* `gpu_path::tests::an_adapter_mismatch_asks_for_the_compositors_luid_and_re_checks_after_a_rebuild`
  - `adapter-wait` asks for the compositor's LUID, the rebuild accepts it, and a **second** LUID
  change is followed again (no stale choice).
* `gpu_path::tests::statuses_lists_live_decoders_only` - the published list follows the decoders'
  lifetime.
* `link_e2e::a_poll_on_a_cpu_picture_leaves_the_gpu_preference_alone` - a real JPEG link polled with
  `latest_frame`/`latest_nv12_frame` for 10 frames leaves `gpu_frames_wanted()` untouched.
* `mfdec::tests::a_keyframe_is_recognised_for_both_codecs` - the rebuild gate.

Engine (`cargo test -p ferrous-engine --lib`, 153): `link_gpu_tests::a_poll_is_a_request_for_pixels_not_the_setting_being_turned_off`
(the 2 s grace, one request not one per tick, one re-assert), `..._a_setting_that_is_off_clears_on_its_own_poll_and_is_never_re_asserted`,
`..._the_worst_decoder_state_is_what_the_status_shows` (aggregate + counters + `cpu-requested`).

#### What the pair still owes (3900X / RTX 2070S)

The loopback magnitude is now measured (**14.19**: -1.37 ms of receiver CPU per 1080p picture, ~-8 % of
a core at 60 fps, +33.7 MiB of VRAM for the ring); what is left is the 2070S and the app.

1. **The saving and the fallback under load.** `link_soak --gpu-frames` on the 2070S for 10 min at
   1080p60 `nvenc:6000`, receiver CPU seconds and working set against the same run without the flag
   (decoder read-back + upload removed; 14.19 has the loopback shape and the command). Its decode
   engine and PCIe 3.0 x16 share are what the feature is for - the loopback number is a floor for it.
2. **The retry under a lagging consumer.** `--pause-poll-at 20 --pause-poll-for 2` (the consumer
   stops polling, the ring fills): `gpu_slot_busy` must rise, `gpu_failures` must stay 0, and the CPU
   read-back rate must return within 1 s - the C8 acceptance.
3. **A real device rebuild.** `gpu-probe.ps1 -Launch` with the setting on: the decoder must log one
   `Link decoder rebuilt on the compositor's adapter` and `gpu_rebuilds` must be 1, with no read-back
   after the next keyframe.
4. **Two PCs, one CPU consumer.** A filtered Link source (a plugin filter) plus a GPU-drawn Link on
   the same receiver: the documented residual is that both read back while the filter polls. Confirm
   the cost is the read-back and not a stall, and decide whether the per-receiver split is worth the
   receiver-side flag (post-beta).

#### Commands that accept it

```powershell
cargo test -p ferrous-link          # 135 unit + 16 e2e
cargo test -p ferrous-engine --lib  # 153
cargo clippy -p ferrous-link --all-targets --no-deps -- -D warnings
cargo clippy -p ferrous-engine --lib --no-deps -- -D warnings
cargo fmt -p ferrous-link -p ferrous-engine -- --check

# The path, on one machine (debug is enough for the counters):
$env:FERROUS_GPU_STATS="1"
target\debug\examples\link_soak.exe --role sender --port 47900 --codec nvenc:6000 --state $env:TEMP\s.jsonl --seconds 20
target\debug\examples\link_soak.exe --role receiver --target 127.0.0.1:47900 --state $env:TEMP\r.jsonl --seconds 15 --gpu-frames
# expect: gpu_state "on", gpu_pictures_in_memory 0, gpu_direct == gpu_pictures_on_gpu, gpu_slot_copies 0
```

---

### 14.18 L10 - the video processor blits straight into the ring slot (**done; pulled by the same lane**)

Taken from `docs/archive/wip/perf/L10-DESIGN.md`, which the render lane wrote because it could not touch this
crate; `mfdec.rs` was already open for 14.17, so the two landed together.

**Which came first.** 14.17 first (the per-picture decision, typed `PublishError`, `Parts::reopen`),
then L10's shape **inside** that attempt: `publish_shared` now asks `GpuOut::publish`, which reserves
the slot **before** the blit and blits into the slot itself. The two are one function, so they were
written as one: the ordering change (L10) is what makes a doomed picture cheap, which is precisely
what the C8 fallback needed.

**What changed** (`mfdec.rs` `GpuOut`, `gpu_ring.rs`):

* `GpuOut` holds **one output view per ring slot** over `Ring::slot_texture(i)` instead of a private
  BGRA texture, so `VideoProcessorBlt` writes the slot and `publish_current` publishes it with **no
  `CopyResource`**: 8.29 MB per frame at 1080p (~1 GB/s of VRAM traffic at 60 fps) gone, and the
  private 8.29 MB target (resident for the decoder's life) with it.
* **Acquire before the blit.** The old order blitted into the private target and only then found the
  ring full; a refused picture now costs no GPU work at all and is reported as `SlotsBusy`.
* **The driver fallback is one line of behaviour, not a failure.** If `CreateVideoProcessorOutputView`
  refuses a shared texture, `GpuOut::new` (production, `Mode::DirectFirst`) logs once and builds the
  pre-L10 private target + `Ring::publish` instead, counting `copies`. That degrades to today's
  behaviour instead of failing the GPU path and dropping the session into the C8 read-back.
* `gpu_ring::SLOTS` is public (the output views are made per slot) and `gpu_ring::adapter_luid` is
  `pub(crate)` (14.17 reads the decoder device's adapter with the same check the ring uses).
* **The counters** are `GpuPathStatus::direct` and `copies` (not `ReceiverStats`: `receiver.rs` is
  another lane's this round, and `GpuOut` is dropped on a device failure while the session counter
  must survive). `FERROUS_GPU_STATS=1` prints them per frame every five seconds:
  `link gpu: vp blits 1.00/frame, slot copies 0.00/frame, direct 1.00/frame, ring 4x8.29 MB, ...`.
  The soak's `--gpu-frames` state lines carry `gpu_direct` and `gpu_slot_copies` so a script can gate
  on them without a logger.

**Lifetime** (the design's argument, unchanged): `Ring::acquire` only returns a slot whose
`SlotGuard` strong count is 1, and `publish_current` clones that `Arc` into the `SharedFrame`, so a
slot a compositor (or the receiver's timeline, or a projector) still holds is never written again;
`publish_current` signals the ring's shared fence after the blit and flushes, and the compositor
already waits on that value. No fence, no extra slot, no new ordering.

#### Tests (`cargo test -p ferrous-link`, on the real device; they print a note and skip without one)

* `mfdec::tests::the_slot_path_and_the_copy_path_produce_the_same_pixels` - a synthetic NV12 picture
  (luma ramp, two flat chroma planes) through **both** paths on one device, each published texture
  read back through its NT handle: **byte-for-byte equal**, and not a flat colour.
* `mfdec::tests::a_slot_a_consumer_holds_is_never_written_again` - publish, hold the picture,
  scribble black into its slot, publish three more (three slots), then the 5th publication returns
  `SlotsBusy`; the held picture still reads the scribble and `ring.acquire()` returns `None`.
* `mfdec::tests::the_stats_line_counts_direct_blits_instead_of_slot_copies` - the line's prefix
  (`vp blits 1.00/frame, slot copies 0.00/frame, direct 1.00/frame`) and `ring 4x8.29 MB`, and that an
  interval with no picture prints nothing.

Consumer side unchanged: `cargo test -p ferrous-render --lib` 170 passed, 11 ignored.

#### Evidence

Loopback `nvenc:6000` with `--gpu-frames` (14.17's table): **`gpu_direct` 497, `gpu_slot_copies` 0**
over 497 published pictures - the real decode path, not just the unit test. The private target is gone
from the decoder; forcing it back in the A/B (14.19) costs **+8.5 MiB of dedicated VRAM** per 1080p
hardware Link, measured.

#### What the pair still owes

The design's operator run, unchanged: `pwsh -File tools/gpu-probe.ps1 -Launch` with a hardware Link
and GPU frames on, before/after per-frame GPU time and frames/s; acceptance `handoff_ms_p95` within
1 ms, no dropped frames, `slot copies 0.00` for a 10-minute run. The VRAM half is now measured
(14.19: +8.5 MiB for the copy path); what needs the **2070S** is the GPU time the copy costs, which
this harness cannot see.

#### What the pair still owes

The design's operator run, unchanged: `pwsh -File tools/gpu-probe.ps1 -Launch` with a hardware Link
and GPU frames on, before/after per-frame GPU time and frames/s; acceptance `handoff_ms_p95` within
1 ms, no dropped frames, `slot copies 0.00` for a 10-minute run. Needs the **2070S**: this box's number only
proves the copy is gone, not what it was worth on the pair's card.

---

### 14.19 What the GPU picture path actually saves - the loopback A/B (**measured 2026-12-08; the 2070S still owed**)

`link_gpu_bench ab [secs] [runs] [WxH]` (new mode; `examples/link_gpu_bench.rs`) runs the A/B 14.17 asked
for without the app: three arms of one real loopback Link (sender + receiver + the poll loop in one
process), **interleaved run by run** so a contended box does not reward whichever arm ran in a quiet
spell.

| arm | what it does |
|---|---|
| `cpu` | `set_gpu_frames(None)`: the decoder copies every picture through a staging texture + `Map` and hands back NV12 planes |
| `gpu` | `set_gpu_frames(Some(default adapter))`: the decoder converts on its device and publishes the ring slot the compositor would open (L10's direct blit) |
| `gpu-copy` | `gpu` with `gpu_path::force_copy_path(true)`: the pre-L10 shape, VP blit into a private BGRA target then `CopyResource` into the slot |

Same scene (8 animated NV12 frames round-robin), same bitrate, same consumer: **one poll per 60 Hz
tick with `latest_nv12_frame`, the picture dropped after "drawing"** - so the difference is the
decoder's own publication work, not a CPU colours conversion the GPU arm would never do.

#### The number (1920x1080, h264_nvenc 6000 kbps, 60 fps, 10 s x 4 runs per arm, RTX 4070 Ti SUPER, debug build)

| arm | process CPU s per 10 s (min..max) | % of a core | **ms per displayed picture** | pictures/s | dedicated VRAM |
|---|---|---|---|---|---|
| `cpu` | **1.40** (1.27..1.48) | 14.0 (12.7..14.8) | **2.33** (2.11..2.47) | 60.0 | 34.9 MiB |
| `gpu` | **0.59** (0.45..0.72) | 5.9 (4.5..7.2) | **0.99** (0.76..1.20) | 59.2 (56.9..60.0) | 68.6 MiB |
| `gpu-copy` | 0.83 (0.59..1.17) | 8.3 (5.9..11.7) | 1.39 (0.99..1.96) | 60.0 | 77.1 MiB |

**On, minus off: -0.81 s of process CPU per 10 s run (-8.1 % of a core), i.e. -1.37 ms per displayed
1080p picture** - the receive side's CPU falls from 2.33 to 0.99 ms a picture, so the read-back is
~58 % of what the decoder costs on this box. Three repeats agree on the shape and not on the
absolute: 8 s x 3 gave **-1.38 ms (-8.3 %)**, 10 s x 4 gave **-1.36 ms (-7.3 %)**, and a fourth
session that happened to run its GPU arms in quiet windows gave **-1.95 ms (-11.7 %: cpu 2.41 vs gpu
0.46 ms a picture)**. So the honest statement is **-1.4 to -2.0 ms per 1080p picture (-7 % to -12 % of
a core at 60 fps)**, i.e. the GPU path costs a third to a half of the read-back path; which end of that
range a run lands on tracks how contended the box was, not anything in the code.

Counters from the same runs: `gpu_state "on"`, `on_gpu` 604 of ~610 pictures, `direct` 604,
`copies` 0, `failures` 0, `rebuilds` 0. VRAM moves the other way: **+33.7 MiB for the GPU path** (the
4-slot 1080p BGRA ring, 31.6 MiB of storage plus overheads) - it is a new allocation the readback path
does not need, not a saving.

#### The L10 half, as a number

`gpu-copy` differs from `gpu` in exactly two ways, both readable here:

* **+8.5 MiB of dedicated VRAM** (77.1 vs 68.6 MiB) - the private BGRA target, 7.91 MiB at 1080p plus
  DXGI's reporting granularity. That is L10's "8.29 MB less VRAM", measured.
* **The copy itself is not a CPU cost**: -0.05 / +0.00 / +0.25 s across the three sessions, i.e. noise
  around zero, because `CopyResource` is GPU work. What it costs is 8.29 MB of VRAM traffic per frame
  (~1 GB/s at 60 fps) and 0.02-0.05 ms of GPU time - numbers this harness cannot see; `gpu-probe.ps1`
  on the pair is what prices them. The pre-L10 design's claim (an avoidable full-frame copy) stands;
  the CPU A/B above simply shows no CPU side to it.

#### A finding the harness also exposed: the 4-slot ring vs the timeline

`slot_busy` (pictures that found all four ring slots still referenced and fell back to the read-back)
was **11-14 of ~610** in these runs but **110-388** in four earlier runs, and `failures` stayed 0
throughout. The GPU path is therefore 97-98 % direct in the good runs and ~80 % in the worst, not
100 %. The first guess here - "the timeline holds up to ~17 pictures, so it pins every slot" - was
wrong in one part and right in the important one: 17 was a startup transient, the steady-state depth
is 2-4, and it is **the ring being exactly as deep as `TIMELINE_FLOOR`** that turns a normal queue at
its floor into a full ring. **14.20 measures it** (4 vs 6 vs 8 slots, which pinner, VRAM per slot) and
its answer is: keep 4, the fallback is cheaper than the VRAM.

#### Limits, stated in the harness output as well

* **One process**: sender, receiver and the poll loop. The encoder is FFmpeg's child and is **not**
  counted; the pipe write and the loop are, identically in every arm.
* **Loopback**: no PCIe share, no 1 GbE, no second clock. It shows the receiver-side decoder CPU and
  which path was taken; it does **not** show the 2070S's decode-engine cost or behaviour on a real
  network (jitter, retransmission, bufferbloat).
* **Nothing is drawn**: the compositor's upload of NV12 planes (the fallback's other half) and the draw
  are absent, so the `cpu` arm is a floor, not the app's full cost.
* **Contended box**: 2-14 `cargo`/`rustc` processes were alive during these runs (sampled every
  second, reported per run as `[contended]`). Absolute CPU is `[contended]`; **the on/off delta is the
  result**.

#### So: what is proven, and what is still owed to the pair

Proven here: (a) the path is taken - every picture is published on the GPU and blitted straight into
the ring slot; (b) L10's copy and its 8.29 MB target are gone (`copies 0`, -8.5 MiB); (c) the
receiver-side CPU difference on **this** CPU/GPU is **-1.37 ms per 1080p picture, -8 % of a core at
60 fps** for one hardware Link.

Still owed to the 3900X / RTX 2070S pair:

1. the same A/B on the 2070S (a different NVDEC generation and a PCIe 3.0 x16 link: the read-back half
   is the part most likely to be dearer there, so the delta should grow, not shrink);
2. `gpu-probe.ps1 -Launch` with the setting on, for the GPU time the copy and the VP blit actually
   cost (this harness can only see process CPU);
3. the compositor's half: the NV12 upload the fallback needs and the shared-texture draw the GPU path
   uses, neither of which exists without the app;
4. 4K (12.4 MB per read-back, 4x the traffic) - and the `slot_busy` ring-depth question above at 60 fps
   with a real compositor as the consumer.

Command that produced the table (`cargo run -p ferrous-link --example link_gpu_bench -- ab 10 4` is the
same binary; the dev profile is already optimised):

```powershell
cargo build -p ferrous-link --example link_gpu_bench
target\debug\examples\link_gpu_bench.exe ab 10 4 1920x1080
# expect: gpu on_gpu == pictures, copies 0, failures 0; the delta line around -1.3 ms per picture
```

---

### 14.20 C8/L9's `slot_busy`: which one pins the ring, and is a deeper ring worth it? (**measured 2026-12-08; keep 4, and the cap now follows the ring**)

14.19 saw `slot_busy` between 11 and 388 per run and guessed the timeline (then believed to hold ~17
pictures) was the pinner. That guess was half right and half wrong, so this settles it: what holds a
slot, whether the timeline is doing anything it should not, and whether 8.29 MB a slot buys the
fallback back.

#### What the harness now records, per run

`link_gpu_bench ab [secs] [runs] [WxH] [slots]` (the `slots` list makes the ring depth an arm
dimension: `gpu@4`, `gpu@6`, `gpu-copy@8`, ...; `gpu_ring::set_slots_for_measurement` is the switch,
the built default stays 4). Per run: `slot_busy` and `direct`/`copies` (the decoder), **the pictures
the timeline holds sampled every 60 Hz tick** (`timeline_mean`, `timeline_max`, and `timeline_deep` =
ticks where the timeline alone held enough pictures to fill the ring), the adaptive cap and the p95
that produced it, VRAM **sampled during the run** (peak, not the end-of-run reading, which lags frees),
process CPU, working set, and the `cargo`/`rustc` count. A 1.5 s warm-up runs before the clock starts,
so the pipeline filling is not charged to "max depth", and `busy_after_cap` counts the failures after
the cap had converged to the floor (the first ~28 s of a session run with the cap still descending
from 32: one picture per second, by design).

#### Which one pins the slots

| run (1920x1080, 40 s, cap converged to 5) | timeline mean / max | **deep ticks** | `slot_busy` / 1000 | of those, after the cap converged | cpu ms/picture |
|---|---|---|---|---|---|
| `gpu@4`, quiet queue | 2.0 / 3 | **0** of 2400 | 17 | - | 1.91 |
| `gpu@4`, queue at the floor | 3.8 / 4 | **1953** of 2400 | **208** | 108 over 15 s (12 %) | 2.13 |
| `gpu@6`, same conditions | 3.5 / 4 | **0** | 4 | 0 | 1.62 |

So it is the **timeline's depth**, not its cap: `slot_busy` tracks `timeline_deep` exactly (0 deep
ticks → <0.5 % busy; 81 % deep ticks → 21 % busy), and the cap was 5 in both. The pinner is not a
consumer that never releases: the harness drops every picture at once and the timeline still sat at
4, because 4 is `TIMELINE_FLOOR` - the depth the timeline is *designed* to hold when the pacer's hold
grows with the measured jitter. The ring is also 4, so at the floor the timeline alone fills it and
the picture being published has no slot: **ring depth == `TIMELINE_FLOOR` == 4 is the structural
problem**, and one extra picture in flight is all it takes.

#### The experiment (4 vs 6 vs 8 slots, interleaved, 10 s x 4 runs per arm, 1920x1080)

| arm | cpu ms/picture | `slot_busy` / 1000 | timeline mean / max | deep ticks | VRAM |
|---|---|---|---|---|---|
| `cpu` (read-back) | 3.38 | 0 | 3.1 / 7 | - | 34.9 MiB |
| `gpu@4` | 2.35 | **48** | 2.1 / 8 | 28 | 68.6 MiB |
| `gpu@6` | 2.06 | **23** | 2.7 / 5 | 0 | 85.5 MiB |
| `gpu@8` | 2.01 | **17** | 2.6 / 4 | 0 | 102.4 MiB |
| `gpu-copy@4` | 1.71 | 43 | 2.4 / 5 | - | 77.1 MiB |
| `gpu-copy@8` | 1.67 | 11 | 2.7 / 6 | - | 110.8 MiB |

**VRAM per slot, measured: +8.44 MiB** (4 -> 6 = +16.9, 4 -> 8 = +33.8, and the copy target is +8.4
at every depth) - the 7.91 MiB texture plus DXGI's accounting granularity. At 1080p a slot is
**8.29 MB** and at 3840x2160 it is **33.2 MB** (31.6 MiB), so a 4 -> 6 ring costs **+16.9 MiB at
1080p and +63 MiB at 4K**, per hardware Link.

Three long (40 s) sessions at `gpu@4` gave 17, 208 and 15 busy per 1000, against 5, 4 and 8 at
`gpu@6`: **the 4-slot ring is bimodal** (1.5-2 % when the queue sits at 2-3, 21 % when it sits at its
floor), and 6 slots keep it under 1 % either way. **The CPU difference between the depths is inside
the run-to-run spread** (1.95 vs 2.17 ms/picture in one pair, 1.78 vs 1.91 in another): the fallback
is cheap, so 4x fewer fallbacks barely moves the CPU - which is the answer to the question.

#### Recommendation: **keep 4 slots. Do not spend VRAM on this.**

* What 6 slots buys: the 21 % tail becomes 0.4 %, i.e. at most **~0.4 ms of CPU per picture in the
  bad state** (2.13 -> 1.62) and ~0.05 ms in the common one: between **0.2 % and 2.5 % of one core at
  60 fps**, and the CPU measurements cannot even resolve it reliably.
* What it costs: **+16.9 MiB per 1080p hardware Link, +63 MiB per 4K one** (a 4K ring would go from
  127 MiB to 190 MiB), permanently, in a budget `GPU-BUDGET.md` makes binding. 8 slots is strictly
  worse value: +16.9 MiB over 6 for `slot_busy` 23 -> 17 per 1000 in a 10 s run and no measurable
  difference in the 40 s one.
* What the owner gives up by going to 6: VRAM budget for a sub-3 % core saving, *and* the signal that
  the ring is undersized for the timeline it is paired with - the 21 % case would be papered over.
* The **zero-VRAM lever** is in `receiver.rs`: clamp the cap to `ring - 2` so the queue can never fill
  the ring by itself. **Landed (2026-12-08, the subsection below)**: it removes the fallback tail for no
  VRAM, and in the runs measured it did not cost a picture - it dropped fewer.
* `slot_busy` is published (`EngineStatus::link_gpu`, the soak's `--gpu-frames` lines), so the pair can
  watch the bad state on a real network before anything is spent.

#### Correctness: is the timeline holding more than it should?

**No.** The depth never exceeded the cap: 4 (or 9 during a burst) against a cap of 5 at the end of a
40 s run, and the deeper maxima (7-12) happened while the cap was still descending from its start at
32 - by design, one picture per second, so a session's first ~28 s tolerates a deeper queue than its
steady state. That is a tuning property, not a bug, and it is *why* short runs look worse than long
ones. The structural issue that remains is the coincidence `ring == TIMELINE_FLOOR`; the audit's L8
work made the cap adaptive but left the ring at the floor's value.

#### The zero-VRAM lever, implemented and measured (2026-12-08)

**The rule.** The timeline holds `queue + 1` pictures (the one showing), and publishing the next needs
one more slot, so a GPU link's cap is limited to `ring slots - 2`: ring 4 -> cap 2, ring 6 -> cap 4,
ring 8 -> cap 6, and a ring already big enough for the adaptive cap leaves it untouched. It is applied
when the session starts (a hardware link: `Timeline::set_ring_depth(Some(gpu_ring::slots()))`) and on
every adapt tick, and only while pictures are actually being kept on the GPU (`gpu_frames()` on) - a
link that reads every picture back pins no slot and keeps the plain cap. `receiver::set_cap_clamp_for_measurement`
plus `link_gpu_bench ab <secs> <runs> <size> 4 on,off` is the A/B; the clamp is the shipping rule.

**Measured** (1920x1080, 40 s runs, ring 4, interleaved, 3-7 `cargo`/`rustc` on the box throughout -
absolute CPU is `[contended]`, the two sessions below are separate):

| arm | cpu ms/picture | `slot_busy` / 1000 | dropped / 1000 | timeline mean / max | cap | VRAM |
|---|---|---|---|---|---|---|
| `gpu@4` **no clamp** (the shape before) | 1.37 / 1.65 | **11.3 / 13.0** | 19.8 / **31.2** | 2.7 / 5 | 5 | 68.7 MiB |
| `gpu@4` **clamp** (shipping) | 1.95 / 1.84 | **0.0 / 0.0** | **7.6 / 15.9** | 2.4 / 3 | 2 | 68.7 MiB |

* **The fallback is gone** in the states these runs reached (1.1-1.3 % -> 0). The 208/1000 state of
  the first table cannot recur by construction: with a 4-slot ring the timeline's depth is capped at 3,
  so it can never fill the ring on its own.
* **No picture is lost to the clamp here - fewer are**: drops *fell* (19.8 -> 7.6 and 31.2 -> 15.9 per
  1000). A shallow queue cannot accumulate the backlog that `take_due` later drops in one tick, and the
  overflow path now counts the picture it replaces when the consumer never saw it (a small accounting
  fix in `Timeline::push`, the same rule `trim_idle` uses), so nothing is silent either way.
* **VRAM unchanged** (68.7 MiB both arms) and **CPU per picture indistinguishable** (the two sessions
  disagree on the sign, both inside the contended spread of the CPU arm, 3.4-4.0 ms/picture).
* The copy arm benefits too: `gpu-copy@4` went from 42-209 busy per 1000 to **0**, at the same
  +8.4 MiB its private target always cost.

**Where it can cost pictures.** Only on a link whose jitter genuinely needs more than `ring - 2` frames
of hold - the links whose measured p95 drives the target above the limit. There the clamp turns a
fallback into a drop, which is the wrong way round. This box's loopback never produced that (p95 0-16 ms
-> target 2-5, depth 2-4), so the cost is unproven in either direction; the pair's Wi-Fi run is where it
would show. If `frames_dropped` rises with the clamp there, the knob is the **ring**, and the clamp now
says exactly how deep it must be (`target + 2`) instead of guessing - which is the cheapest way to buy
jitter cover.

Tests: `the_cap_never_exceeds_what_the_ring_can_serve` (every depth 2..=16, including after a 200 ms
p95 pushes the target up), `a_healthy_link_still_reaches_its_normal_depth` (ring 8 -> cap 6, ring 4 ->
2, no ring -> 6), `a_burst_that_would_have_filled_the_ring_drops_one_and_counts_it` (a 4-picture burst:
depth 3 and one counted drop at ring 4; nothing at ring 8), `the_clamp_waits_until_pictures_are_kept_on_the_gpu`.

---

### 14.21 L17's default, measured where it can be (**2026-12-08; the pair owes the p95/game check**)

14.13 flipped the policy on. Two things are measurable on one machine even though the *Link win* is
not: that the OS really put every claimed worker below normal, and the **direction** of the trade when
the cores are contended (a below-normal worker yields to normal-priority work). Neither is evidence of
a speed-up; both are evidence that the default does what it says.

#### Observed thread priorities (the mechanism's own getter, `GetThreadPriority`)

`cargo test -p ferrous-link --lib receiver::reconnect_tests` spawns one thread per worker kind the
policy claims and reads its priority back:

| worker thread | policy off (`=normal`) | default (below-normal) |
|---|---|---|
| `link-decode-0`, `link-decode-7` (JPEG/lossless workers) | `THREAD_PRIORITY_NORMAL` (0) | `THREAD_PRIORITY_BELOW_NORMAL` (-1) |
| `link-present` (orderer/presenter) | 0 | -1 |
| `link-stream-dec` (FFmpeg-fed hardware decoder) | 0 | -1 |
| `link-native-dec` (in-process Media Foundation decoder) | 0 | -1 |
| the process's priority class | unchanged | unchanged |

Asserted per thread by `every_worker_kind_runs_below_normal_by_default` and
`the_off_switch_keeps_every_worker_kind_at_normal_priority`; the process class is asserted unchanged
by `the_decode_priority_moves_the_worker_thread_not_the_process`. The tests take a lock because the
policy is one process-wide atomic - a parallel test flipping it between two workers' observations was
a real failure mode while this was written, not a hypothetical.

#### The direction, under a fully subscribed machine

`the_below_normal_worker_yields_to_a_normal_priority_competitor`: one worker thread (carrying the
policy, as a decode worker does) against one normal-priority CPU-bound "competitor" per core, on this
32-thread box, 1 s per arm, work counted as loop iterations:

| arm | worker share of the work |
|---|---|
| policy off (normal priority) | **1.7 %** (1 185 957 936 iterations) |
| default (below normal) | **0.3 %** (234 271 069 iterations) |

The magnitude moves with whatever else the box is doing (an earlier run of the same test read 1.6 %
vs 0.7 %), but the direction did not: under full subscription the below-normal worker gets roughly a
fifth to a sixth of the CPU share of the normal one, and the normal-priority threads get the rest.
That is exactly the trade the default makes, stated in both directions: **the decode worker yields;
the work at normal priority - the encoder, the game - does not.** With one competitor per core it
matters; with spare cores it does not, which is why the cost is "nothing in principle" when the
receiver is the only workload.

**What this is not:** a Link measurement. In a loopback run the competitor *is* the sender's encoder in
the same process, so the same numbers would "prove" that lowering the decoder starves the encoder -
true, and irrelevant to the pair, where the encoder/game is a separate workload the user is watching.
No `decode_p95`, `handoff_ms_p95` or frame-rate claim is made here; 14.13's pair procedure is the test,
and the switch (`FERROUS_LINK_DECODE_PRIORITY=normal`) is the revert.
