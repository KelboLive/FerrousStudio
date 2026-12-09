# AUDIT-CPU — what the app pays per frame and per second

**Status: evidence, 2026-12-08.** No code was changed for this audit. It measures the two
instruments the repo already has, reads the per-frame paths end to end, and ranks what is paid for
nothing. Where a number could not be measured, it is labelled **estimate** with the arithmetic.

**Tree state.** The working tree was dirty while this ran (other lanes in `ferrous-engine`,
`ferrous-render`, `ferrous-capture`, `ferrous-link`, `app/src/docks.rs`; `git status` at the time).
The bench binary used is the 22:40 dev build; the box was also running another lane's benches, so
absolute wall-time rows are **[contended]** and the *relative* figures are the result. No release
build, no app launch.

**Instruments.**

- `render_bench` + `FERROUS_BENCH_ALLOC=1` — the counting global allocator in the bench, process
  wide (every thread), printed as `alloc: N process allocations over M frames`. Attribution by
  **rate differencing**, as the R8 lane did: the only variable between the ring rows below is how
  many frames the ring gate lets a composition through.
- `FERROUS_PERF_LOG=1` — the per-phase split (`sources + compose`, `previews`, `outputs`,
  `Ferrous Link`, `housekeeping`, `compose GPU`) and `pipe/frame`.
- Existing measured runs for the UI, which cannot be launched here: `gpu busy … (ui …)` in
  `GPU-STRESS.md`, the `UI redraws: N/s` lines and the idle probes in `POLISH-LEDGER.md`,
  `REPAINT-AUDIT.md`.

**Reproduction** (the dev profile is already optimised; no release build):

```powershell
$env:FERROUS_BENCH_ALLOC="1"; $env:FERROUS_PERF_LOG="1"
target\debug\examples\render_bench.exe 12 gpu light  --warmup 3
target\debug\examples\render_bench.exe 12 gpu static --warmup 3
target\debug\examples\render_bench.exe 12 gpu heavy  --warmup 3
target\debug\examples\render_bench.exe 12 gpu projector-idle --warmup 3
# the rate-differencing rows: one variable (how many composes the gate allows)
$env:FERROUS_BENCH_RING_FPS="15"; target\debug\examples\render_bench.exe 12 gpu ring --warmup 3
$env:FERROUS_BENCH_RING_FPS="30"; target\debug\examples\render_bench.exe 12 gpu ring --warmup 3
$env:FERROUS_BENCH_RING_FPS="60"; target\debug\examples\render_bench.exe 12 gpu ring --warmup 3
```

---

## 1. Per-frame inventory

Frequency is per **render frame** (60 Hz loop unless stated), per **UI pass**, or per second. "Cost"
is the measured CPU of that item where the bench splits it, or the counted allocations/strings per
pass. An item marked *necessary* buys the picture or the output; *avoidable* means nothing changes
when it runs.

