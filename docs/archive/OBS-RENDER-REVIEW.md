# `perf/obs-render` — the behavioural read (`MERGE-PLAN.md` §5)

**Branch:** `perf/obs-render` @ `15d7601`, 60 commits, merge-base `405ebbdb` (an older lineage than
`ui/modern-shell`; history was rewritten, so `git cherry`/`-S` equivalence cannot judge it).
**Read on:** `opt/obs-render-review`, from `ui/modern-shell` @ `e6b386c` (2026-12-09).
**Method:** every group below was answered by reading *this* tree's code, not the branch's messages.
No merge. Four small ports, listed at the end.

## Verdict in one line

**Archive it.** The branch is a parallel solution to the same problems, and the rewritten tree has
already solved almost all of them — often further along and with tests. Four items were genuinely
missing and cheap; they are ported (below). Everything else is superseded, already present under a
different name, or obsolete.

## The 60 commits, grouped

| # | Group | Commits | Verdict |
|---|---|---|---|
| 1 | OBS/render pipeline (cull, filters, timings, preview, NV12 pass) | `28cade9` `d458938` `e641e49` `f76fad9` `686ab1f` `3abd27d` `7e55bee` `da2c36f` `d1a3e2a` `600adcc` `5ab7e05` `442ff85` | **superseded / already present**, one expensive gap (multi-geometry NV12) |
| 2 | NV12 by geometry | `442ff85` `d1a3e2a` `b0479be` `420f615` | **already present under a different name** (fabric `ConversionKey`); the multi-size output case is a **known, planned gap** |
| 3 | Encoder reconfiguration / sharing | `4fece7d` `90711bd` `a362048` `420f615` | sharing **already present**; reconfiguration **genuinely missing but expensive** |
| 4 | NVENC internals (repeats, B-frames, pool, AQ/tuning) | `2e1b261` `a362048` | **already present**, independently derived |
| 5 | Capture | `49919d0` `419e82f` `5e44d48` | text reload **ported**; probe timeout **ported**; browser PNG **contradicted by a deliberate choice** |
| 6 | Output / muxer | `0f19b2a` `15de495` `2d9daff` | **already present** |
| 7 | Link | `f72061a` `7425bdf` `76f2a43` `8aabf1a` `b78fe45` `6b7e6bc` | mostly **already present**; one micro-optimisation left |
| 8 | Audio | `369f7c2` `dfcc3b7` `a6a933e` `cbddbdb` `ff3574e` | **already present** in a different design, or obsolete |
| 9 | App / UI thread and lifecycle | `6e90ed0` `6410e66` `ed88b71` `7264e9b` `dfea09c` `47a1b0f` `8c0b2bd` | job object and the crash filter **ported**; the rest obsolete (Qt-era shell) or a new UI we may not add |
| 10 | Runtime plumbing | `039c823` `24a4143` | probe cache **present**; log rotation genuinely missing (not ported: see §10) |
| 11 | Docs / tests / release | `db8330f` `e9d0e86` `864d146` `52636a6` `fd8c857` `2aaa58a` `ef4db1b` `660da1a` `4262fc7` `aa9d3cb` `df02d01` `95c8b4d` `1090ac0` `d94990f` `15d7601` `77a2a4f` | docs **already ported**; the release bump is **obsolete**; the bench harnesses are **superseded** |

## 1–2. OBS/render and NV12 by geometry

