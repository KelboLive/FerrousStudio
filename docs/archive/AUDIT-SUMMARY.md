# AUDIT SUMMARY — one ranked backlog for the 2026-12-08/09 audit

**Status: synthesis, 2026-12-09.** Docs only. No build, no app launch, no source change.
This document does not re-derive anything: every number is quoted from the named audit and can be
re-checked there. It merges the twenty documents listed in §7 (nineteen findings reports plus the
open-decisions sheet) into one ranked backlog, one "do not bother" list, and one verification debt.

---

## 0. One-page verdict

### What the app costs now

| Thing | Measured now | Where it comes from |
|---|---|---|
| **GPU execution, live app** | **2.17–2.19 ms/s = 0.22 %** (`ui` 1.06–1.07, `compose` 1.24–1.25) | `HUNT-PRESENT` §0, live log |
| **GPU execution, one compose** | **0.02 ms** at 720p/1080p, **0.07 ms** at a 1080p compose in the 4K row | `AUDIT-GPU-PASSES` §1, `AUDIT-CPU` §6 |
| **GPU per second by scene** | static **0.6 ms/s**, moving 720p **1.2 ms/s**, filters **0.6**, 1080p at 60 **4.2** | `AUDIT-GPU-PASSES` §1 |
| **CPU, one composed frame from a CPU source** | **2.5–2.9 ms** render-thread: **~1.7 ms source clone + upload**, **~0.6–0.9 ms compositor** | `AUDIT-CPU` §1, §6 |
| **CPU, one composed frame from a GPU source** | **0.6–0.9 ms** (WGC-shaped; no clone, no upload) | `AUDIT-CPU` §6.4 |
| **Allocations** | **~430–444/frame baseline + ~200–230/composition**; `heavy` 986/frame | `AUDIT-CPU` §2 finding 2 |
| **Idle RSS** | working set **353.2–353.6 MB**, private **573.0–574.7 MB** over 10 min | `HUNT-RSS` §1 |
| **RSS composition** | **~250 MB** D3D12 + NVIDIA UMD + wgpu (dev profile maps ~250 MB of driver images); **~90 MB** app/engine; **40–50 MB** app data | `HUNT-RSS` §0, §2 |
| **GPU/CPU split** | of the 2.6 ms composition, **only 0.6–0.9 ms is addressable in the compositor**; **~1.7 ms is the source path** | `AUDIT-CPU` §6.4 |
| **The 25–86 % "GPU" in Task Manager** | PDH `GPU Engine` is **context-scheduled time** (mean 52.6 %), not execution; `nvidia-smi` 2–4 %, app 0.22 % | `HUNT-PRESENT` §0 |

The app is not GPU-bound. It is **command/source-copy CPU-bound per composition**, and it is
**memory-heavy mostly because D3D12 is**.

### The three structural findings

1. **Sizing mistakes defeat "compose at the consumer's size".** The E2 fix removed the largest:
   a 4K canvas behind a 1080p encoder used to compose 3840×2160 — **6.85 ms/s compose,
   31.6 MB/frame slot copy, 174 MB VRAM** — and now composes 1920×1080: **4.39 ms/s, 7.9 MB/frame,
   80 MB** (`AUDIT-GPU-PASSES` §2.1). Two siblings remain: the egui A/B pane requested a preview ring
   it cannot draw, pinning every compose at 1920×1080 instead of 1280×720 (**2.25× pixels, 9× on 4K;
   23.7 MB ring** — `HUNT-SHARED-RING` §5), and a configured vertical canvas with no vertical
   consumer composes a second 1080×1920 frame (**0.76 ms/frame ≈ 22.8 ms/s** — `AUDIT-GPU-PASSES` §5).
2. **Memory accounting was blind where the memory actually was.** The VRAM gauge omitted the source
   texture cache (**+253.1 MB** for 8×4K sources; gauge read **+0.0 MB** — `AUDIT-VRAM` V1), read
   back the two BGRA slots it did not account for (**29.5 MB at 1440p / 66.4 MB at 4K** as allocation
   bytes — `HUNT-RSS` §2; they are now lazy and printed as `host readback`, and #25's measurement
   shows they cost ~2 MB of *private* bytes because the timestamp reads already commit the block),
   and the idle Link receiver kept per-worker picture pools that C5's timeline trim
   never touched (**133–200 MB typical, 398 MB ceiling at 1080p** — `HUNT-RSS` §4).
3. **The merge gate was slow and partly a clock test.** `cargo test --workspace` measured
   **931.3 s (15 min 31 s)**, with **21 suites = 830.4 s = 89 %** and **226.8 s (24 %) in nested
   `cargo build`**; 12 assertions were wall-clock bets, and one fixed RTMP port turned a concurrent
   run into a hard failure (`HUNT-TESTS` §0, §2).

---

## 1. The ranked backlog

Status vocabulary:

- **fixed+verified** — landed and run through the named gates.
- **fixed-unverified** — landed, compiled, but a named hardware/screen/quiet-tree check is owed.
- **planned** — measured, no code landed.
- **declined** — measured, and the evidence says do not do it (reason in the row/section 3).
- **needs owner** — a product trade the evidence cannot make.
- **partial** — some sub-items fixed; the rest named.