| # | work item | where | rate | cost | necessary? |
|---:|---|---|---|---|---|
| 1 | engine `tick`: drain events, hotkeys, remote, audio notices, autosave | `ferrous-engine/src/lib.rs` render loop | per frame | µs; `housekeeping` reads 0.00 ms | yes |
| 2 | `shared.scenes.lock()` + `Arc` clone (R12) | `engine/lib.rs` per frame | per frame | ~20 ns/lock; ~65 `shared.*` locks total ≈ 1.3 µs | yes; the tail was fixed |
| 3 | `scene_layers`: one `Vec<Layer>` per compose, `Arc` clone + `filters.to_vec()` per layer | `engine/lib.rs` / `ferrous-render/lib.rs` (R8) | per compose | allocations, see #7 | partly (could borrow) |
| 4 | `Composed { cpu_ms, gpu_ms }` per-layer vectors, incl. `vec![0.0; n]` on a memo hit | `ferrous-render/lib.rs:748,812-815` | per compose | 2–4 allocs | partly |
| 5 | compositor `prepare` scratch (`order`, `regions`, `keys`, `views`, `staged`, bind groups) | `ferrous-render/gpu.rs` (R8) | per compose | **0 growths** after warm-up (`scratch growths 0`) | yes; reused |
| 6 | compose pass: one full-screen draw per layer + prefix blit | `ferrous-render/gpu.rs` | per composed frame | **2.5–2.9 ms** render-thread CPU (bench: ring 60 work 2.56; light 2.92); **0.02 ms GPU** | yes |
| 7 | process allocations, all threads | whole process | per frame | **~430-444/frame baseline + ~200-230 per 1080p composition** (measured below; see the 2026-12-09 correction there - 2/3 of the baseline was startup and 1 Hz samplers) | see §2 |
| 8 | readback of the preview | bench's CPU preview only (`previews` 0.09–0.19 ms) | per frame | 1 readback + upload in the bench; **the app's GPU preview avoids the read-back by construction** (S1; its `program preview: N uploads/s` line is the check) | not in the app |
| 9 | damage/prefix cache | `ferrous-render/gpu.rs` | per static frame | static: `prefix hits 1.00`, damage **3.97 %** of tiles; work 1.19 vs 3.04 ms for a moving source | yes (saves ~1.8 ms) |
| 10 | ring publication (copy engine) | `ferrous-render/shared.rs` | per published frame | `canvas copies 0.50/1.00`; no 3D fill (R2) | yes |
| 11 | GoXLR probe | `app/src/app/mod.rs` `schedule_idle_tick` | **3 s**, then 30 s | one device enumeration | yes (hot-plug) |
| 12 | idle tick floor | `app/src/app/mod.rs:1200` | **1 Hz** while a preview is shown | one UI pass/s | yes (bounded fallback) |
| 13 | preview notify | `app/src/app/preview.rs:105` decides, `:610` requests | on new serial, and only if the scene can animate | one UI pass per published frame (30 Hz live) | yes for the picture; see #14 |
| 14 | whole egui pass (`ui`): top bar, dock area, visible docks, status bar, toasts | `app/src/app/mod.rs:1515` | 1–60 Hz (preview/pointer/meter) | **46 µs GPU/pass** (live: `ui 1.38 ms/s` at 30 Hz) | partly: see finding 3 |
| 15 | status bar head/health/tail cells | `app/src/app/status.rs:169-291` | every UI pass | **~7 `format!` + 4 `to_string` per head**, plus health/tail; ~20–25 strings/pass | yes (content), strings are cheap |
| 16 | Stats dock: `StatsInput` (mixer channels `Vec` + one `String` clone per channel, `link_stats`, `link_receivers`) and ~30 `Stat` rows | `app/src/app/dock.rs:200-222`, `docks.rs:1951-2360` | per frame **while open**, and forces a **4 Hz** wake (`want_tick(250 ms)`) | ~24 `format!` + 4 `to_string`/pass, 2–N `Vec`s; +0.35 pp GPU vs 1 Hz (0.117 pp per redraw/s) | no; the numbers count up at 4 Hz |
| 17 | Performance dock: `engine.perf()` (clones the whole `HashMap<u64, SourcePerf>`) then one `PerfRow` per item (scene/name/kind clones) | `app/src/app/dock.rs:225-258`, `engine/lib.rs:3967` | per frame while open + **4 Hz** wake | HashMap clone + rows `Vec` + 3 Strings/item/pass | no; same 4 Hz |
| 18 | Settings window: `settings_diff::diff(baseline, draft)` | `settings_ui/mod.rs:360-362` → `settings_diff.rs:280-285` | **every frame while open** | **two `serde_json::to_value(Settings)` + full-tree diff**; 3.1 KB fixture; **estimate 5–20 µs/pass** (not measured) | no; only changes matter |
| 19 | Settings rail/page/pending strings | `settings_ui/{rail,home,pending}.rs` | per frame while open | pending row `format!`s (4 in `pending.rs`) + labels | yes while open |
| 20 | Sources dock: one row per source, label strings for hidden/error states | `app/src/app/sources.rs:402-429` | per frame while visible | 0–1 `format!` per row with a badge; ~10–20 rows | yes |
| 21 | mixer dock: per-strip labels, meters, faders | `app/src/app/mixer_dock.rs`, `app/src/mixer.rs` | per frame while visible, **only when a bar moved ≥0.5 dB** | a few strings/strip; settled strip arms **no timer** | yes (meters) |
| 22 | `MeterWake` thread | `app/src/mixer.rs:263-314` | 40 ms while the mixer drew | one atomic load per channel; `request_repaint` only on ≥0.5 dB | yes |
| 23 | Link rows in the Stats dock | `engine.link_stats`/`link_receivers` | per Stats pass (4 Hz) | lock + `Vec` + a `String` per sender/receiver | yes while visible |
| 24 | `log_ui_rate` | `app/src/app/mod.rs:1127-1175` | 5 s with perf, else 300 s | `Vec<String>` of causes + `format!` | diagnostic only |
| 25 | WGC GPU publish | `ferrous-capture/wgc.rs` callback | per captured frame | GPU→GPU copy into a ring slot; `latest_gpu.lock().clone()` | yes; zero CPU |
| 26 | WGC CPU fallback | `ferrous-capture/wgc.rs:395-404,588` | per frame when used | `Map` + one 8.29 MB row copy at 1080p | fallback only |
| 27 | DXGI acquire + copy | `ferrous-capture/dxgi.rs` | per due frame (3 ms bounded wait) | `AcquireNextFrame` + `CopyResource`; pointer-only frames released | yes |
| 28 | cursor sprite | `ferrous-capture/cursor.rs:80-288` | per frame drawn | one quad; shape re-rendered only on change | yes |
| 29 | audio mix tick | `ferrous-audio/lib.rs:1941-2100` | 100/s (10 ms) | reused `scratch`/`chunks`; **0 allocs** in the normal case; `Arc::make_mut` copies only if a subscriber still holds the last chunk | yes |
| 30 | resampler | `ferrous-audio/resample.rs:19-48` | per device callback | pushes into a reused `Vec`; grows only on a format change | yes |
| 31 | loudness/meter analysis | `ferrous-audio` analysis thread | per chunk, when on | one atomic/chunk; off = one atomic load | yes |
| 32 | FFmpeg writer idle poll | `ferrous-output/lib.rs:1403,1698` | 20/s video, 10/s audio **per attached output** | `recv_timeout(50/100 ms)`; no frames, no work | could be a `recv` wait |
| 33 | FFmpeg writer attached | `ferrous-output/lib.rs` | per frame | NV12 conversion pass + pipe write + mux | yes |
| 34 | Link sender accept | `ferrous-link/sender.rs:1313` | blocking (0 polls) | C14 fix: no 30 ms poll | yes |
| 35 | Link receiver idle | `ferrous-link/receiver.rs` (C5b) | skipped pictures | no decode for an undrawn consumer; keyframe every 120 pictures | yes |
| 36 | multiview carousel | `engine/lib.rs` `multiview_thumbs` | 10 Hz while the window is visible (F3) | 10 composes + 10 RGBA read-backs + 10 UI wakes | default closed |
| 37 | tray/update/presets/OBS/Settings polls | `tray.rs:943`, `presets_ui.rs:303`, `obs_ui.rs:107/120/148`, `settings_ui/mod.rs:645` | 1 s (tray: only hidden with a running output); 0.25–1 s for the others while open | one timer each; see §3 | yes while open/needed |