| Branch commit | Today's tree | Where |
|---|---|---|
| `3abd27d` cull layers that cannot paint | same idea, landed as its own lane | `gpu.rs:13539` ("a provably opaque layer above covers all of them"), `render/lib.rs` cull tests |
| `f76fad9` + `5ab7e05` drop identity filters | present, CPU *and* GPU | `filters.rs:351` `is_identity`, `filters.rs:725` `plan.retain(...)`, `gpufx.rs:594` "identity steps are skipped entirely" |
| `e641e49` reuse filter bind groups, drop clears | present, a different mechanism | `gpufx.rs:169` — a bind group is identified by its textures/LUTs and cached |
| `da2c36f` GPU timings only while a stats dock is open | present | `24b8993`/`30818da`; `render/gpu.rs` `Stats` deltas |
| `686ab1f` timestamp queries opt-in, test pattern not re-cloned | present | timestamps on demand (above); test pattern paints into a pooled buffer (`f0fe32d`, `ferrous-capture/basic.rs`, measured 1.80 → 0.82 ms) |
| `d1a3e2a` scale NV12 on the GPU | present, with its own filter work | `gpu.rs:1243` `set_nv12_size`, `1261` `set_nv12_filter`, `Nv12Filter::resolved`; tests `nv12_matches_a_reference_conversion`, `nv12_bicubic_matches_a_reference_conversion` |
| `7e55bee` + `600adcc` auxiliary preview pass with a crop | **superseded**: the preview is composed at the pane and downscaled on the GPU instead | `preview_compose_width` (2× the pane, `engine/lib.rs:784`), `gpu.rs:4257` "*the UI preview then needs no full-size BGRA and no CPU downscale*", `gpu.rs:8747` `preview_rgba` kernel |
| `28cade9` vertical NV12 + previews must not drain the pipeline | present | `vertical_demanded` (`engine/lib.rs:315`); P1-1's "latent vertical-canvas pixel-less-frame stall" fix (`REBUILD-PROGRESS.md` P1-1 row) |
| `442ff85` pool NV12 conversions by output geometry | **already present under a different name**: the conversion ring is keyed by geometry | `ferrous-nvenc/fabric.rs:151` `ConversionKey { input, output, format, colour }`, `Conversions`/`Roster` |

**`d458938` (bound single-item nested scenes) is genuinely missing.** Today a nested scene is
composed at the full canvas through a child renderer (`render/lib.rs:2967` `Renderer::new(w, h,
false)` + `compose_transparent`), with no single-item shortcut. The branch measured 3.7–5.1× on a
single unrotated item at PSNR ≥ 53 dB. Not ported: it is a render-path change whose whole value is
a measured speedup, and this task does not run benchmarks (`GPU-BUDGET.md` requires the before/after
and a pixel-parity check first).