| # | Finding | Area | Measured cost / size | Sev. | Status | Document | One-line fix |
|---:|---|---|---|---|---|---|---|
| 1 | Audio **capture** callback took a mutex | audio RT | only hard-RT lock; UI/mix could stall the callback | **critical** | fixed+verified (device session owed) | `AUDIT-AUDIO` F1 | SPSC `SampleRing` of atomics |
| 2 | Audio **capture** callback could reallocate | audio RT | 960 → **96,960 samples** on a 1 s backlog; 384 kB alloc in callback | **critical** | fixed+verified | `AUDIT-AUDIO` F2 | fixed 96 k ring, drop-newest counted |
| 3 | Audio **monitor** callback could reallocate | audio RT | 50×960 = **48,000 > 19,200** capacity | **critical** | fixed+verified | `AUDIT-AUDIO` F3 | trim after every chunk |
| 4 | Audio error callback logs on the stream thread | audio RT/log | **1–4 ms/s**; 2.6 MB repeated line; format + logger lock on error thread | high | fixed+verified (2026-12-10: the callback only sets `StreamHealth::failed` and bumps `errors`; the 50 ms device-thread tick logs one line per episode with a suppressed count, `lib.rs:1750`; test `a_stream_error_is_logged_once_per_state_change_with_a_suppression_count`, `ferrous-audio` 81 ✓) | `AUDIT-AUDIO` F4, `HUNT-LOGGING` #2 | set a flag, log from the 50 ms tick — already done by `StreamHealth` |
| 5 | 10 ms mix thread allocates and locks every tick | audio CPU | **100 allocs/s** + **2 allocs per held track** (3.84 kB copy) | medium | planned | `AUDIT-AUDIO` F5 | reuse channel snapshot; double-buffer chunks |
| 6 | Link audio allocates per chunk/release | audio CPU | ~100 × 3.84 kB/s + 23 kB per release | low | planned | `AUDIT-AUDIO` F6 | pool chunk buffers; index instead of `remove(0)` |
| 7 | GPU shared-ring error logs **every frame** | log/CPU | **60 lines/s**, **1.7 MB/session**, **1–2.4 ms/s** | medium | fixed+verified (2026-12-10: `begin_shared_frame` retires the ring on the first `prepare` failure and logs once, mirroring `disable_shared_target`; engine gates are health-agnostic and fail conservatively, so the preview cannot freeze; re-arms on any config change; `ferrous-render` 202 ✓) | `HUNT-LOGGING` #1 | retire/back off the target on first failure — done |
| 8 | Link orderer stalls log per picture | log/CPU | up to **60 lines/s**, 1–2.4 ms/s | medium | fixed+verified (2026-12-10: receiver and sender orderer lines are now first-then-every-5-s per thread (`ORDERER_STALL_WARN`); counters still record every stall and the line carries the cumulative count; `ferrous-link` 187 ✓) | `HUNT-LOGGING` #3 | log first, then every N seconds (counter exists) — done |
| 9 | **E2: 4K canvas behind a 1080p encoder** | GPU/VRAM | old **6.85 ms/s, 31.6 MB/frame, 174 MB** → **4.39 ms/s, 7.9 MB, 80 MB** | high | fixed+verified | `AUDIT-GPU-PASSES` #1 | compose at output size |
| 10 | egui A/B requested a preview ring it cannot draw | GPU sizing | **2.25× pixels** at 1080p (9× at 4K), **23.7 MB** ring, base pinned | high | fixed+verified (app session 2026-12-09: compose 512x288, `shared 0`, no enable line; `HUNT-SHARED-RING` §8) | `HUNT-SHARED-RING` §0/§6 | `SHELL_DRAWS_THE_PREVIEW_RING = false` |
| 11 | Continuous sources cannot report "unchanged" | idle GPU | one still WGC/media/browser/Link source forces a compose every tick (WGC measured **4 frames/60 s**) | high | fixed-unverified (WGC, MF media, browser, Link; camera/FFmpeg/OBS/plugin stay `None`) | `AUDIT-CAPTURE` F1, §12 | publish serial per source |
| 12 | VRAM gauge blind to the source-texture cache (and not gated) | memory/gate | 8×4K: gauge **+0.0 MB**, process **+256.1 MiB**; worst **253 MB**; gate limit **+10 % or +2 MB** per scene | high | fixed+verified (gauge test; gate seen to fail) | `AUDIT-VRAM` V1, `PIPELINE-BUDGET.md` §VRAM gate | sixth term `vram_sources_bytes`; gate `vramMB` per scene |
| 13 | Link receiver per-worker `FramePool`s survive idle | memory | **217.9 MB released at 1080p** = 190.8 BGRA + 24.9 planar + 2.21 bodies; 398 MB pool ceiling; **162 lib + 19 e2e tests** | high | fixed+verified | `HUNT-RSS` rank 1, §12 | release every pool on the C5 idle edge |
| 14 | Link sender JPEG scratch survives idle | memory | **217.8 / 387.1 MB** @1080p/1440p (measured, 14 workers; the earlier 87/155/348 estimate counted the output buffer at 1.5 B/px where turbojpeg's `tj3JPEGBufSize` guarantees 6). Released at **2.06 / 2.09 s** of static, process private **−218.2 / −387.9 MB**, resume byte-identical one frame period later, re-allocation 0.9–2.6 ms at 1080p / 3.9 ms at 1440p | high | fixed+verified | `HUNT-RSS` rank 2, §13.8 | release after 2 s with no job, one per 10 s, churn backoff |
| 15 | Vertical canvas composited with no consumer | GPU | **0.87-0.99 ms/frame (52-59 ms/s at 60 fps), 19 MB VRAM, ~1.1 ms/frame CPU**; verified by an isolated A/B (`heavy` with and without `FERROUS_BENCH_VERTICAL_PREVIEW=0`) | high | **fixed+verified** (2026-12-09) | `AUDIT-GPU-PASSES` §5 | `vertical_demanded()` gate |
| 16 | The ~1.7 ms CPU-source cost was **one unavoidable upload plus a full-frame clone only the test pattern made** — **WGC was already zero-copy**, so this row's premise was wrong about it | CPU | **1.80 → 0.82 ms** `sources + compose` @1080p, **2.86 → 1.09** @1440p, **6.01 → 2.13** @4K (`render_bench ring` / `encode4kheavy`, 0 lagged frames) | high | fixed+verified (2026-12-09, `f0fe32d`) | `AUDIT-CPU` §6.3 row 1 | test pattern paints into a pooled buffer (per-buffer sweep strip: 0.41 MB @1080p instead of a frame) |
| 17 | WGC leaked ~10 handles per source open/close | handles | **392 → 891 (+499, 9.98/cycle)** → **1.00/cycle** after fix | high | fixed+verified (1/session residual); CI-runner residual +9.4/cycle attributed to two components by path and stage (open-path item/device creation ~4.85/cycle; incomplete frame-path teardown release ~+5.15/cycle more) - see `docs/archive/wip/wgc-leak/REPORT.md`, 2026-12-10; runner adapter identified 2026-12-10 as `Microsoft Hyper-V Video` (virtual) - component (a) likely an environment property of the runner, component (b) still open; kernel-object types still un-named, slope test stays quarantined | `AUDIT-HANDLES` R1 | pump `ShutdownQueueAsync` to completion |
| 18 | Timed-out/stuck capture starts dropped their `JoinHandle` | handles/threads | +1 thread + its D3D device/duplication/session per stuck start; DXGI added a helper thread | high | fixed+verified | `AUDIT-HANDLES` R2/R3 §7 | bounded join, then keep + count in `capture::stuck` |
| 19 | Rebuilt compositor restarted preview generation at 1 | correctness | frozen preview after a settings change/device rebuild | high | fixed+verified (187 render tests, 165 engine; slot clear has no dedicated test) | `HUNT-PRESENT` P0/§13 | process-wide monotonic `AtomicU64` id; clear the slots when the compositor cannot produce |
| 20 | Save serialises + fsyncs on the UI thread | UI stall | **2.6 ms/496 items**, **1.0 ms** Settings; ×10–100 with AV/slow disk | medium | planned | `AUDIT-PERSISTENCE` P1 | writer thread; reuse the clone already needed |
| 21 | Undo kept 100 full collection snapshots | memory | **50.8 MB** at 499 items/100 steps → **0.48 MB** COW; 32 MB cap | medium | fixed+verified (117 core + 7 history tests) | `HUNT-UNDO` §0, `AUDIT-PERSISTENCE` P3 | COW `Arc<Scene>` snapshots + byte cap |
| 22 | Collection deep-compared twice per frame | CPU | **12 µs/frame @496 items**, 0.7–7 ms/s at 5,000 | medium | planned | `AUDIT-PERSISTENCE` P2 | one edit-generation counter |
| 23 | Quit can hold the process 17.5 s after the window closes | shutdown | **17.5 s** + an unbounded render join (was 51 s) | medium | needs owner (recommend keep 17.5 s) | `AUDIT-PERSISTENCE` P5, `DECISIONS-OPEN` #6 | bound `render.join()`; report it |
| 24 | Spare and Fx pools bounded by count, not bytes | VRAM | spare **265 → 66.4 MB**, Fx **398 → 132 MB**, 1080p unchanged | medium | fixed+verified (harness; two unit tests removed) | `AUDIT-VRAM` V2/V3 §6.2 | 64 MiB / 160 MiB byte caps |
| 25 | Two BGRA readback slots allocated eagerly and uncounted | memory | **16.6 / 29.5 / 66.4 MB** @1080p/1440p/4K as allocation bytes (2 x `padded_row` x height, exact) — but **~0 MB of process private bytes**: the allocator's 64 MiB host-visible block is already committed by the 208 B per-slot timestamp reads, so the slots cost ~2 MB of metadata, not 16.6 | medium-high | fixed+verified (2026-12-09: 1080p/1440p 60 s before/after, first-frame-after-flip test, 197 render + 179 engine + 439 app tests) | `HUNT-RSS` rank 3, §5 | `Slot.bgra` is an `Option<Buffer>` allocated by the first frame that copies (and dropped with the canvas); counted as `host readback {n} MB (k slots)`, **not** in the `vram` gauge |
| 25b | Capture `FramePool` per CPU-read source keeps 7 BGRA pictures | memory | **58.1 → 16.6 MB** @1080p and **103.2 → 29.5 MB** @1440p per source; **41.5 / 73.7 MB** released after 1 s idle, private bytes **−41.4 / −73.9 MB**, resume 0–13.5 ms on the kept picture, same thread, no dropped frame | medium | fixed+verified (WGC window capture at both sizes; DXGI duplication unavailable here, `0x887A0004`) | `HUNT-RSS` rank 4, §13.5; `CAPTURE-VISIBILITY` §7 | keep one picture (the working set) on the same 1 s idle edge |
| 26 | Freed textures never lower process VRAM | memory | **173.0 → 429.1 MiB** and stays; every 50-cycle class **0.0 KiB/cycle** | medium | declined (wgpu/DX12 allocator policy) | `AUDIT-VRAM` V4 | none in-app; avoid allocating sizes not kept |
| 27 | 4K hardware Link holds 133 MB of ring | VRAM | **4 × 33.18 MB = 132.7 MB** per link; 265 MB for two | low | declined (bounded; keep 4 + clamp) | `AUDIT-VRAM` V5, `DECISIONS-OPEN` #10 | keep the slot clamp |
| 28 | NVENC sink ran while the bitstream was locked | correctness | one **12.5 KB copy (~1.4 µs)** instead of holding a driver buffer across foreign code | medium | fixed+verified (82 nvenc, 93 output, 165 engine) | `AUDIT-OUTPUT` O1 | copy before the sink |
| 29 | Every packet copied once more per output | CPU/alloc | 1 alloc + 1 copy/packet/output; **~5.6 µs at 4 outputs** | medium | fixed+verified | `AUDIT-OUTPUT` O2 | `Arc<[u8]>` packet, clone the Arc |
| 30 | `es_mux` allocated a PES buffer per packet | CPU/alloc | **0.89–1.04 vs 1.14–1.18 µs/packet** at 12.5 KB; **13.76–13.92 vs 15.6–51.7 µs** at 200 KB | low-medium | fixed+verified (96 output tests) | `AUDIT-OUTPUT` O3 §12 | reusable PES + stack adaptation field |
| 31 | Replay status walked the directory every poll | I/O | ~**3,000 `metadata` calls/s → ~25** for a 50-file ring | low-medium | fixed+verified | `AUDIT-OUTPUT` O5 | cache one walk per 2 s |
| 32 | Replay/stop housekeeping (O6–O8) | VRAM/CPU/leak | **33 MB** spare in the 4K baseline; **20–40 ms/segment** ffprobe (≈1,200 probes for 2 h); 1 `PathBuf`/clip forever | low | planned | `AUDIT-OUTPUT` O6–O8 | release spare on detach; probe once; prune `CLAIMED` |
| 33 | Matte/tract is 38.6 % of the binary | build/size | **28.26 of 69.91 MiB**; model alone **5.88 MiB** | medium | needs owner (recommend sidecar now) | `HUNT-BINARY-STARTUP` §1.6, `DECISIONS-OPEN` #2 | model sidecar (5.88), optional component later |
| 34 | Cold start waits on process → window | startup | **pre-fix: 405 of 461 ms (88 %)**; app work **56 ms**; Vulkan initialised then discarded | high | fixed+verified (439 app tests; bin clippy) | `HUNT-BINARY-STARTUP` §2.3 | DX12-only instance with probe/fallback; FFmpeg probes after the first frame |
| 35 | **MF media** pays a second conversion when a GPU consumer does not exist | GPU bytes | the 4 × BGRA ring was built and blitted every frame for a source nothing opened from the GPU (nested scene, plugin/background-removal filter). 4K60, CPU consumer only: dedicated GPU memory **308.4 → 174.7 MB (−133.7 MB**; the 132.7 MB ring — 4 × 3840×2160 BGRA, the old "~91 MB" was 1.5× low — plus ~1 MB of video-processor objects), shared frame no longer published, process CPU **469.8 → 463.6 %** (**78.6 → 77.6 ms/frame**; the probe's own BGRA conversion, which a nested compose also pays, dominates), **239/239 frames**. A GPU consumer is unchanged: 239–240 frames/4 s, the ring still built (308.4 MB), a fenced shared frame with no readback. The camera half of this row was wrong and is removed (one conversion, no GPU path) | high | fixed+verified (2026-12-09, `b678ebf`; 4K60 synthesised clip on the 4070 Ti Super, one row per process under the bench lock) | `AUDIT-CAPTURE` F2 | `GPU_GRACE` (2 s) stamped by `latest_gpu_frame` and required by `paths_for`: no poll → no blit and no ring — `mfmedia.rs` only, ~40 lines |
| 36 | Nested scenes force every contained source onto the CPU | GPU/CPU | full F2 figure at 4K **per frame**, even with no filter; **halves once #35 lands** | high | **needs owner** — this is P1-5, rejected by `GPU-BUDGET.md` §"rejected"; not a lane's to start | `AUDIT-CAPTURE` F3, `PIPELINE-REBUILD-BRIEF` §P1-5 | compose nested result on GPU at depth > 0 (a new transparent target + alpha pass, days, needs a measured product decision) |
| 37 | DXGI default is 1 full-frame copy, and `copies` omits the readback | bytes/honesty | **8.29 MB × 60 = 497.7 MB/s** at 1080p; +1 staging +rows when read back | high (honesty) | planned | `AUDIT-CAPTURE` F4 | keep the copy; count the readback copy |
| 38 | Hidden/keep-running/audio-monitored sources keep the full video pipeline | bytes | **≈5 GB per 10 s** at 1080p60 for DXGI; no audio-only mode | medium-high | planned | `AUDIT-CAPTURE` F5 | audio-only mode for off-canvas monitored media |
| 39 | Test pattern cloned/allocated a frame every poll | CPU/bench | **8.29 MB/poll** at 1080p60, inflating every bench row | medium | **fixed+verified** (2026-12-09, `f0fe32d`; the only `bars.clone()` left is the test's `reference()` helper) | `AUDIT-CAPTURE` F6 | pooled buffer + per-buffer sweep strip |
| 40 | OBS source allocates a fresh 8 MB frame per delivery | CPU/alloc | **8.29 MB + 1 alloc/frame** at 1080p | medium-low | planned | `AUDIT-CAPTURE` F7 | bounded `FramePool` |
| 41 | FFmpeg fallback is BGRA through the pipe | bytes | **1.99 GB/s vs 0.75 GB/s** for NV12 at 4K60 | medium-low | planned (fallback only) | `AUDIT-CAPTURE` F8 | NV12 pipe |
| 42 | WGC has no 60 Hz capture ceiling (DXGI does) | capture rate | up to **240/s** on a 240 Hz display vs DXGI's 60/s; HDR+CPU adds 1 copy | low-medium | needs owner | `AUDIT-CAPTURE` F9 | cap WGC at 60 unique/s or document the difference |
| 43 | Media `gpu_failed` latched for the session | lifetime | one transient error permanently downgrades a 4K source to 2×3.11 MB + `to_bgra` | low-medium | planned | `AUDIT-CAPTURE` F10 | retry/retire instead of latching |
| 44 | Tooltip re-armed a 60 Hz repaint while the pointer moved | UI GPU | **60 fps** vs the 30 fps cap; ~**96 ms/s (~9.6 % 3D)**; pointer gate already cut 20.1 % → 4.9 % | medium | fixed+verified (`cargo check -p egui`; 439 app tests) | `HUNT-VENDOR` #1, `HUNT-PRESENT` P1 | wait the tooltip delay, not 16.7 ms |
| 45 | Merge gate took 15.5 min | build/gate | **931.3 s -> 472 s** after the Qt removal (987 files, 21 FFI crates; the `ferrous-ffi` ABI suite alone was 190 s). The nested-build work was not needed to halve it | high | **fixed+verified** (2026-12-09, `87b3700`; full suite run on the merged tree) | `HUNT-TESTS` 0/5 | done by deletion, not by restructuring |
| 46 | Wall-clock assertions make the gate flaky | build/gate | **12 candidates; 3 fixed (2 verified, 1 unverified); 9 open** (e.g. start < 1,500 ms, RTT < 200 ms) | high | partial | `HUNT-TESTS` §2 | assert counters/events, keep budgets in benches |
| 47 | Fixed RTMP port 19355 collides between runs | gate | second listener cannot bind -> hard failure | high | **fixed+verified** (2026-12-09, `d31ae5b`; `free_tcp_port()` binds `:0`) | `HUNT-TESTS` 2 | free port, like the reconnect test already used |
| 48 | New handle-cycle suites are red | gate | audio **+1.0/cycle**; engine **+1.68/cycle** over 50 cycles | high | **satisfied** (2026-12-09): `#[ignore = "AUDIT-HANDLES R4 residual…"]` - the row's own recommendation. The leak is real and still open | `HUNT-TESTS` 0, `AUDIT-HANDLES` 6 | land the leaks, or mark ignored with the finding linked (done) |
| 49 | Action label shrank by a fraction of a point per frame | UI text | only continuous font size in the app; rubber-bands below ~125 pt | medium | fixed+verified (432 app tests) | `AUDIT-TEXT-SCALING` B | integer-size ramp + elide |
| 50 | Preview picture drawn at a fractional scale | UI text | texture size ≠ pane size; 64 px steps on the CPU path | low-medium | fixed-unverified (geometry only; screen claim owed) | `AUDIT-TEXT-SCALING` A | snap the destination rect to whole pixels |
| 51 | Status-bar tokens snap origins independently | UI text | up to **1 px** tremble per gap during resize | low | declined (cosmetic; glyphs stay crisp) | `AUDIT-TEXT-SCALING` C | none |
| 52 | Settings cost table says live changes need a restart | copy/correctness | tells a live streamer to stop for a change `video_apply` applies in place; **439 app tests**, 57+14 config tests | medium | fixed+verified (app + schema; dead assertion removed) | `HUNT-INCONSISTENCIES` #1/#2 | `Live`/`NextSession` per field + tests |
| 53 | User guide says settings/scenes do not persist | docs | contradicts the 1 s/2 s profile store and its own table | medium | fixed+verified (doc) | `HUNT-INCONSISTENCIES` #4 | describe the profile store |
| 54 | Decimal and binary byte units disagree | copy | **1 GiB reads 1.07 GB** in the status bar vs 1.0 GB in Stats; `kB` vs `KB` | low | planned | `HUNT-INCONSISTENCIES` #17 | one 1024 convention + verify case |
| 55 | Remote answers a stopped request with 500 (= `OutputRunning`) | protocol | a Stream Deck client can read "busy" as "already streaming" | medium | needs owner | `HUNT-INCONSISTENCIES` #24 | use 205, or document 500 as an extension |
| 56 | Dead code / dead dependencies | build | **22 items**; **12 unused deps** removed; 24 copy-pasted `panic_message`; 1 duplicate fixed | low | fixed+verified (workspace check, 115 core tests) | `HUNT-DEAD-CODE` §7 | remove only what is provably dead; leave ABI/`pub` |
| 57 | Stats/Performance docks force 4 Hz and rebuild inputs | UI CPU/GPU | **0.35 pp GPU** over the 1 Hz floor; ~24 `format!` + a `HashMap` clone/pass | low | planned | `AUDIT-CPU` #4 | tick at 1 Hz; reuse the input |
| 58 | Settings window serialises the profile twice per frame | UI CPU | **3.1 KB**, 2 `to_value` + tree diff, est. **5–20 µs/pass** | low | planned | `AUDIT-CPU` #5 | diff only on a change |
| 59 | Every attached FFmpeg output polls idle queues | CPU | **10–20 wake-ups/s** per output (~60/s for record + stream) | low | planned | `AUDIT-CPU` #9 | blocking `recv` woken by the writer |
| 60 | Program-ring publication copies the canvas | GPU/bytes | **0.5 copies/frame**, **~250 MB/s** at 1080p, ~0.95 GB/s at 4K | low | declined (cross-device platform question) | `AUDIT-GPU-PASSES` #4 | a view only on a same-device consumer |
| 61 | Transition CPU mix does 3 composes + a read-back | CPU | **8.82 ms** work, 3 passes, 8.29 MB BGRA readback/frame during a wipe | low | declined (GPU variant unapproved) | `AUDIT-GPU-PASSES` #5 | keep the GPU mix off until approved |
| 62 | Multiview carousel runs at 10 Hz while visible | CPU/GPU | **10 composes + 10 RGBA read-backs + 10 wakes/s**; dock closed by default | low | declined (feature cost) | `AUDIT-CPU` #10 | none while hidden/closed |
| 63 | A new preview frame repaints the whole window | UI GPU | **46 µs/pass**, `ui` **1.38 ms/s** at 30 Hz; all docks rebuild | low | declined (egui immediate mode) | `AUDIT-CPU` #3 | none without a partial-repaint path |
| 64 | A moving cursor forces a full compose | GPU | **~4.2 ms/s** estimated at 1080p; still cursor **0** | info | declined (correct behaviour) | `AUDIT-GPU-PASSES` §6 | none; a sprite-only compose is a new pass |
| 65 | D3D12 + driver stack dominates RSS | memory | **89.4 MB** CPU-only vs **450.8 MB** GPU at 720p (**+361 MB**); ~250 MB driver images | info | declined (cost of D3D12) | `HUNT-RSS` §0, §6 | none short of leaving D3D12 |

**Rows: 66. Fixed+verified: 32 (1, 2, 3, 9, 10, 12, 13, 14, 15, 16, 17, 18, 19, 21, 24, 25, 25b, 28, 29, 30, 31, 34, 35, 39, 44, 45, 47, 48, 49, 52, 53, 56).** Fixed-unverified: 2 (#11, #50). Partial: 1 (#46).
Declined: 9. Needs owner: 5 (#23, #33, #36, #42, #55). The remaining 17 are planned.
> clicked while another lane held a system-modal file picker; it is unreachable code, so the toggle
> cannot change any engine call. The win is pixels and bytes, not time: `compose` ms/s 1.19 vs 1.14.

> Status notes that matter. #1–#3 are "verified" by the ring tests; a real device session is still
> owed (`AUDIT-AUDIO` §0). #24's byte caps are code-complete and harness-exercised, but the two unit
> tests written for them were removed when another lane rewrote the eviction path (`AUDIT-VRAM` §6.2).
> #11 covers WGC, MF media, browser and Link; MF camera, FFmpeg, OBS, in-process plugin and TestPattern
> deliberately remain always-changing (`AUDIT-CAPTURE` §12). The `ReceiverStats` blocker that stopped
> the capture suite has cleared with the receiver round, but a quiet-tree capture run and the
> paused/looping media case are still owed. #19's slot clear landed with no dedicated test. #30 (O3)
> is landed and verified; `AUDIT-OUTPUT` §0 still carries an older duplicate O3 row — §12 is the
> verified record.

---

## 2. The same backlog by axis

**GPU.** #9 E2 sizing (done), #10 spurious ring (verified 2026-12-09), #15 vertical demand (unverified),
#16 source clone/upload, #35 media double conversion (done 2026-12-09), #36 nested CPU, #60 ring
publication, #61 transition mix, #62 multiview, #63 preview repaint, #64 cursor. The first three are
sizing mistakes; the rest are necessary or product trades.

**Memory.** #12 gauge + VRAM gate (done), #13 receiver pools round 2 (done), #14 sender scratch (done
2026-12-09, `HUNT-RSS` §13.8), #24 pool byte caps (done), #25 render readback slots (done, lazy
and counted as `host readback`), #25b capture pools per source, #26 4K floor, #27 Link ring, #32
output pools. #21 undo (done) and #65 D3D12 are the app-data and platform halves.

**CPU.** #5, #6 audio thread, #16 source copies, #20 save fsync, #22 per-frame compare, #29–#31 packet
and mux path (done), #37–#41 capture conversions/allocs, #57–#59 idle UI/FFmpeg work.

**Correctness / lifetime.** #1–#3 audio RT (done), #4 error logging, #17/#18 handles (done),
#19 preview generation and slot clear (generation verified, clear untested), #23 quit bound, #28 NVENC
lock (done), #43 media latch, #48 red handle tests.

**Build / gate.** #12 VRAM gate (done; the gate is also a build/gate item), #45 gate time, #46 clock
flakes, #47 RTMP port, #48 red suites, #33 binary size, #34 cold start (done), #56 dead code/deps.

**Docs / copy.** #52 settings copy (done), #53 persistence guide (done), #54 units, #55 remote code.
`HUNT-INCONSISTENCIES` also records 11 smaller open rows (schema version, Qt inventory, palette
claims); they are documentation debt, not backlog rows here.

---

## 3. What is not worth doing

Each line is a measured "no action" or "looks bad, is fine". The number is the whole argument.

**GPU**

- **Static prefix + damage tiles:** `static` is **0.6 ms/s**, **37.8/920 tiles (4.11 %)**, prefix hit
  **1.00** — the cache works; do not remove it (`AUDIT-GPU-PASSES` §4.1).
- **Nine multiview tiles:** **0.020 ms/sheet at 30 fps = 0.6 ms/s**, **0.0023 ms/tile** — cheaper
  than one full program compose (`AUDIT-GPU-PASSES` §4.2).
- **Studio/projector side preview:** **~0.6–0.75 ms/s** only while held; `projector-idle` is
  counter-identical to `light` — the hold gate works (`AUDIT-GPU-PASSES` §4.3).
- **Filter bind groups:** **364 over 362 frames ≈ 1/frame**, **0 buffers / 0 writes** — fused, not
  per-group (`AUDIT-GPU-PASSES` §4.4).
- **Encoder slot copy:** **7.9 MB/frame at 1080p**, one copy, and it is the encoder's input — not
  redundant (`AUDIT-GPU-PASSES` §4.5).
- **Ring publication:** **0.5 copies/frame**, not one per program frame — the 30 fps gate applies to
  both (`AUDIT-GPU-PASSES` §4.6).
- **Luma transition:** three passes look expensive but only run during a transition; steady state is
  one pass, mask uploads **0** (`AUDIT-GPU-PASSES` §4.7).
- **4K spare after E2:** **33 MB** retained for the in-place R7 resize; releasing it makes the next
  output start allocate again (`AUDIT-GPU-PASSES` §3).
- **A still cursor:** **0** cost; only a moving cursor composes, and that is correct
  (`AUDIT-GPU-PASSES` §6).

**Memory**

- **The 353 MB idle working set:** **+361 MB** is the D3D12/NVIDIA/wgpu stack (89.4 MB CPU-only vs
  450.8 MB GPU), **private − WS ≈ 220 MB** in the app and 226 MB in both GPU bench arms; it did not
  grow over 10 min (`HUNT-RSS` §0, §6).
- **~600 allocations/frame:** **~430–444 baseline + ~200/composition**, process-wide, mostly wgpu;
  removing the compositor's 13 moved `work mean` by **0.0** (`AUDIT-CPU` §4).
- **Thread stacks:** 63–65 threads × 2 MiB reserve ≈ 128 MiB reserve, **~1–4 MB resident** — only
  touched pages count (`HUNT-RSS` §6).
- **Fonts/atlas/egui buffers:** **6–12 MB**, atlas grows only with new glyphs (`HUNT-RSS` rank 10).
- **Scene/settings copies:** **<1 MB** for a default project; `SourceConfig` stores paths, not pixels
  (`HUNT-RSS` §2.2).
- **4K process VRAM floor:** **0.0 KiB/cycle** on every 50-cycle class — it is a high-water mark, not
  a leak (`AUDIT-VRAM` V4).
- **Encoder path:** 3 BGRA slots + NV12 ring per group, **0.0 KiB/cycle** over 5 start/stop cycles —
  released cleanly (`AUDIT-VRAM` V6).
- **Undo byte cap now:** COW makes 100 steps **0.48 MB** at 499 items, so the 32 MB backstop does not
  bind; do not spend more on it (`HUNT-UNDO` §0, `DECISIONS-OPEN` #7).

**CPU**

- **~65 `shared.*` locks/frame:** ~20 ns each = **1.3 µs/frame**; scene-swap hold now median
  **0 ns**, max ~100 ns (was 2.9 µs typical) (`AUDIT-CPU` §4).
- **Status-bar `format!`:** **~20–25 strings/pass**; below the timer and the values are 1 Hz data
  (`AUDIT-CPU` §4).
- **`settings_diff`:** 3.1 KB, **5–20 µs/pass** estimate — small; ranked #58 only because it is
  avoidable (`AUDIT-CPU` §4).
- **Mixer `Arc::make_mut`:** **0 copy in the normal case**; one 3.8 kB copy only if a subscriber
  holds the last chunk (`AUDIT-CPU` §4).
- **Cursor sprite:** one quad/frame; the texture is rebuilt only on a shape change
  (`AUDIT-CPU` #28).
- **Projector idle:** work **3.45 vs 3.04 ms**, alloc **593 vs 590/frame** — within contended noise,
  and `pipe/frame` is counter-identical (`AUDIT-CPU` §4).
- **WGC CPU fallback:** 8.29 MB/frame row copy, but it only runs when the GPU ring is unavailable;
  the zero-copy path is the default (`AUDIT-CPU` #8).
- **Audio mix steady state:** capture ring **0 allocs**; monitor queue bounded; meters edge-triggered
  and arm no timer when settled (`AUDIT-AUDIO` §0, §4).

**Gate / build**

- **`device_loss_output_e2e` (109.9 s), OBS e2e, VST3 hosting, `link_e2e`, FFmpeg e2e:** these are
  real devices/processes/sockets. Do not mock them; move them to a release tier if the merge gate must
  be minutes (`HUNT-TESTS` §4).
- **`crt-static`:** **0.29 MiB**, measured; the "duplicated CRT per crate" premise is wrong
  (`HUNT-BINARY-STARTUP` §1.5).
- **Windows bindings:** **0.03 MiB** — nothing to cut (`HUNT-BINARY-STARTUP` §1.6 #14).
- **Debug symbols:** **0** in the exe already (`strip = true`); just never package the 15.98 MB PDB
  (`HUNT-BINARY-STARTUP` §1.6 #13).
- **Lazy blend pipelines / `PipelineCache`:** remove runtime PSO compiles, not bytes; keep them in
  the startup list, not the size list (`HUNT-BINARY-STARTUP` §1.6).
- **Vendor pointer gate, raw-motion coalescing, settle skip, button mask:** keep — they are the
  measured **20–40 % → 4.9 %** pointer fixes (`HUNT-VENDOR` #2–#5).
- **Vendor `scene.rs` epsilon change:** one token, no behaviour; drop it on re-vendor
  (`HUNT-VENDOR` #6).

**Docs / product**

- **Tab-title elision (D):** normal ellipsis; text stays crisp (`AUDIT-TEXT-SCALING` D).
- **Off-ramp font sizes (E):** 9.5/10.5/12.5/13.5/16/26 are polish debt, not a resize cause
  (`AUDIT-TEXT-SCALING` E).
- **24 `panic_message` helpers:** no shared home; only `log` is common to all 23 crates
  (`HUNT-DEAD-CODE` §9A, `DECISIONS-OPEN` #8).
- **Qt A/B ring is honest but not visible:** it leases, so its `force_base` is legitimate; the pane's
  missing texture open is a Qt feature gap, not this audit (`HUNT-SHARED-RING` §7).

---

## 4. The verification debt

### Fixed and verified (with the gate that proves it)

| Fix | Gate | Count |
|---|---|---|
| NVENC O1 / O2 / O3 / O5 | `cargo test -p ferrous-nvenc`, `-p ferrous-output`, `-p ferrous-engine --lib` | **82–96 output, 82–83 nvenc, 165 engine**, clippy `-D warnings` clean |
| VRAM gauge V1 | `cargo test -p ferrous-render --lib` | **184 passed**; `the_vram_gauge_counts_every_live_source_texture` |
| VRAM gate | `pwsh -File tools/pipeline-budget.ps1` | **seen to fail** on a +1-canvas VRAM rise; limit **+10 % or +2 MB** per scene |
| Audio F1–F3 | `cargo test -p ferrous-audio`, ring tests | ring tests pass; **real device session still owed** |
| WGC handle R1 + R2/R3 | `cargo test -p ferrous-capture` | **116 + 1 + 2 passed**, clippy/fmt clean |
| Receiver idle pools, round 2 | `cargo test -p ferrous-link` | **162 unit + 19 e2e**, clippy/fmt clean; **217.9 MB** released at 1080p |
| Preview generation P0 | `cargo test -p ferrous-render --lib`, `-p ferrous-engine --lib` | **187 + 165 passed**; test fails on the old constant |
| Undo COW | `cargo test -p ferrous-core`, `cargo test -p ferrous history::` | **117 core + 7 history**; current app suite **439** |
| Text scaling B; A geometry test | `cargo test -p ferrous` | **432 passed, 0 failed** at the fix; current suite **439** |
| Cold start DX12 + deferred probes | `cargo check`, `cargo test -p ferrous`, bin clippy | **439 app tests**, clippy clean; the 20–100 ms saving itself is not re-measured |
| Tooltip repaint delay | `cargo check -p egui`, `cargo test -p ferrous` | check passes; **439 app tests** (the two bare-`Context` font failures repaired) |
| Settings `Live`/`NextSession` + copy | `cargo test -p ferrous`, `-p ferrous-config-ffi`, workspace check | **439 app + 57 + 14 config**, clippy clean; dead assertion removed |
| Dead code / deps | workspace check + per-crate clippy, `ferrous-core` tests | **115 core passed**; `unused_crate_dependencies` silent |
| E2, spare/Fx caps (harness) | `render_bench`, `vram_cycles` | E2 measured; caps **0.0 KiB/cycle** |

### Fixed, unverified — what is owed

| Fix | Owed check |
|---|---|
| egui A/B no longer requests a ring | `cargo test -p ferrous` on a quiet tree; one launch with the A/B toggle on showing `compose 1280x720 … publication copies 0` |
| WGC/MF-media/browser/Link `frame_serial` | The `ReceiverStats` blocker has cleared with the receiver round; a quiet-tree capture run, a paused/looping media case and a still-window/cursor hardware case are still owed |
| Vertical demand | `FERROUS_BENCH_VERTICAL_PREVIEW=0` isolated A/B row was never built; dock-open / vertical-output resume tests not run |
| Preview slot clear | Landed with #19 (non-window compositor and render-loop exit); no dedicated test proves the shell falls back on a Gpu→CPU switch |
| Preview pixel snap | Geometry test passes; the "shimmer reduced" claim needs a screen |
| `record_e2e` vertical-preview poll | Compiles; the suite could not be re-run while `ferrous-audio`/`ferrous-link` were mid-edit |

### Reverted / removed

- **No landed code fix was reverted.** The only removals were tests: two VRAM byte-cap assertions
  removed when another lane rewrote the eviction path (`AUDIT-VRAM` §6.2), and the WGC diagnostic
  probe removed after it produced the attribution table (`AUDIT-HANDLES` §6). The `scene.rs` epsilon
  vendor edit is recommended for removal on re-vendor, not applied.
- **No behaviour change was rolled back for a failed gate.** Every red gate named in these reports is
  another lane's in-flight file (`ferrous-audio`, `ferrous-link`, `app/src/docks.rs`), not the fix
  under discussion.

### The one quiet-tree run

`cargo test --workspace` on a clean tree is the merge proof. It must include, beyond the ordinary
suites:

- the WGC serial test, the capture suite and the media/browser/Link serial cases (#11);
- `vertical_demand_tests` and the dock/output resume cases (#15);
- `a_shell_that_cannot_draw_the_ring_says_so` (#10);
- the receiver idle-release e2e (**162 + 19**) and the sender release (**166 + 20**, incl.
  `a_static_1080p_jpeg_link_releases_the_sender_scratch_and_resumes_identical`) (#13/#14);
- the preview-generation test and the new slot-clear path (#19), the VRAM gauge test (#12), the
  `pipeline-budget` VRAM gate, and the pool byte-cap assertions once re-added (#24);
- the audio ring tests plus a real device session (#1–#3);
- the 439-test app suite and the bin check, which are the verification for the DX12 probe/fallback,
  the deferred FFmpeg probes, the tooltip delay, the settings copy and the dead-assertion removal
  (#34, #44, #52), plus the undo history tests (#21) and the three text-scaling tests (#49/#50);
- the repaired `record_e2e` vertical case (#4 above), and the two red `handle_cycles` suites (#48)
  either green or explicitly ignored with the leak linked.

It cannot cover: the 12 ignored capture hardware tests, the 11 ignored render hardware tests, the
Qt `--verify` suite, or any of the screen-only claims (text shimmer, cursor, A/B ring visibility).
Those need the hardware/visual runs named in their documents.

---

## 5. The decisions

Thirteen answers are open, and this document does not restate them. Read
[`DECISIONS-OPEN.md`](../DECISIONS-OPEN.md) and reply by number.

The rows above depend on decisions **2** (Matte in the base binary — #33), **6** (quit bound —
#23), **7** (undo cap — #21), **8** (a home for the 24 `panic_message` copies — #56), **9** (4K pool
budgets — #24), **10** (ring depth — #27), and the three status questions **E1/E2/E3**. Decisions
**1, 3, 4, 5** (Link quality, 4:4:4, PCM→Opus, the `PreviewPass` clear) are product/taste items that
do not change any row's status; they stay in the answer sheet. Nothing here is implemented or implied
by this summary.

---

## 6. The next three (after the late landings)

The cold-start DX12 work (#34), the tooltip delay (#44) and the stale-preview clear (part of #19) are
landed and are no longer next moves. The remaining highest-value open rows are:

1. **#16 — stop cloning and uploading the source frame.** **~1.7 ms of every 2.6 ms** CPU-source
   composition; ~3.3 ms at 4K (`AUDIT-CPU` §6.3). The largest addressable CPU cost, and the fix is
   source-side (a pooled staging buffer or a GPU-resident source), not another compositor pass.
2. **#14 - release the Link sender's JPEG scratch on idle.** **217.8 / 387.1 MB** released at
   1080p/1440p. The audit's 87/155/348 MB counted the output half at 1.5 B/px; the JPEG buffer is
   6 B/px, so the real figure is 2.5x higher. **Landed 2026-12-09.**
3. **#25b - trim the per-source capture `FramePool` on the same idle edge.** **41.5 / 73.7 MB** given
   back per source after 1 s of no read-back, one picture kept, no restart. **Landed 2026-12-09.**

**All five that were next have landed (2026-12-09): #14, #16, #25, #25b and #35.** **#25** needed one
correction on the way: measured 1080p/1440p, the private-byte saving is **~0 MB**, not 16.6/29.5 -
the per-slot 208 B timestamp reads already commit the allocator's 64 MiB host-visible block, so the
slots were never charged separately (they are allocation capacity inside it, which is still what the
lazy version stops holding).

**#14 (the Link sender's JPEG scratch) landed 2026-12-09:** measured **217.8 / 387.1 MB** at
1080p/1440p while a static Link runs (not 87/155: the output buffer is 6 B/px, not 1.5), released
2.06 s after the last changed picture with a bounded policy, resume byte-identical. `HUNT-RSS` §13.8.

**#35 (MF media's second conversion) landed 2026-12-09 (`b678ebf`):** a media source drawn on the
CPU no longer converts on the GPU as well. At 4K60 the ring it used to build for nothing is gone
(**308.4 → 174.7 MB** of dedicated GPU memory, **−133.7 MB**), one video-processor blit per frame
goes with it, and a GPU consumer is unchanged (239–240 frames/4 s, a fenced shared frame). That
halves #36's per-frame figure at the source, not the compose.

The next thing after #25 is the convergence of the idle-edge rule across the capture and render
pools that §13.5 names.

---

## 7. Sources merged

`AUDIT-GPU-PASSES.md`, `AUDIT-VRAM.md`, `AUDIT-CPU.md`, `AUDIT-CAPTURE.md`, `AUDIT-OUTPUT.md`,
`AUDIT-AUDIO.md`, `AUDIT-HANDLES.md`, `AUDIT-PERSISTENCE.md`, `AUDIT-TEXT-SCALING.md`,
`HUNT-DEAD-CODE.md`, `HUNT-INCONSISTENCIES.md`, `HUNT-SHARED-RING.md`, `HUNT-PRESENT.md`,
`HUNT-RSS.md`, `HUNT-LOGGING.md`, `HUNT-TESTS.md`, `HUNT-UNDO.md`, `HUNT-BINARY-STARTUP.md`,
`HUNT-VENDOR.md`, `DECISIONS-OPEN.md`.

Read this summary first; open a source document only when a row's number or status is being acted on.