**37 items.** The bench splits ten of them; the rest are counted at the source (strings, clones,
locks) because the app cannot be launched here.

---

## 2. Ranked findings

Cost × frequency, largest first. "For nothing" means the work runs while nothing the user can see
has changed.

### 1. A composed frame from a **CPU source** costs 2.5–2.9 ms of render-thread CPU — but ~1.7 ms of
it is the source frame, not the compositor

`render_bench -- 12 gpu ring` at 15/30/60 fps, dev profile, one consumer held:

| ring target | composes/frame | work mean | process allocs/frame |
|---:|---:|---:|---:|
| 15 | 0.25 | 0.64 ms | 487.05 |
| 30 | 0.50 | 1.26 ms | 544.20 |
| 60 | 1.00 | 2.56 ms | 644.56 |

The slope is **~2.6 ms per composed frame** and the rate gate (lever A, landed in `f59f3a7`) already
removes half of it at 30 fps. Scene rows from the same runs (12 s, 3 s warm-up, contended):

| scene | composes/frame | work mean | process allocs/frame |
|---|---:|---:|---:|
| `light` (moving source, 3 draws, 720p compose) | 1.00 | 3.04 ms | 589.6 |
| `static` (prefix hit, 4 % damage) | 1.00 | 1.19 ms | 575.9 |
| `heavy` (light + vertical + Link JPEG, 51 draws) | 2.00 | 6.12 ms | 986.1 |
| `projector-idle` (unheld projector) | 1.00 | 3.45 ms | 593.5 |

`light` reads **2.92 ms** `sources + compose`; `static` reads **1.10 ms**. That 1.8 ms gap
is the moving source's **clone + upload (~1.7 ms)** plus the full compose (~0.9 ms), not the
compositor alone — see §6, which splits the measured 2.6 ms by stage. GPU time is small: **0.02 ms**
compose GPU mean in the `light` row.

### 2. ~200–230 process allocations per composition, on top of ~430–444 per frame

Rate differencing the table above (the ring gate is the only variable):

- 15 → 30: +57.15 allocs for +0.25 compose = **+229/composition**
- 30 → 60: +100.36 allocs for +0.50 compose = **+201/composition**
- baseline (intercept): **~430–444/frame** with no composition (the two estimates differ by run noise).