**Multi-geometry NV12 (the `420f615` engine half) is genuinely missing, expensive, and already
planned.** Today one NV12 pass writes one size per frame (`engine/lib.rs:797–859`): when two scaled
outputs disagree — the *record at canvas + stream at 1080p* case — the plan is `Off` and each scaled
output falls back to a BGRA read-back and a CPU conversion (`lib.rs:807–809`). The branch composed
once and converted once per distinct `(size, jfif)`. `docs/archive/TEXTURE-FIRST-FRAME.md:416` already names
this as the next step ("one conversion per output geometry, shared by all outputs with that
geometry"), and `:426–428` names the GPU version as P1-10 of the OBS rendering series. Cost: a
second/third
compositor NV12 pass per frame plus the engine's planner and parity tests (~400–800 lines), and
`GPU-BUDGET.md` classes an extra GPU pass as needs-proof. **Describe, do not build.**

## 3–4. Encoder sharing, reconfiguration, NVENC internals

| Branch commit | Today's tree | Where |
|---|---|---|
| `90711bd` share one encoder for exact-config consumers | **already present**, and further along | `ferrous-nvenc/share.rs` `ConfigHash`, `ConsumerHub`, `SessionRegistry`, `AttachOptions`/`OverflowPolicy`/`OwnedPacket` (Arc fan-out); the design doc was ported (`ENCODER-SHARING.md`, `99c4851`) |
| `2e1b261` repeat without copying, B-frame input bookkeeping | **already present** | `encoder.rs:28–53` "Static repeats: separate input and bitstream rings"; `plan_repeat` at `:941` re-submits the same input; the input is released only "after every submission using it was collected" |
| `a362048` P6/P7 multipass + tuning/AQ/look-ahead | **already present** | `encoder.rs:619` `set_enableAQ(1)`; `:625` multipass with "full resolution on the slowest presets (p6, p7)"; `lib.rs:141–162` `lookahead`/`multipass`/`DEFAULT_LOOKAHEAD`, `tuning_name()` at `encoder.rs:527` |
| `a362048` pool sizing `max(4, frameIntervalP·2·2) + lookahead` | **different formula, with a rationale and a floor** | `lib.rs:696` `input_pool_size_for = bframes + lookahead + 2`, `MIN_INPUT_POOL = 3` ("depth 2 has no recovery path"), `desired_depth` |
| `4fece7d` reconfigure in place + `420f615`'s engine half | **genuinely missing** | no `nvEncReconfigureEncoder` call outside the `sys.rs` binding; a live settings change still restarts the pipeline (`engine/lib.rs` `restart_refusal`, `Restart`) |

**Reconfiguration is the one real feature gap.** The branch's `GpuEncoder::reconfigure` updated
bitrate/RC/VBV/AQ/look-ahead/B-frame shrink on the live session (0.2 ms, 6–10 ms with look-ahead+B)
versus 37–42 ms for a session init, and returned `NeedsReinit` for structural changes. Today's
engine refuses or restarts instead. Porting it means: an `EncoderOptions`/`ReconfigurePlan` pair in
`ferrous-nvenc` (the branch's is ~1000 lines including split-encode negotiation and its tests), a
`reconfigure` path through `session.rs`/`share.rs` that keeps the consumer hub's `ConfigHash`
consistent, and an engine branch that tries it before `Restart` — plus a hardware test. Expensive,
and it buys a sub-frame pause on a settings change. **Not built; it is the only item worth an owner
decision.** Note the branch's own message calls this "the known gap" for shared-hub/multi-consumer
swaps, so even on the branch it was partial.

Split-encode negotiation and the encoder worker's `THREAD_PRIORITY_HIGHEST` are inside `4fece7d`
and depend on that same rework; today's `encoder.rs` has neither, and neither is worth a change on
its own.

## 5. Capture

| Branch commit | Today's tree | Verdict |
|---|---|---|
| `49919d0` text reloads off the render thread | `TextSource::latest_frame` ran `std::fs::read_to_string` on the render thread once a second (`text.rs`, reached from `item_frame_with` at `engine/lib.rs:11319`) | **genuinely missing → ported** |
| `49919d0` bounded frame pools + `take_uninit` | the pool has an idle trim (`ferrous-capture/pool.rs`, #25b) but no byte cap, and `take_uninit` does not exist in `ferrous-core/frame.rs` — the API the branch was patching went away | obsolete (and `24a4143`, which fixed its clippy complaint, with it) |
| `419e82f` bound media probes | `probe_media` ran `ffmpeg -i` with no network timeout | **genuinely missing → ported** |
| `419e82f` stop rewriting concat lists | today's list is already keyed by the input's hash (`ffsource.rs:118`), so one file maps to one path | not applicable |
| `5e44d48` browser frames PNG by default | today's default is **lossless WebP**, with a documented pixel-for-pixel comparison and PNG as the `FERROUS_BROWSER_PNG` opt-in (`browser.rs:1049–1066`) | **deliberate opposite choice** |

The browser one is worth flagging: the branch measured PNG decoding **1.6–3.3× faster** than WebP
(UI decode 7.91 → 2.59 ms) in *this* build, while today's comment says WebP is "about 5× smaller and
cheaper to decode". Both cannot be true for the same `image` build. This is a **measurement to run**,
not a port: time `decode` on the two formats with the shipped crate versions before changing the
default either way.

## 6. Output / muxer

| Branch commit | Today's tree | Where |
|---|---|---|
| `2d9daff` cut per-frame allocations from the converter | **already present** | `0fc88d8`, `ferrous-output/convert.rs` |
| `15de495` write MPEG-TS packets in place | **already present, independently derived** | `es_mux.rs:116–119` "the PES header is a stack array … the payload is not copied here", the 188-byte chunker reads two slices |
| `0f19b2a` bound live read-ahead, stalls, replay saves | **already present** | `6da994f` (a stalled disk cannot hide, a dead stream stops in 3 s), `es_mux`/`lib.rs` segment handling; today's limits are named constants rather than the branch's 32/256 packet queues |

## 7. Link

| Branch commit | Today's tree | Where |
|---|---|---|
| `7425bdf` play audio on the same clock as video | **already present, more developed** | `receiver.rs:2025` publishes the pacer's sender→local mapping "so the audio…", `:2148` "audio is scheduled on the same sender→local mapping as video", `audio_hold_ms` |
| `f72061a` keep a live session live (budgets, keepalive, jitter decay) | **already present** | `d788287` "an honest session state, a real jitter buffer, and no more parked video", `bf91b0b` the audit batch, `8b6b73f` idle link releases memory, `bc6b21f` bounded stop |
| `76f2a43` GPU encoder on the first client | **already present** | `bc6b21f` "links served from the GPU"; engine starts/stops the encoder with the Link (`engine/lib.rs:10106`, `10138`) |
| `8aabf1a` compose Link scenes without the links lock | today holds `links.lock()` only for short predicates/takes (`engine/lib.rs:7747–7756`, `10063`, `10106–10138`), not across a compose | effectively present |
| `b78fe45` scan and frame TS in one pass | **not ported**: the fan-out already shares one `Arc` body (`sender.rs:1286`); only the `Scanner` intermediate buffer remains (`sender.rs:2229`), worth ~6.5 µs/frame at 1440p60 | micro-optimisation, left |
| `6b7e6bc` decoder benchmark as a negative result | n/a — no production change; the day the decoder question returns, libjpeg-turbo is what ships | obsolete |

## 8. Audio

Today's audio is a different design and has already taken the same fixes: a 60 ms per-channel queue
cap instead of the branch's ppm drift control (`audio/lib.rs:2120`), an idle soundboard that pushes
nothing (`soundboard.rs:223–225`), MMCSS registration on the audio threads
(`audio/lib.rs:1936–1989`), a lock-free capture callback (`070bd0d`), and a plugin scan out of
process (`--scan-vst3` in `app/main.rs`), which is
why the branch's VST3 chain-lock work (`369f7c2`) has no counterpart to port. The branch's
`set_filters`/`set_scenes`-outside-the-lock shapes are its own APIs; today's `set_scenes` is at
`engine/lib.rs:3646` with its own copy-on-compare. **Superseded / obsolete.**

## 9. App / UI thread and lifecycle

The branch's app commits target the shell this tree replaced or rewrote: petals grid baking, OBS
property-read backoff, scene saves on a worker, hidden projector skipping, dock history caps. Left in
today's tree: history is capped at 100 (`app/history.rs:21`), GoXLR detection is deferred and backs
off (`app/app/mod.rs:89`, `321–325`), and a hidden browser dock keeps its page **by decision**
(`webdock.rs:231`, so sign-ins survive) — the branch's 45 s release is the opposite choice.

Two items are genuinely missing and were **not** ported:

- **OBS import and the diagnostics ZIP run on the UI thread** (`obs_import.rs`/`diagnostics.rs` have
  no worker). The branch moved them to a worker with progress **and cancel** — that is a new UI
  affordance, which `CLAUDE.md`'s soft-maintenance rule forbids without the owner's approval.
- **The log has no size cap**: `main.rs:75` opens it with `File::create` and never rotates, so a long
  session grows it without bound (the branch's `RotatingLog`, 10 MB, would fix it). Left out because
  it is a logging-policy change, not a crash or data-loss fix, and this lane's app/ exception is
  taken by the job object. Small and safe if the owner wants it.

`7264e9b`/`dfea09c` (kill-on-close job object) is **genuinely missing → ported**.

`8c0b2bd`'s three items: the gift-image download bound is already there in coarser form (the TikTok
API client has a 30 s timeout, `ferrous-tiktok/api.rs:129`); the virtual camera starts Media
Foundation once per process and never shuts it down by design (`ferrous-vcam/win.rs:13–19`), so
there is no per-path balance to add; **the crash filter was the live one** — today's
`app/crash.rs` called `log::error!` and `log::logger().flush()` *inside* the unhandled-exception
filter, and `env_logger`'s pipe target writes behind a mutex, so a crash that happened while another
thread held it would hang the filter instead of writing the report. **Genuinely missing → ported.**

## 10. Runtime plumbing

- `039c823`'s cached encoder probe: **already present** (`ferrous-encode/probe.rs:193–360`,
  `cached_probe`, invalidated by path size+mtime, "E13").
- `039c823`'s `timeBeginPeriod(1)`: today raises the timer only around the DXGI capture path
  (`ferrous-capture/dxgi.rs:585`), not process-wide. `OBS-GPU-CATALOG.md` §1.10/§7.6 mark the gap
  and price it (~1 ms lateness at 144 fps, at the cost of spin CPU). A frame-pacing change needs a
  measurement and is not this task.
- `039c823`'s background FFmpeg at below-normal priority: **missing** (`ferrous-encode/ffmpeg.rs`
  has only `command`). ~30 lines and a CPU-priority change; not ported because it wants a
  before/after on the pipeline budget, which this lane may not run.

## 11. Docs, tests, release

- **Docs: already ported.** `OBS-RENDERING.md` (`ad3ae96`), `ENCODER-SHARING.md` (`99c4851`),
  `TEXTURE-FIRST-FRAME.md` (`5d42426`), `TEXTURE-FIRST-STAGE1.md` (`076e0b2`),
  `OBS-GPU-CATALOG.md` (`bbb0b4d`), `WINDOWS-GPU-SCHEDULING.md` (`911f37e`),
  `GPU-CONTROL-PLAN.md` (`46f0b45`), `RENDERER-MICRO-AUDIT.md` (`a922b04`) are all in `docs/`.
  `OBS-WINS.md` and `STREAM-PATH.md` were folded into those plus `BENCHMARKS.md`/`PERFORMANCE.md`;
  their numbers are the same measurements, and re-adding two more totals-and-before/after pages
  would duplicate a doc set that is already at its limit.
- **Tests/benches: superseded.** `perf_obs.rs`, `perf_obs_after.rs`, `perf_obs_capture.rs` and
  `jpeg_decode_bench.rs` are the branch's harness for the numbers above; today's equivalents are
  `render_bench` (`ferrous-engine/examples`), `tools/pipeline-budget.ps1`, `tools/gpu-probe.ps1`
  and the per-crate tests. `15d7601` ("keep the scaled-NV12 e2e robust on a loaded runner") patches
  the branch's own `record_e2e.rs` scaled-NV12 test, which does not exist here — today's
  `record_e2e.rs` covers nested scenes and the output lifecycle instead.
- **The one thing worth naming: there is no `crates/ferrous-nvenc/tests/` here.** The branch's
  `stream_settings.rs` (1615 lines) is hardware coverage for B-frames, multipass, P6/P7 and
  look-ahead that this tree does not have. It is written against the branch's API; porting it means
  rewriting it against `share.rs`/`session.rs`. Worth an AUDIT row of its own, not a port.
- **Release:** `77a2a4f` bumps to 1.1.2 and `db8330f` drafts its notes. Obsolete (this tree is
  1.1.6, and `1.1.6` artifacts predate the current merge set anyway).

## What was ported (four commits on `opt/obs-render-review`)

| From | Change | Worth |
|---|---|---|
| `49919d0` | a text source re-reads its file on a watcher thread, not on the render thread | removes a per-second blocking disk read from a composed frame |
| `7264e9b` + `dfea09c` | the app process joins a kill-on-close job object | no FFmpeg/obs-host left holding a camera or an output file after a crash |
| `419e82f` (probe half) | a network media probe gets a 5 s I/O bound; local probes are unchanged | a dead URL fails in seconds instead of parking a source start |
| `8c0b2bd` (crash half) | the native crash filter writes its report directly and refuses re-entry, with no logger call inside it | the crash report is actually written instead of deadlocking on the logger's lock |

Each is in `REBUILD-PROGRESS.md` (2026-12-09) with its test. Nothing else was taken.

## Recommendation

**Archive-tag `perf/obs-render` and delete it after the tag.** Its remaining value is three small
fixes now on `opt/obs-render-review` and two items that need an owner decision, neither of which
needs the branch to exist: **reconfigure-in-place at a settings change** (§3) and the **NV12
conversion per output geometry** (§2, already in `TEXTURE-FIRST-FRAME.md` §4). If the NVENC hardware
suite is wanted, `stream_settings.rs` is the reference design to rewrite from, not to merge.