This is process-wide (render thread, wgpu/DX12, the bench's own sampling). R8 removed the 13
allocations of the compositor's scratch and `work mean` did not move; the remaining ~200 per compose
are engine layer plans, `Composed` vectors, `inputs_of` keys and wgpu's own command/bind allocations.
They are real malloc traffic but below the frame timer's noise floor (`AUDIT-RENDER-PIPELINE.md` R8).
`heavy` reads **986/frame** - a second compose, a 51-draw layout and a Link JPEG sink; the Link
share is not separable from this scene.

**Correction, 2026-12-09 (attributed, then fixed - `REBUILD-PROGRESS.md`, batch of 2026-12-09).** The
430-444 "baseline" was not the frame loop. Two instrument errors hid that: the counter was never
reset, so **~225-230k allocations of process startup** (wgpu device and pipeline creation) were
divided into the same window, and a process-wide count cannot tell a 60 Hz path from a 1 Hz one. With
the window started after warm-up and every 32nd allocation sampled with a backtrace (thread + call
site): a 60 Hz `ring` row with the rate gate closed to 1 fps allocates **78/frame, and the render
thread's share is 2.9** (one publication in 60 frames). **45/frame was the 1 Hz sysmon GPU sampler**
(~2.7k allocations per sample: one `String` per PDH counter instance, `format!` per adapter, owned
string keys in two maps) and **2.2/frame the 1 Hz cpal device poll**. Of the ~200 per composition,
**~91 % is wgpu-core/DX12** (command encoding, staging-belt suballocation, hashbrown tracking tables);
the engine's own per-compose scratch is 4-6 allocations. The sysmon sampler and the test-pattern
source now allocate from reused buffers: `light` **180.5 -> 131.8 alloc/frame**, `ring` 1 fps
**78.1 -> 14.0**, `light` requested bytes **12.20 -> 3.49 MB/frame** (the rest is the bench's own
preview read-back), `heavy` **366.1 -> 307.7 alloc/frame and 5.89 -> 4.34 ms `work mean`**.

### 3. A new preview frame redraws the whole window, so every visible dock runs at the preview's rate

The preview notifier repaints once per published frame (`app/src/app/preview.rs:105` decides,
`:610` requests), and that
repaint is the full `ui()` pass: status bar, Stats/Performance/Sources/Mixer docks and Link rows all
rebuild even though only the preview picture changed. Measured GPU: **1.38 ms/s** for `ui` at a live
30 fps preview (`GPU-STRESS.md`, `gpu busy 3.12 (ui 1.38, compose 1.55, other 0.19)`), i.e.
**~46 µs per pass**; the CPU half of that pass is not separated by any current instrument (the
`frame N.N ms` in the `UI redraws:` line is the gap, not the CPU).

### 4. Stats and Performance docks force 4 Hz and rebuild their inputs every time

`app/src/app/dock.rs:222` and `:258` call `want_tick(250 ms)` whenever the dock is drawn, so an
otherwise idle app redraws at 4 Hz. Each Stats pass also builds `StatsInput`: `mixer.channels()` into
a `Vec`, a `String` clone of every channel name, `engine.link_stats()` and `engine.link_receivers()`
(both lock and clone), plus ~30 `Stat` rows with **24 `format!`**. The Performance pass clones the
whole `HashMap<u64, SourcePerf>` (`engine/lib.rs:3967`) and builds one row per item with three
clones. At the measured **0.117 pp GPU per redraw/s**, 4 Hz is **~0.35 pp more than the 1 Hz floor**
for numbers that change once a second at most. This is the clearest "paid for nothing while visible".

### 5. The Settings window serialises the whole profile twice per frame

`settings_ui/mod.rs:360-362` calls `settings_diff::diff` on **every frame the window is open**, and
`settings_diff.rs:280-285` does `serde_json::to_value(Settings::default())` **and**
`to_value(live)` before walking the tree. The document is 3.1 KB (the golden fixture). **Estimate
5–20 µs per pass** (2 serialisations + a ~150-field compare, not measured); at 60 Hz that is
**0.3–1.2 ms/s** for a draft that changes only on input. The comment calls it cheap, and it is
cheap; it is not free.

### 6. The status bar formats ~20–25 strings every pass, including the 1 Hz idle pass

`app/src/app/status.rs:169-291` builds the head (fps, render ms, lagged, kbps, skipped, speed,
sessions), health (loudness, underruns, network) and tail every time the status bar is drawn. At
30 Hz that is ~600–750 small allocations/s; at 1 Hz idle it is ~25/s. Measured impact is not
separable from the pass itself; it is listed because the values change at 1 Hz, not 30.

### 7. `shared.*` is acquired ~65 times per frame (R12)

Each uncontended lock is ~20 ns, so the frame-level total is **~1.3 µs**; the risk was the tail, and
R12 fixed the scene swap to hold the lock for the pointer swap only: **median 0 ns, max ~100 ns**
(the timer's resolution) over 21 swaps, where the old section was **2.9 µs** for a typical 8-scene
project and **1.18–1.31 ms** for 300 scenes × 20 items. This is fine (§4).

### 8. The WGC CPU fallback copies the whole frame every frame

`ferrous-capture/wgc.rs:395-404` maps the staging texture and copies row by row (8.29 MB at 1080p);
this is the fallback when the GPU ring is unavailable. The zero-copy path publishes a GPU texture and
does **no CPU copy**. Necessary as a fallback, but it is the most expensive per-frame copy in the
tree when it runs.

### 9. Every attached FFmpeg output polls its queues 10–20 times a second while idle

`ferrous-output/lib.rs:1403` (`recv_timeout(50 ms)`) and `:1698` (`100 ms`). With a recording and a
stream that is ~60 wake-ups/s of pure timeout handling. Each is cheap (a condvar return), but a
blocking `recv` woken by the writer would be zero. Not measured in isolation.

### 10. Multiview runs a 10 Hz carousel while its window is visible

`engine/lib.rs` `multiview_thumbs`: 10 composes + 10 RGBA read-backs + 10 UI wakes per second (F3
measured the read-back and the extra redraws; the minimised/occluded case was fixed). The dock is
closed by default; when open this is the largest deliberate background cost.

### 11. The audio mixer is allocation-free in the normal case, but `Arc::make_mut` can copy

`MixPass` keeps one chunk per track and one monitor buffer for the life of the thread
(`ferrous-audio/lib.rs:1803-1825`); `make_mut` returns the same `Vec` unless a subscriber still holds
the chunk that was shipped last tick. A slow output therefore costs one **3.8 KB copy per held
chunk** (≈100/s per track worst case), not a malloc storm. The resampler pushes into a reused `Vec`.

### 12. Timer inventory: the unconditional wakes are only the idle floor and the GoXLR probe

`schedule_idle_tick` (`app/src/app/mod.rs:1200`) requests **1 Hz** while a preview pane is shown,
the GoXLR probe at **3 s/30 s**, and **nothing** when the window is minimised/occluded. Everything
else is conditional: preview serial (30 Hz live), pointer poll (20 Hz, gated), mixer `MeterWake`
(40 ms, only on ≥0.5 dB), Stats/Perf (4 Hz while open), Settings probe (100 ms while pending),
presets (250 ms), OBS (200 ms–1 s), tray (1 s, only hidden with a running output), multiview (10 Hz
while open). Eframe's ~100 ms invisible-window floor remains because eframe is not vendored
(`POLISH-LEDGER.md` F4).

---

## 3. The idle question, answered

**Can it sit at zero? Effectively yes, and the numbers say how close.**

- **Preview closed, nothing moving:** `gpu busy 0.05 ms/s` (0.005 % of one second) — `GPU-STRESS.md`.
  One 1 Hz floor pass remains if a preview pane is on screen.
- **Still preview:** **0.13–0.14 % GPU at 1.0 UI redraw/s** (`POLISH-LEDGER.md`, fixed window
  handle). The old 30/s repaint of an identical frame is gone; the serial gate is why.
- **What wakes it:** a new preview serial (only if the shown scene can animate: capture, media,
  browser, test pattern, plugins, Link; not still images/colour/text/audio-only), a meter that moved
  ≥0.5 dB, pointer input at a 20 Hz gate while nothing else draws, the 1 Hz floor, the GoXLR probe,
  and the visible docks that call `want_tick`.
- **What does not:** the system monitor is gated to the Stats/Performance docks
  (`app/src/app/mod.rs:1533-1538`, `set_system_monitor_active`); the Link sender's accept is
  blocking (C14, 0 polls); the Link receiver skips an undrawn picture (C5b); the multiview carousel
  and its read-backs stop when the window is hidden.

**Verdict:** with a still preview the app is a 1 Hz pass at ~0.13 % GPU, and with the preview closed
it is ~0.05 ms/s. It cannot be *exactly* zero because of the 1 Hz preview floor and the 3 s/30 s
GoXLR probe (both deliberate), and it is not zero by design while Stats/Performance (4 Hz) or
multiview (10 Hz) are open. Those two dock cases are the only places where an idle app does work for
a picture that did not change.

---

## 4. Looks expensive, is fine

| looks expensive | number | why it is fine |
|---|---|---|
| ~65 `shared.*` locks per frame | ~20 ns each, **1.3 µs/frame** | uncontended; the scene-swap hold is now median 0 ns / max ~100 ns, down from 2.9 µs typical (R12) |
| ~600 process allocations/frame | ~430-444 baseline + ~200/composition | process-wide, mostly wgpu; removing the compositor's 13 moved `work mean` by 0.0 (R8). **Corrected 2026-12-09:** two thirds of that "baseline" was process startup and the 1 Hz sampler threads, not the frame loop - see §2 finding 2 |
| `format!` in the status bar | ~20–25 strings/pass | tiny; below the frame timer, and the values are 1 Hz data |
| `settings_diff::diff` per open frame | 3.1 KB, two serialisations, **estimate 5–20 µs** | small; still avoidable, ranked #5 |
| the mixer's `Arc::make_mut` | one 3.8 KB copy only if a subscriber still holds the chunk | 0 in the normal case; bounded by design |
| cursor drawing | one quad per frame | shape re-rendered only on a size/shape change (`cursor.rs:80`) |
| ring publication | `canvas copies` 0.5–1.0/frame | a copy-engine copy, no 3D fill (R2) |
| `projector-idle` | work 3.45 vs light 3.04 ms, alloc 593 vs 590/frame | within the contended runs' noise; the unheld projector adds no compose, read-back or ring (`pipe/frame` is counter-identical) |
| prefix/damage path | static work 1.10 vs 3.04 ms | the cache is doing its job: 1.00 prefix hit, 3.97 % of tiles |
| Settings window open | one diff + the page's widgets | egui is immediate-mode; the page must be built to be drawn |

---

## 5. What this audit could not measure

- **UI CPU per pass** — the app logs redraw rate and frame gap, not the CPU of a pass. The GPU half is
  measured (`ui 1.38 ms/s` at 30 Hz); the CPU half would need a timer around `ui()`, which is a code
  change and out of scope here.
- **The Settings diff's µs** — estimated from the 3.1 KB document; a `Instant` in a test would pin it.
- **Lock-tail stalls** — R12's instrument is a lock-hold measure, not a frame trace: the old hold was
  **2.9 µs** for a typical 8-scene project and **1.18–1.31 ms** for 300 scenes × 20 items; the new one
  is at the timer's resolution.
- **Real capture and Link costs** — the bench's source is a synthetic upload and its Link is
  loopback; display-capture WGC, a real NIC and the pair remain `BETA-READINESS.md` items.
- **The app itself** — not launched (owner rule); every UI figure above is from the existing
  measured runs, and the render figures are the dev bench on a contended box.

---

## 6. Where the composition's 2.6 ms goes (attribution, 2026-12-08)

**This corrects §2 finding 1.** The 2.6 ms is the bench's `sources + compose` phase, and most of it
is the **source frame**, not the compositor. The bench's moving source is a CPU test pattern that
**clones its whole BGRA buffer every frame** (`crates/ferrous-capture/src/basic.rs:97`,
`let mut data = self.bars.clone()`), and the compositor then **uploads** that buffer
(`gpu.rs:5622`, `queue.write_texture`). At 1080p that is two 8.29 MB copies; at 4K, two 33.2 MB
copies.

The app's common capture is not that shape: `SourceConfig::DisplayCapture` becomes
`wgc::WgcSource` (`ferrous-capture/src/lib.rs:383`) and window/game capture is WGC too; their frames
are GPU textures imported by the compositor (`texture_for` returns `SHARED_KEY + id`,
`gpu.rs:5531-5583`), with **no CPU clone and no upload**. The CPU source path applies to
`DxgiDisplayCapture`, media/FFmpeg sources, the browser, and the bench's test pattern.

### 6.1 Anchors

| run (10–12 s, dev, contended) | work mean | what it isolates |
|---|---:|---|
| `static` (still layers, prefix hit, 9.3 draws) | 1.19–1.23 ms | compose CPU + plans + a 720p bench read-back; no source copies |
| `encode` (static layout, 13.3 draws, NVENC) | 1.41 ms | compose + slot copy + VP blit + encoder submit |
| `light` (moving 1080p source, 3 draws, 720p compose) | 3.04–3.09 ms | source clone + upload + full compose |
| `ring` 60 minus `ring` 30 | **2.56 − 1.26 = 2.6 ms per composition** | the same, at a 1080p compose, with no preview/read-back |
| `encodeheavy` (moving 1080p source, 1080p compose, NVENC) | 3.46 ms | source clone + upload + compose + slot/VP/encode |
| `encode4kheavy` (moving **4K** source, 1080p compose, NVENC) | 8.64 ms | **+5.18 ms for 4× source area**; the compose stays 1920x1080 (`pipe/frame`) |
| `luma` (a 400 ms wipe: 3 composes + BGRA read-back) | 8.82 ms | transition path, not idle |

The 4K delta is the calibration: 3× extra source area is 3 × (clone 8.29 + upload 8.29) = **49.7 MB
of extra copies for +5.18 ms ≈ 9.6 GB/s effective**. That puts a 1080p clone+upload pair at
**~1.7 ms**, and the residual compositor CPU at **~0.9 ms** per 1080p composition.

### 6.2 Stage table (1080p, 3 layers, moving CPU source; one composition)

| stage | CPU µs | how | basis |
|---|---:|---|---|
| source frame clone (`bars.clone`, or a decoder's fresh `Vec`) | **~830** | estimated | 8.29 MB at the 9.6 GB/s measured by the 4K delta |
| source upload (`queue.write_texture`) | **~830** | estimated | same bandwidth; the other half of the 4K delta |
| engine layer plan: `scene_layers`, `Vec<Layer>`, `Arc` + `filters.to_vec()` per layer, `inputs_of` | 60–120 | estimated | code (`render/lib.rs:103-116`, `scene_layers`); ~10–20 allocs/compose |
| `prepare_mode` decisions: `prefix_plan`, `damage_plan`, `same_picture`, `last_layers` keys | 80–150 | estimated | code (`gpu.rs:6058-6175`); the static row pays the same and is 1.1 ms total |
| texture cache: `texture_for` miss → spare texture + view, evict | 30–60 | estimated | code (`gpu.rs:5531-5630`); no `create_texture` after warm-up (spare reuse) |
| UBO staging + bind groups: one `staged` buffer, `create_bind_group` per new view | 80–160 | estimated | code (`gpu.rs:6404-6490`, `stage_group` 6607-6687); 3 new views → 3 bind groups/frame |
| command encoding: one encoder, one render pass, 3 draws, timestamp writes | 100–200 | estimated | code (`record`, `gpu.rs:7173-7290`); D3D12 pass setup |
| `queue.submit` + fence signal | 60–150 | estimated | code (`record` submit, `shared_frame_targets`); the encode rows pay a second submit |
| ring publication copy (GPU) + slot/fence bookkeeping | 20–60 | estimated | `canvas copies 0.5–1.0/frame`; the copy is on the copy engine |
| `collect` (ring: no read-back), memo `inputs_of`, `areas`, `Composed` vectors | 30–60 | estimated | code (`render/lib.rs:1024-1043`); ~5–10 allocs |
| **total** | **~2.1–2.6 ms** | measured total | ring 60 − ring 30 = 2.6 ms |

With a **GPU source** (WGC), the first two rows disappear, the bind-group churn goes too (the shared
view is stable), and the total is **~0.6–0.9 ms** — consistent with `static` (1.1–1.2 ms including
the bench's preview read-back) and `encode` (1.4 ms including the encoder submit).

The 200–230 allocations per composition sit mostly in rows 3–4 and 6–10: engine layer plans,
`Composed` vectors, `inputs_of` keys, the staged buffer growth (none after warm-up), 3 bind groups
and wgpu's encoder/submit. R8's 13 removed were only the compositor's scratch; the rest is spread
across these rows rather than owned by one.

### 6.3 Ranked attack list

| # | change | saves | risk |
|---:|---|---|---|
| 1 | **Stop copying the source frame; upload from a reusable staging buffer** (or a second `Vec` swapped back). In the app this means keeping the WGC path for display/window/game (already the default kind) and giving DXGI/media/browser sources a pooled buffer instead of a fresh `Vec` per frame. | ~830 µs/compose at 1080p, ~3.3 ms at 4K (half of rows 1–2) | ownership: a frame's `Arc` is shared with the encoder and the memo; a reused buffer needs a lease/fence, or a double buffer. Capture/source lanes own it |
|  | *Corrected 2026-12-09 (`f0fe32d`): what this row prices as a clone was the test pattern's own — WGC was already zero-copy and every other CPU source already reuses a pooled buffer, so the change removed 1.80 → 0.82 ms `sources + compose` at 1080p (2.86 → 1.09 at 1440p, 6.01 → 2.13 at 4K), and the remaining upload cannot be removed for a CPU-resident picture; evidence in `REBUILD-PROGRESS.md`.* |  |  |
| 2 | **Upload straight from the capture surface** where the source is already a GPU texture (extend WGC to the remaining CPU kinds, or import DXGI's texture). Removes the other ~830 µs and the bind-group churn. | ~830 µs + 80–160 µs | cross-crate (capture + compositor); the DXGI frame is not poolable today (watchdog/opt-in) |
| 3 | **Reuse the texture/view/bind group by source slot**, not by `Arc` identity: a small ring of 3 (texture, view, bind group) per source, written into, with the bind group created once. | 80–160 µs + 3 allocations/frame | a bind group that holds a retired texture (the existing `layer_binds` retain already handles the lifetime); tearing if the slot is recycled while the GPU still reads it — needs the existing fence/spare rules |
| 4 | **Skip the plan walks when the layer set is Arc-identical**: `prefix_plan`/`damage_plan`/`same_picture` compare every layer and sprite each compose; an unchanged input set can short-circuit after `same_inputs`. | 50–120 µs on a still scene (already 1.1 ms) | cache invalidation; the memo already does this for identical inputs, so the win is only for a moving source over still layers |
| 5 | **Batch the filter pass and the composite into one encoder/submit** (filters currently submit their own encoder at `gpu.rs:6402` before the composite). | 60–150 µs with filters; the `filters` row is 2.15 ms vs `static` 1.13 for one filter pass + full compose | ordering: the filter pass must complete before the composite samples its output; one submit preserves that, but the filter's uniform writes must stay ahead |
| 6 | **Transition path**: `luma` reads back 8.29 MB of BGRA per frame (`readbacks 1.00 (bgra 1.00)`) on top of 3 composes; keep the wipe's mix on the GPU. | ~830 µs/frame during a wipe (8.82 → ~8 ms) | pixel parity for the luma blend; the mix pass already exists, the read-back is the bench/engine's choice |
| 7 | **Command encoder per compose**: one `create_command_encoder` + submit is near the floor (D3D12 command lists are cheap); do not chase it. | — | — |

### 6.4 The floor

- **GPU-source 1080p composition:** plans + 3 bind groups + one render pass + submit + publish
  ≈ **0.6–0.9 ms** CPU. The GPU fill is 0.02 ms; the CPU is command setup, not pixels.
- **4K GPU-source composition:** the same command setup (the draw count does not change), plus a
  4K publication copy on the copy engine ≈ **0.7–1.0 ms** CPU.
- **CPU-source composition:** add the source copy and upload: **+1.7 ms at 1080p, +6.9 ms at 4K**
  (two full-frame copies each).
- Therefore, of the measured 2.6 ms, **only ~0.6–0.9 ms is addressable inside the compositor**;
  **~1.7 ms is the source path** (bench clone/upload, or the app's DXGI/media/browser sources). The
  `encode4kheavy` 8.6 ms is the same composition with a 4× source, i.e. ~7 ms of source copies.

### 6.5 Runs a compiling tree should settle

1. **Per-stage `Instant`s** around `prepare_with_sprites` (split at `texture_for` return),
   `record`, `collect` and the fence signal, printed p50/p95 over 600 frames in `render_bench ring`
   at 30 and 60. This is the only way to pin the table; it is a temporary instrument, not a ship.
2. **A still-source / full-compose row**: reuse the same source `Arc` for N frames but disable the
   prefix and damage caches, so the source copy/upload is zero and the compose is full. The
   difference against `ring` is row 1+2 exactly.
3. **A GPU/shared-texture source in the bench** (a WGC-shaped `VideoFrame`), to measure the
   GPU-capture floor directly instead of inferring it from `static`.
4. **Allocation attribution around one compose**: a thread-local counter reset immediately before
   `compose_timed_sprites` and read after `collect`, over 600 frames, split engine vs render vs
   wgpu by nesting counters. The process-wide counter cannot separate the ~200.
5. **`encode4kheavy` with a shared texture** to separate the 4K copy (GPU) from the 4K source
   (CPU), and a **4K `ring`** row to price the 4K compose itself.
6. **`luma` with the mix's read-back disabled** to confirm the 8.8 ms is the BGRA map and not the
   three composes.

Until then, the ranking above is anchored on the measured 2.6 ms slope, the measured 4K delta and
the code path, and the first change to make is **row 1**: stop cloning the source frame and upload
from a reused buffer (or keep the capture on the GPU), which is ~1.7 ms of the headline.

### 6.6 D5 as built: one texture per program slot (2026-12-08)

Row 3 of §6.3 landed after this audit was written, so its measurement lives here. A program compose
now hands `texture_for` the layer's plan position (`SLOT_KEY + index`), so a source that produces a
new `Arc` every tick is uploaded into the same texture and view; `layer_binds` keeps a group while
its view is still one of the live textures (cache, spare pool or shared set) instead of dropping
every group that was not drawn last frame.

`render_bench`, 12 s measured after 3 s warm-up, `FERROUS_PERF_LOG=1`; the "before" column is the
old behaviour selected by a temporary switch in the same binary, run back to back:

| row | bind groups created | spare | alloc/frame | work mean |
|---|---:|---:|---:|---:|
| ring 30, before | 664 (1.00/frame, 2.00/compose) | 9 MB | 553 | 1.22-1.24 ms |
| ring 30, after | **0** | 0 MB | 516-520 | 1.12-1.27 ms |
| ring 60, before | 1334 (2.00/frame, 2.00/compose) | 9 MB | 668 | 2.23-2.28 ms |
| ring 60, after | **0** | 0 MB | 599-602 | 2.02-2.34 ms |
| static, before | 603 (1.00/frame) | 0 MB | 665 | 1.21-1.63 ms |
| static, after | **0** | 0 MB | 576-653 | 1.36-1.67 ms |
| light, before | 1210 (2.00/frame) | 9 MB | 674-676 | 3.15-3.86 ms |
| light, after | **0** | 0 MB | 544-612 | 2.51-2.81 ms |

Steady state is **0 `create_bind_group` calls per composition** (the first composition of a scene
creates one per slot); the old path made **2** per 1080p moving-source composition - the two moving
TestPatterns, while the text layer's `Arc`-cached texture kept its group through the old retain.
`spare 9 MB -> 0` is the 1080p texture the old path pushed through the spare pool every frame, so
the change uses **less** VRAM, not more (17 vs 26 MB in `ring`). The allocation and `work mean`
differences are inside the bench's run-to-run spread on this contended box (other lanes' builds
were running during the runs); the counters and the spare gauge are the deterministic evidence.
§6.2's 80-160 us estimate for 3 groups is not resolvable here - the win is the counter, not a wall
time.

Lifetime: the key is the texture view; a group is retained iff its view is still in `cache` (one
entry per drawn source, plus `Arc`-keyed and NV12 entries), `spare` (<= 8 textures / 64 MB) or
`shared` (240 frames). A size change on a slot replaces the texture, and the old view's group is
dropped in that same composition
(`a_replaced_slot_texture_drops_its_bind_group_in_the_same_frame`); a source that stops drawing
leaves its group alive only while its texture sits in the spare pool - the same memory the pool
already held. 50 sources: 50 slot entries plus at most 8 spares, so the map is bounded by live
sources + `SPARE_TEXTURES` (`a_fifty_source_scene_keeps_the_bind_group_cache_bounded`), and a
reused slot is byte-identical to a compositor that never saw the old picture
(`a_reused_slot_draws_the_new_picture`).

The slot applies to the program compose only: side renders (preview, filters, transitions, the
multiview sheet) pass no slot and keep the `Arc`-keyed path. A frame drawn twice in one composition
now uploads twice (each slot writes its own texture) where the old cache shared one texture; the
engine gives each scene item its own frame, so this is not a path the app takes.
