# HUNT-RSS — where 353–359 MB of working set actually goes

Branch `ui/modern-shell`, 2026-12-08. The measurement pass was read-only: no build was run and no
app was launched while the stop-build instruction was in force. The follow-up fix requested from this
document (the idle decoder-pool release) was then implemented and verified under the lifted ban; see
§12 for its files, counters and test numbers, and §13 for the sender design and the full "survives
idle" pool inventory. The analysis sections below are unchanged from the measurement pass.

**The number under investigation:** the shipping egui shell's idle soak on 2026-12-02 measured
working set **353.2–353.6 MB**, private **573.0–574.7 MB**, 65→63 threads, 913→910 handles over ten
minutes (`docs/archive/RUN-HANDOFF.md:115-116`). The audit queue calls it 359 MB
(`docs/archive/AUDIT-QUEUE.md:26`). This document accounts for it and for the larger holders that are zero
at idle but appear as soon as a Link or a CPU-read capture exists.

## 0. The short answer

* **The 353 MB is not a leak and is not mostly our buffers.** Measured on this box: the same engine
  and scene in a dev-profile process costs **89.4 MB** of working set with no GPU device and
  **450.8 MB** with a wgpu/D3D12 device at a 720p canvas — a **+361 MB** delta. The D3D12 + NVIDIA
  UMD + wgpu stack is the single largest thing in the process. At most **~40–50 MB** of the idle
  353 MB is per-app data (readback slots, fonts/atlas, egui buffers, logs, audio, scenes, stacks).
* The signature matches: the app's `private − working set` is **220 MB**; the GPU bench's is
  **226 MB** at both 720p and 4K, and the CPU bench's only **42 MB**. That ~220 MB is GPU/driver
  commit that is never faulted by the CPU — consistent with VRAM and driver allocations, not with a
  heap leak.
* **The biggest avoidable item was the Link receiver's decoded-picture pools** (now fixed, §12):
  eight per-worker `FramePool`s, each allowed six BGRA pictures. Ceiling **398 MB at 1080p / 708 MB
  at 1440p / 1.59 GB at 4K**, and C5's idle trim freed the timeline but **not** these. The realistic
  idle retention after a busy session was one to three pictures per worker — **133–200 MB at
  1080p** — which was the largest recoverable block in the product. The sender's scratch (§13) and
  the per-source capture pools (§13.5) are the same pattern and are still open.
* The biggest avoidable item **in the 353 MB itself** is the pair of always-allocated BGRA readback
  slots: **29.5 MB at 1440p / 66.4 MB at 4K**, allocated at compositor construction even when no
  consumer reads BGRA, and missing from the `vram` gauge.

## 1. What was measured (and how)

A VMMap-class tool is not installed (`vmmap`/`procdump`/`procexp` absent; `wpr.exe` exists but WPA,
which reads its trace, does not). So the numbers below are: (a) an existing dev-profile binary
sampled from outside with `Get-Process`, and (b) exact arithmetic from the allocating code.

The `render_bench.exe` already in `target\debug\examples` (built 22:40, before another lane began
editing `ferrous-engine/src/lib.rs` at 23:00) was run **directly**, never through cargo. Sampling
was `WorkingSet64`/`PrivateMemorySize64` every 200 ms; the runs were sequential and no other bench
process was in the process list when the 4K arm started. Dev profile means
wgpu enables `InstanceFlags::debugging()` (`wgpu-types-30.0.2/src/instance.rs:268-274`), which loads
the D3D12 debug layer and GPU-based validation — **these numbers are an upper bound, not a release
measurement**.

| run (dev profile, 32 logical / RTX 4070 Ti SUPER) | wall | max WS | max private | threads | shape |
|---|---|---|---|---|---|
| `render_bench 2 cpu light` | 2 s | **89.4 MB** | 131.7 MB | 93 peak | CPU compositor, no GPU device |
| `render_bench 3 gpu light` | 3 s | **450.8 MB** | 677.3 MB | 63 | D3D12 device, 720p canvas, 16 MB VRAM |
| `render_bench 3 gpu 4k` | 3 s | **834.7 MB** | 1,061 MB | — | 4K base, 1080p compose, BGRA readback 1.02/frame, recording output |
| 1.1.6 idle soak (`RUN-HANDOFF:115-116`) | 10 min | **353.2–353.6 MB** | 573.0–574.7 MB | 65→63 | egui shell, default profile (Auto renderer, GPU preview on), no source |

Two derived facts matter more than the absolute figures:

* **GPU − CPU = +361.4 MB WS / +545.6 MB private** for creating the device and its buffers at 720p.
* **private − WS is ~226 MB in both GPU arms**, and **220 MB in the 1.1.6 app**, while the CPU arm
  is 42 MB. A fixed, non-resident GPU/driver commit is present in every GPU process on this box.

Modules resident in the GPU arm at the 2 s sample (mapped image size, not resident bytes; working
set is per page and cannot be split by module without VMMap):

| module | mapped | role |
|---|---|---|
| `nvgpucomp64.dll` | 110.3 MB | NVIDIA shader/PTX compiler |
| `nvwgf2umx.dll` | 88.6 MB | NVIDIA D3D12 user-mode driver |
| `dxcompiler.dll` (VulkanSDK) | 20.8 MB | DXIL compiler, loaded in the debug path |
| `nvppex.dll` | 7.2 MB | NVIDIA post-processing |
| `D3D12SDKLayers.dll` | 4.6 MB | **debug only** — absent in a release of the shell |
| `D3D12Core.dll` / `d3d12.dll` / `dxgi.dll` | 3.4 + 0.1 + 1.2 MB | D3D12 runtime |
| `d3d11.dll`, `nvldumdx.dll`, `RTSSHooks64.dll` | 2.4 + 0.8 + 2.4 MB | capture/overlay runtime |

So a D3D12 process on this machine maps **~250 MB of driver/runtime images** before any of our
textures. In release the debug layer and its compiler go away, but `nvgpucomp64` and `nvwgf2umx`
remain: the app's 353 MB cannot be brought near the 89 MB CPU figure without leaving D3D12.

## 2. The composition of the idle 353 MB (1440p, GPU preview)

Sizes at 1440p: one BGRA picture = 2560 × 1440 × 4 = **14.75 MB** (14.06 MiB). At 1080p = 8.29 MB;
at 4K = 33.18 MB.

| # | holder | MB @1440p | confidence | why resident | freeable? |
|---|---|---|---|---|---|
| 1 | D3D12 + NVIDIA UMD + wgpu device, command/descriptor heaps, windows' swapchain | ~250 (220–300) | **derived** from the +361 MB measured delta and the ~220 MB non-resident commit; not split by VMMap | every D3D12 app; the window itself is wgpu | only by leaving D3D12 (CPU renderer = 89 MB here, but loses GPU preview, zero-copy, in-process NVENC) |
| 2 | App + engine heap, code, stacks, handles | ~90 (60–130) | **measured floor**: 89.4 MB for the engine alone, dev profile; the egui shell adds UI | the program | no |
| 3 | BGRA readback slots, 2 × padded canvas (`gpu.rs:4450-4452`) | **29.5** | measured formula | allocated at construction; used only if a BGRA consumer exists | **yes** — allocate on first `set_bgra(true)`; at 1440p saves 29.5 MB |
| 4 | Fonts + glyph atlas + egui vertex/index buffers | 6–12 | derived: font files 3.5 MB, atlas starts 1.05 MB and doubles, buffers double | UI text and geometry | atlas and buffers only shrink on resize; not worth it |
| 5 | Log queue, audio queues, scenes/settings, page tables, TEBs | ~4–8 | derived (see §2.2 and §6) | normal operation | bounded |
| 6 | Undo history | 0 for a default project; up to ~50 for a 500-item project | `AUDIT-PERSISTENCE.md:243,314` | editor undo | byte-cap it |

Sum of rows 3–6 ≈ **40–50 MB**; rows 1–2 ≈ **310–340 MB**. That is the whole 353 MB. The 359 MB
figure is the same composition a few MB higher (different run/profile).

### 2.1 What the `vram` gauge does and does not count

`PipelineCounters::vram_bytes` sums encoder pools, the NV12 ring/targets, spare conversion buffers,
canvas-shaped targets (canvas, CPU-preview target, transition scratch/mask), the prefix/filter
cache and live source textures (`gpu.rs:4800-4918`). It **does not count**:

* the two `Slot.bgra` readback buffers — `map_buffer(..., padded_row * height)` each
  (`gpu.rs:4450-4452`, `:8702-8709`), so **29.5 MB at 1440p / 66.4 MB at 4K** are invisible;
* the CPU `Vec`s handed back as frames: `Renderer`'s `FramePool` (up to six canvas pictures,
  `ferrous-render/src/lib.rs:62`, `frame.rs:180`) and the per-capture/per-decoder pools;
* wgpu's transient upload staging (one buffer per `write_texture`, freed at submit —
  `wgpu-core-30.0.2/src/device/queue.rs:994-1032`).

That is the direct answer to "the `vram` counters are GPU-side only — what does the process hold for
them?": two canvas readbacks plus every pooled CPU frame plus the in-flight upload buffers.

### 2.2 The items the brief asked about, explicitly

**Scene and settings copies at rest.** `SceneCollection` is metadata only — `SourceConfig` stores
paths and ids, never pixels (`ferrous-core/src/scene.rs:12-71`). At rest there are **three live
copies**: the app's `self.scenes`, `Shared.scenes` (an `Arc` the render loop pointer-copies, not
deep-clones, `ferrous-engine/src/lib.rs:2141-2149`), and `History::base`; plus up to **100 undo
snapshots** (`app/src/history.rs:9`) and a redo stack that is empty until an undo. A 500-item
collection is ~0.5 MB serialised, so the history ceiling is ~50 MB; a default project is far under
1 MB. `Settings` has four live copies — `Engine.settings`, the app's `self.settings`, the Settings
window's draft and its baseline (`app/src/settings_diff.rs`) — plus a transient clone on Apply/save;
each is tens of KB, so the whole set is **<1 MB**. The settings window's baseline is a JSON document
of the same order, not a second engine.

**egui internals.** The glyph atlas starts at **8192×32×4 = 1.05 MB** and doubles its height as
glyphs need it (`epaint-0.37.0/src/text/glyph_atlas.rs:221-224,266-274`); the three font files the
app loads are 1.77 + 0.90 + 0.43 MB (`app/src/fonts.rs:25-35`). The galley cache is cleared every
frame (`text/galley_cache.rs:249`), so it does not grow. The tessellator's meshes are per-frame
data; egui-wgpu keeps persistent vertex/index buffers that **double** when they grow
(`egui-wgpu-0.37.0/src/renderer.rs:1018-1069`), so their steady size is ≤2× the largest frame's
geometry (single-digit MB at 1440p, not hundreds). The texture manager stores only size/options, not
pixels (`epaint-0.37.0/src/textures.rs`); the preview texture is GPU-side and, with GPU preview, no
CPU `ColorImage` survives the upload.

**Logs and diagnostics.** The log is an async bounded queue of 4096 formatted lines, max 16 KiB each
— 0.6 MB typical, 64 MB only if every queued line were maximal (`ferrous-engine/src/logging.rs:40-43`);
the file itself lives on disk. The perf line is a `String` formatted on demand
(`ReceiverStats::stats_line`, `gpu.rs::PipelineCounters::line`), not a ring. The crash reporter reads
the bounded log tail and writes a small text file. The one large transient is a diagnostics save,
which builds a zip of settings + up to two 8 MB logs in memory (~20–40 MB) and drops it after writing.

**Threads.** The app soak measured **63–65** threads; the GPU bench 63, the CPU bench up to 93
(rayon's pool). The known spawners are the render loop, the audio mix/analysis/device threads, one
capture thread per source, a Link sender's 14 JPEG workers + orderer/dispatcher/encoder/accept, a
Link receiver's 8 decode workers + presenter/reader/audio/pinger, plus eframe/wgpu and the update/tray
workers. Rust's default stack is 2 MiB **reserved** and committed on demand: 64 threads reserve
~128 MB of address space but only the touched pages are resident — the CPU bench's 89 MB with 93
threads proves stacks are not the 353 MB.

## 3. The latent holders (zero in the idle 353, hundreds in a working session)

All numbers are exact per-picture arithmetic; "trigger" says what creates them. They are not in the
353 MB because the soak has no source and no Link.

| holder | @1080p | @1440p | @4K | trigger | free when idle? |
|---|---|---|---|---|---|
| **Link receiver: 8 JPEG workers × `FramePool` (6 pictures each)** | **398 MB** ceiling | **708 MB** | 1.59 GB | any JPEG Link; pools never shrink | **yes** — the C5 idle gate stops decode but leaves the pools full |
| **Link sender: 14 JPEG workers × (planar + JPEG scratch)** | **87 MB** | **155 MB** | **348 MB** | any JPEG Link sender; every worker that ever took a job keeps its scratch | **yes** — free after N seconds without a job |
| Link receiver timeline (cap+1, up to 33) | 273 MB | 487 MB | 1.10 GB | a drawn Link; adaptive cap and C5 trim to 1 when undrawn | already trimmed idle (C5) |
| Link lossless decoder scratch (2 pictures, `codec.rs:466-480`) | 16.6 MB | 29.5 MB | 66.4 MB | a lossless Link | released with the session, not on idle |
| Link `BodyPool` (~3×workers+1 bodies, grown to largest record) | 10–20 MB @q92 | 15–28 MB | 43–100 MB | any Link; bodies are recycled, never shrunk | yes, drop after idle |
| Capture readback: staging texture + `FramePool` (6 pictures) per source | 49.7 + 8.3 = 58 MB | 88.5 + 14.7 = 103 MB | 199 + 33 = 232 MB | a capture source with a CPU consumer (Link sender, FFmpeg output, CPU preview) | yes — clear stale buffers |
| `Renderer` BGRA pool (6 composed pictures) | 49.7 MB | 88.5 MB | 199 MB | any BGRA output/read-back; empty while GPU preview is shared | yes |
| Compositor NV12 pool (6 frames, `gpu.rs:8294`) | 18.7 MB | 33.2 MB | 74.6 MB | an NV12 CPU consumer | yes |
| 4K upload staging (1–3 in flight × 33 MB) | — | — | 33–99 MB transient | a 4K CPU source at 60 fps | freed at submit; no persistent belt in wgpu 30 |
| Undo history (100 snapshots × collection) | up to 50 MB for 500 items | same | same | editor use | byte-cap |
| Qt shared-preview ring (3 × canvas) | 25 MB | 44 MB | 99 MB | **Qt shell only**; the egui shell does not request it | VRAM/commit, not WS |
| Link GPU ring (4 × NV12) | 12.4 MB | 22.1 MB | 49.8 MB | a hardware Link with GPU frames on | VRAM, off by default |
| Diagnostics bundle (2 logs + crash reports + zip) | 0 idle; up to ~40 MB while writing | | | Help → Save diagnostics | after the save |

The engine soak with a Link averaged **882–909 MB** working set (`AUDIT-LINK-FULL.md:52`). That is
the idle 353 MB plus roughly the sender scratch + receiver pools + capture/timeline above; the
arithmetic is consistent, which is why the Link rows are the place to look for hundreds of MB.

## 4. The Link/JPEG path after C6/C11 — what is retained at idle

The prompt asks the right question: today's C6/C11 work retained buffers deliberately. Here is the
idle footprint of what they retained, at 1080p unless stated.

* **C11 `BodyPool`** (`receiver.rs:3129-3155`, read by `FrameReader` at `:3250-3268`): an unbounded
  crossbeam channel of `Vec<u8>` record bodies, moved reader → decode job → back. The number of
  distinct bodies is peak concurrency, not one per frame: reader 1 + job queue `workers*2` (16 at 8
  workers) + workers 8 + a finishing decode ≈ **25**. Each grows to the largest record and is never
  shrunk. At 1440p q92 (~0.6–1.0 MB/picture on real content, up to 1.04 MB on the synthetic bench at
  1080p) that is **15–28 MB**; at 4K lossless with one worker it is **~4 bodies × ~25 MB = 100 MB**.
  The 2×workers+2 figure is the queue plus a couple; the real bound is ~3×workers+1.
* **C6 `LosslessDecoder`** (`codec.rs:466-480`): exactly two pictures, the XOR reference and the
  decompress target, swapped per frame and never shrunk. **2 × frame = 16.6 / 29.5 / 66.4 MB**.
* **The JPEG decoder's `FramePool`** (`codec.rs:257-264`): **per worker**, six buffers
  (`frame.rs:180`). This is the one C11's "pooled frames" left behind. With 8 workers the pool set
  is **48 pictures**: 398 MB at 1080p, 708 MB at 1440p. In steady state each worker only has one or
  two of its own pictures alive in the timeline, so the *typical* high-water is 2–3 per worker
  (**133–200 MB at 1080p**), but a burst that fills the timeline to its 32-picture cap reaches the
  ceiling. The audit already named this: "the 398 MB is a *ceiling*" (`AUDIT-LINK-FULL.md:930-936`).
* **C5's idle trim** (`receiver.rs:1149-1174`) keeps one timeline picture and stops handing pictures
  to the workers once nothing draws the source (`IdleGate`, `:954-998`). It does **not** call
  `FramePool` and does not clear a decoder. So the idle footprint after a busy JPEG Link is the
  workers' pools plus the bodies plus one timeline picture: **~150–230 MB at 1080p in practice,
  up to ~420 MB at the ceiling**, not the 8 MB the timeline trim suggests.
* **The sender half** is larger and more deterministic: 14 JPEG workers on a 16-thread background
  CCD (`sender.rs:1524`, `AUDIT-LINK-FULL.md:79`), each with its own `JpegEncoder` (`sender.rs:1543`).
  The encoder keeps a planar YCbCr `Vec` and a compressed `Vec` sized to `tjBufSize`
  (`codec.rs:108-111,138-145`). At 4:2:0 that is 1.5 + 1.5 bytes per pixel = **11.06 MB per worker
  at 1440p**, **155 MB total**; 87 MB at 1080p; 348 MB at 4K. A 4:4:4 link doubles it (310 MB at
  1440p). Unlike the receiver pools this is not a ceiling: after a few seconds every worker has
  encoded at least one picture, so all 14 scratch buffers are full and stay full until the Link
  stops.

So the answer to "what is the idle footprint now?" is: **the timeline went down to one picture, but
the pooled pictures did not** — one to three pictures per decode worker, plus every sender worker's
two scratch planes, plus the record bodies. That is where a Link's hundreds of MB live.

## 5. Ranked findings

Ranked by recoverable MB and likelihood of being resident. "Cost to drop" is the price of the
re-allocation on the next picture.

| rank | finding | recoverable | where | cost to drop |
|---|---|---|---|---|
| **1** | **Receiver `FramePool` per worker**: 8 × 6 pictures, never shrunk; C5 does not clear it | **133–200 MB typical, 398 MB ceiling @1080p; 708 MB @1440p** | `codec.rs:257-264`, `receiver.rs:3559`, `frame.rs:180` | one 8–15 MB alloc + first-touch per worker on the next picture: **0.5–1.5 ms/frame** (C6 measured page-fault cost) |
| **2** | **Sender JPEG scratch per worker**: 14 × (1.5 + 1.5 B/px), always full while a Link runs | **87 / 155 / 348 MB** @1080p/1440p/4K | `sender.rs:1524,1543`, `codec.rs:108-145` | one planar + one jpeg alloc (~1–3 ms) on the next burst per worker |
| **3** | **BGRA readback slots always allocated**, and absent from the `vram` gauge — **landed 2026-12-09 (#25): lazy, and printed as `host readback`; measured private-byte saving is ~0 MB, because the 208 B timestamp reads already commit the 64 MiB host-visible block (capacity freed, not commit)** | **16.6 / 29.5 / 66.4 MB** | `gpu.rs:4450-4452`, gauge `:4800-4918` | allocate at first BGRA request: a few ms at output start, none per frame |
| **4** | **Capture `FramePool` per CPU-read source**: 6 pictures + one staging texture | **58 / 103 / 232 MB** per source | `wgc.rs:343-410`, `dxgi.rs:872-940`, `frame.rs:180` | one frame alloc at the next capture; **<1 ms** |
| **5** | **Undo history**: 100 full collection snapshots, no byte cap | up to **50 MB** for a 500-item project | `app/src/history.rs:9`, `AUDIT-PERSISTENCE.md:243` | none (just fewer undos) |
| 6 | `Renderer` BGRA pool of 6 composed pictures | 50 / 88 / 199 MB | `ferrous-render/src/lib.rs:62,988-992,1054` | one compose buffer at next frame |
| 7 | 4K upload staging in flight (2–3 × 33 MB) | 33–99 MB transient | `wgpu-core/.../queue.rs:994-1032` | none; it is already transient (no persistent belt in wgpu 30) |
| 8 | `BodyPool` record bodies | 15–28 MB @1440p, ~100 MB @4K lossless | `receiver.rs:3129-3155` | one allocation on the next record |
| 9 | Timeline held pictures | up to 273 MB @1080p, but adaptive + C5 | `receiver.rs:836-848,1149` | already bounded; do not raise the cap |
| 10 | Fonts/atlas/egui buffers | 6–12 MB | `epaint/.../glyph_atlas.rs:221`, `app/src/fonts.rs` | not worth it |

**Single biggest avoidable item: rank 1, the receiver's per-worker pooled pictures.** It is the
only holder whose ceiling is measured in *hundreds* of MB per Link and that survives the idle gate
that was written to release memory. The sender scratch (rank 2) is the larger *guaranteed* number
while a Link is actually sending, but it is bounded by the 14 workers and disappears with the Link;
the receiver pools persist because a worker lives for the session.

**At rest with no Link** (the measured 353 MB) the biggest avoidable item is rank 3: the two BGRA
readback slots, 29.5 MB at 1440p. It is unconditional, it is not in the gauge, and the app uses it
only when a CPU consumer asks for BGRA.

## 6. Necessary, verified — do not "optimise" these

| thing | size | why it is legitimate |
|---|---|---|
| Persistent canvas texture | 14.06 MiB @1440p (VRAM) | the composition target; released automatically when neither canvas is in use (`gpu.rs:5119-5195`) |
| Window/preview texture | one texture (VRAM) | the preview samples the compositor's own texture; no CPU copy with GPU preview (`app/src/app/preview.rs:279-323`) |
| Encoder pools / NV12 ring | in the `vram` gauge | required for zero-copy NVENC; 3 BGRA slots + NV12 ring per group |
| Two readback slots | 2 × canvas | required *when* BGRA is read; the finding is that they are allocated unconditionally, not that they exist |
| `FramePool` at high-water | 1–3 pictures in flight | zero-alloc steady state; the finding is the *cold* buffers beyond the in-flight count |
| Lossless decoder's two pictures | 2 × frame | a delta chain cannot decode without the reference and the target |
| Undo history | ≤100 snapshots | the feature; cap by bytes rather than removing it |
| Font atlas | 1.05 MB initial (8192×32×4), doubles with glyphs | text; grows only with new sizes/glyphs |
| Log queue | 0.6 MB typical, 64 MB absolute cap (4096 × 16 KiB) | async writer, drop-on-full, never blocks the render thread (`logging.rs:40-43,99`) |
| Thread stacks | 63–65 threads; 2 MiB reserved each = ~128 MiB reserve, **~1–4 MB resident** | only touched pages count; the reserve is not RSS. The CPU bench peaked at 93 threads and 89 MB total, which shows stacks are not the driver |
| Audio | <1 MB (capture cap 384 KB/channel, mix scratch ~30 KB, loudness queue ~245 KB) | `ferrous-audio/src/lib.rs:455,1906`; not a memory consumer |
| Scene/settings clones | <1 MB for a default project; 3 live copies + history | `Shared.scenes: Arc<SceneCollection>` is pointer-copied per frame (`ferrous-engine/src/lib.rs:2141-2149`); `SourceConfig` stores paths, not pixels (`scene.rs:12-71`) |
| GPU/driver stack | ~220–300 MB | the cost of D3D12 on this driver; the CPU renderer measured 89 MB but loses GPU preview, zero-copy NVENC and GPU capture |

Cross-check that the stack is not a leak: `private − working set` is **220 MB in the app**, **226
MB** in both GPU bench arms and **42 MB** in the CPU arm. It is the same fixed GPU commit each time,
and it did not grow across the 10-minute idle soak (WS 353.2→353.6, private 573.0→574.7).

## 7. If one row is dropped when idle, what it costs

* **Receiver pools** — `FramePool::take` on the next picture allocates a fresh `vec![0u8; len]` and
  the decode writes every byte. C6's measured cost for a fresh 8.29 MB buffer is **0.5–1.5 ms**
  (page faults dominate). Dropping six cold buffers per worker costs nothing until the worker
  decodes again; a still/un-drawn Link never does. The first picture after resume is one frame late
  at worst.
* **Sender scratch** — `Vec::resize` on the next encode touches the new pages; ~1–3 ms per worker for
  11 MB at 1440p, amortised over the first burst. A static scene encodes ~1 picture/s, so 13 of 14
  workers could hold no scratch at all.
* **Readback slots** — allocating two wgpu buffers at the first `set_bgra(true)` is a `create_buffer`
  pair (µs to a few ms) once, at output start; no per-frame cost.
* **Capture pool** — one frame allocation at the next accepted frame; <1 ms.
* **Undo history** — no runtime cost; the user loses older undo steps.

## 8. Qt-shell note (not measured here)

The Qt shell adds a second graphics stack: Qt's D3D11 RHI for the window plus the engine's wgpu
D3D12 device. It can also request the 3-slot shared-preview ring (44 MB at 1440p) that the egui shell
does not, and WebView2 runs its page in separate processes (not in the shell's RSS). The engine
buffers in §3 are identical. The retired-ring keeper (`gpu.rs`, documented in
`docs/archive/wip/leak/ANALYSIS.md:99-130`) can pin a whole D3D12 device per stuck generation; it is a Qt
finding, not part of the egui 353 MB.

## 9. Not measured, and why

* **No VMMap-class split.** `vmmap`, `procdump` and `procexp` are not installed; `wpr.exe` exists but
  WPA does not. The driver/resident split in §2 is therefore derived from the measured GPU-minus-CPU
  delta and the constant private−WS, not page-attributed.
* **No app launch**, so launch → add a source → open a dock → start a stream deltas are not measured.
  The structural answer is §3: adding a CPU-read 1440p capture adds up to 103 MB, a JPEG Link adds
  155 MB (sender) or 133–200 MB typical (receiver), and opening a dock changes no large allocation
  except a source view texture.
* **The GPU bench is dev profile** and loads `D3D12SDKLayers` + GPU validation, so 451 MB is an upper
  bound on the driver stack. A release A/B was forbidden.
* **The 4K row is not a clean canvas-size A/B**: it has a moving 4K source and a recording output,
  which is why it is +384 MB over the 720p row rather than the ~40 MB the canvas/readback arithmetic
  predicts. It is used only as "4K BGRA multiplies everything".
* **Actual per-worker pool occupancy after a real Link session** is not sampled. The audit's own
  instrument (`tools/link-idle-check.ps1`) measures the working-set drop but explicitly reports
  UNMEASURED when the OS retains pages; the counters show idle skips but not pool bytes. The 133–200
  MB typical figure is derived from the timeline cap / worker count, and the ceilings are exact.
* **No code or test was added.** The planned harness (below) could not be compiled under the
  stop-build instruction, so it would have been unverified; nothing was written outside this file.

## 10. Reproduce / the harness that was not added

For later, when builds are allowed. The clean measurements used here:

```powershell
# dev profile; sample from outside without touching the binary
$exe = "target\debug\examples\render_bench.exe"
$p = Start-Process $exe -ArgumentList @("3","gpu","light","--warmup","0") -PassThru
$max = 0
while (-not $p.HasExited) {
  $q = Get-Process -Id $p.Id -ErrorAction SilentlyContinue
  if ($q -and $q.WorkingSet64 -gt $max) { $max = $q.WorkingSet64 }
  Start-Sleep -Milliseconds 200
}
"{0:N1} MB" -f ($max/1MB)
```

Repeat with `cpu` for the floor. The module table comes from `(Get-Process -Id $p.Id).Modules`.

A small test that pins the Link arithmetic without a build would construct one `JpegDecoder` per
worker, decode `6 × workers` pictures of a 1080p/1440p fixture while holding every result, print
`sum(capacity)` per pool and `scratch_capacity()`, and sample the process working set before/after.
It belongs in `crates/ferrous-link/tests/` (private `BodyPool`/`Timeline` are not reachable from an
integration test; the decoders and `ferrous_core::FramePool` are). It would verify the 398 MB ceiling
and the two-buffer lossless scratch; it would **not** change the recommendations above.

## 11. What to change, in order (small and reversible)

1. **DONE (2026-12-08) — release the receiver's idle pools on the C5 idle transition.** The JPEG
   pool and planar scratch, the record bodies, the lossless pair, the BGRA conversion cache and the
   native stream pool. At 1080p the measured run freed **190.8 MB of pooled BGRA (23 pictures) +
   24.9 MB of planar scratch + 2.21 MB of bodies** in one idle window; see §12.
2. **Cap `FramePool` by bytes, not only by count** (2 pictures per worker instead of 6). The audit's
   own lever (`AUDIT-LINK-FULL.md:949-950`); saves up to ~250 MB at 1080p without waiting for idle.
3. **Release the sender worker's scratch after N seconds without a job** (or shrink the worker set on
   a static scene). Saves 87–348 MB while a Link is up. **Design in §13; blocked on `sender.rs`
   (another lane's uncommitted work), so not patched.**
4. **Allocate the BGRA readback slots on first `set_bgra(true)`**, and report them as **host
   read-back** — *not* in the `vram` gauge, because `map_buffer` makes them `COPY_DST | MAP_READ`
   host memory. **Landed 2026-12-09 (#25).** Saves 16.6–66.4 MB of allocation *capacity*; the
   measured process private-byte saving is ~0 MB, since the 208 B timestamp reads already commit the
   allocator's 64 MiB host-visible block (`AUDIT-SUMMARY` #25, `REBUILD-PROGRESS.md` 2026-12-09).
5. **Byte-cap the undo history** (e.g. 64 MB) instead of 100 snapshots. Bounds a large project.
6. **Trim capture/`Renderer` pools on the same idle edge** as (1).

None of these changes a pixel, a counter's meaning or a §7 invariant. Each is a re-allocation on the
next picture, measured in milliseconds, in exchange for the hundreds of MB that the retained pools
are holding at rest.

## 12. Follow-up implemented: the receiver's idle release, every pool

**What is released and when.** The receive loop already computes the idle state once per arriving
record (`!stats.awaiting_picture() && timeline.trim_idle()`). On the **edge** into that state
(`was_idle` false→true) it now:

* sends one token to each decode worker's own release channel (no second timer; the gate is still
  C5's), and
* clears the two session-owned caches (the BGRA conversion cache, the record bodies), and
* flips the shared `idle_now`, which the native stream decoder reads between access units.

The timeline trim is untouched. Each holder was classified before release, because the rule from the
last round is not the same for a pool of `Arc`s and for a decoder's working buffer:

| holder | kind | released by | safe because | 1080p |
|---|---|---|---|---|
| `JpegDecoder::FramePool` | pool of `Arc<Vec<u8>>` | per-worker token, between jobs | a picture a consumer holds stays alive; the pool forgets its reference | **398 MB** ceiling (8 × 6) |
| `JpegDecoder::planar` | **working buffer** (owner-only) | per-worker token, **between jobs** | only the worker's next decode uses it; it is re-grown | **24.9 MB** (8 × 3.11) |
| `BodyPool` bodies | owned `Vec<u8>` channel (never shared) | the reader, every idle record | a body in the free channel belongs to no read and no decode; a job's body is not in it | **8–25 MB** |
| `LosslessDecoder` prev + buf | **working pair** (owner-only) | per-worker token, **only while `idle_now`** | the existing gate already asks for a keyframe on resume; dropping `prev` cannot break a chain that is being skipped | **16.6 MB** |
| `LinkReceiver::bgra` cache | one `Arc` copy | session idle edge | a consumer's clone keeps its pixels; the next `latest_frame` reconverts | **8.3 MB** |
| native stream `FramePool` | pool of `Arc` NV12 pictures | the native thread, between access units, via `idle_now` | published pictures are `Arc`'d in the timeline; a buffer being decoded is not between AUs | **18.7 MB** |

The two **working-buffer** rows are the ones the Arc rule does *not* cover: `planar` and the
lossless pair are never shared with a consumer, so they are dropped only where no decode can hold
them — the worker's release token is handled in the select loop **between jobs**, and the native
pool is cleared at the top of the access-unit loop. The lossless release additionally checks
`idle_now` at the moment it runs: a token that arrives after the resume (the worker was mid-decode)
is ignored, so it can never pull `prev` from under the keyframe that just rebuilt it.

**Visibility.** `ReceiverStats` gained, besides the §12 pool counters: `decoder_scratch_bytes_released`
(planar), `decode_bodies_released` / `decode_bodies_bytes_released`, `lossless_frames_released` /
`lossless_bytes_released`, `bgra_cache_bytes_released`, `native_pool_frames_released` /
`native_pool_bytes_released`, plus the existing current gauge. The `stats_line` segment is:

```
decode pools 3 pics / 24.9 MB now, released 8 (30 pics / 248.8 MB), reacquired 1, scratch 24.9 MB,
bodies 19 (2.2 MB), lossless 0 (0.0 MB), bgra 0.0 MB, native 0 (0.0 MB)
```

Pictures are the primary count for the pools; bytes are reported for all of them because the
footprint is what this document is about.

**Measurement (real sender ↔ receiver, 1080p, eight JPEG workers).**
`tests/link_e2e.rs::an_idle_1080p_jpeg_link_releases_pools_bodies_and_decode_scratch` warms 8 workers
for 3 s, stops polling for 1.8 s while the sender keeps producing (the gate steps on arriving
records), then resumes; a second phase switches to NV12 decode to warm and release the planar
scratch. Measured on this box:

| metric | measured |
|---|---|
| pooled BGRA gauge when polling stopped | **66.4 MB** |
| pictures released after the 1 s gate | **23** |
| BGRA bytes released | **190.8 MB** (= 23 × 8,294,400 B, exact) |
| record bodies drained | **19 / 2.21 MB** |
| `planar` released in the NV12 phase | **24.9 MB** (all 8 workers × 3,110,400 B) |
| first poll after resume | **0.00 ms** (the kept timeline picture) |
| first *new* picture after resume | **26.47 ms** (one 30 fps period; re-alloc inside it) |
| pictures re-acquired | **1** (the worker that decoded first) |

The 23 released are more than the 66.4 MB gauge at the moment polling stopped: the consumer stops
first and the gate fires one second later, so that second of pictures fills the pools further and the
release drops all of it. The assertion is on the **pool's own bytes**, not the process working set —
at this size the allocator/OS may retain the pages, which is why the audit's C5 treats a working-set
drop as UNMEASURED; `FramePool::clear`'s return is exact.

**Lossless (the working-pair row).**
`an_idle_lossless_link_releases_the_decoder_pair_and_resumes_exact` warms a lossless link, idles it
past the threshold, and asserts the reference + target were released (**0.46 MB, 2 buffers** at
320×180) and that the resume is **exact**. The resume took **139.2 ms** — the WANT_KEY round trip the
gate always pays on a lossless pause; releasing the pair adds no new delay, because the gate was
already waiting for that keyframe.

The original 320×180 JPEG test still reports **30 pictures / 6.9 MB** released, first poll 0.00 ms,
first new picture 16.34 ms.

**Gates run** (all from the repo root):

```text
cargo check -p ferrous-link                                         Finished
cargo test  -p ferrous-link                         162 unit + 19 e2e passed, 0 failed
cargo clippy -p ferrous-link --no-deps --all-targets -- -D warnings Finished
cargo fmt -p ferrous-link -p ferrous-core -- --check               clean
```

**Files touched:** `crates/ferrous-core/src/frame.rs` (pool introspection + `clear`),
`crates/ferrous-link/src/codec.rs` (pooled/planar release, `LosslessDecoder::release_scratch`),
`crates/ferrous-link/src/receiver.rs` (stats, per-worker channels, idle edge, body drain, bgra
cache, session reset), `crates/ferrous-link/src/native.rs` (idle flag + pool clear between AUs),
`crates/ferrous-link/tests/link_e2e.rs` (the 1080p and lossless tests). No file in `app/`, `render/`,
`engine/`, `capture/` or `output/` was edited, and `sender.rs` was not touched.

**The sender's scratch is still open** (§13). The receiver's signal is about "nobody draws this
source"; the sender has clients and a static scene still produces REPEAT records. Its analogue is "no
JPEG job dispatched for 1 s" in the dispatcher, which needs the same per-worker channels and a
`JpegEncoder::release_scratch()` that drops (not just clears) the planar and JPEG `Vec`s: **87 / 155 /
348 MB** at 1080p/1440p/4K while a Link is up but static.

## 13. The sender's scratch, and every other pool that survives idle (design, 2026-12-08)

**Patch status: not written.** `crates/ferrous-link/src/sender.rs` is still modified by another lane
(`git status`: `M`, +42/-13 at the time of this survey), so this is the design plus the inventory the
owner asked for. The receiver's release is already in and verified (§12); the sender change is the
same shape and is specified below so it can land in one piece when the file is free.

### 13.1 The signal: "the dispatcher has had no JPEG job to dispatch for 1 s"

The dispatcher is the thread that owns the JPEG job queue (`sender.rs:1640-1705` for the JPEG arm;
it wakes on every `push_frame` and either pushes a job or sends a `REPEAT`). It is the only place
that knows whether a *picture* is being encoded. The signal is local to it:

```rust
let mut last_job: Option<Instant> = Some(Instant::now()); // session start; scratch is empty anyway
let mut was_idle = false;
// on every dispatcher wake (not a timer):
let idle = last_job.is_none_or(|t| t.elapsed() >= IDLE_AFTER_US); // 1 s, the receiver's constant
if idle != was_idle {
    was_idle = idle;
    if idle { for tx in &release_txs { let _ = tx.try_send(()); } }
}
// when a job is actually pushed to the worker queue:
last_job = Some(Instant::now());
was_idle = false;
```

**Which counter.** Not `frames_skipped` (an overloaded encoder still dispatches), not
`frames_static_skipped` (it counts REPEATs, which never touch the scratch), and not a timer: the
dispatcher's own `last_job` instant, updated **only when a JPEG job is pushed**.

**Threshold.** `IDLE_AFTER_US` = 1 s, matching the receiver. It is safe today because a static JPEG
link sends `REPEAT`, not a job (`sender.rs:1667,1722`), and the 1 s `STATIC_REFRESH`
(`sender.rs:870`) is the in-process encoder's cadence, not a JPEG job. If a future path ever encodes
the static refresh, the threshold must become 2 × `STATIC_REFRESH` (2 s) or the refresh must be
excluded from `last_job`; that is the one condition to keep in the comment.

**What rescinds it.** Any of these pushes a job and therefore updates `last_job` in the same tick:
a changed/new picture; a join refresh when a client connects (`sender.rs:893-896,1684`); a
forced keyframe; a codec/quality change that forces a refresh. A client **disconnecting** does not
rescind (there is less work, not more); a client **connecting** does, via its join refresh.

**Why a slow but live stream cannot fire it.** A live source dispatches at the source cadence even
when the encoder is slower than real time (C4's newest-wins path still pops and dispatches a job per
wake). If the dispatcher is blocked in `job_tx.send` because all workers are behind, the check is
not running — it cannot fire while blocked. The only state with no job for 1 s is "nothing changed"
(or no clients), which is exactly the state where the scratch is cold. A test must pin both sides:
a static link releases; a 4K120 overloaded live link never does.

**No clients.** The engine skips `push_frame` entirely when `has_clients()` is false
(`ferrous-engine/src/lib.rs:8489-8491`), so the dispatcher does not wake and this signal cannot fire.
Releasing with no clients would need the accept/disconnect bookkeeping (last client gone), which is a
second, separate trigger; it is optional because a Link with no clients has no stream to slow down.

### 13.2 What is released, and what the first post-idle encode costs

`JpegEncoder` (`codec.rs:104-112,138-145,195-201`) holds two grow-only `Vec<u8>`s per worker. Both
are populated on the shipping path (the compositor's GPU YCbCr is split into `planar` and the JPEG is
compressed into `jpeg`); a BGRA-only fallback fills only `jpeg`, so the table is the worst case:

| buffer | 4:2:0 (per pixel) | 1080p | 1440p | 4K |
|---|---|---|---|---|
| `planar` (Y + Cb + Cr for turbojpeg) | 1.5 B | 3.11 MB | 5.53 MB | 12.44 MB |
| `jpeg` (turbojpeg worst case, `buf_len`) | 1.5 B | 3.11 MB | 5.53 MB | 12.44 MB |
| **per worker** | **3 B** | **6.22 MB** | **11.06 MB** | **24.88 MB** |
| **14 workers** (16-thread background CCD, `AUDIT-LINK-FULL.md:79`) | | **87.1 MB** | **154.8 MB** | **348.4 MB** |
| 4:4:4 link (both buffers 3 B/px) | 6 B | 174.2 MB | 309.7 MB | 696.7 MB |

`release_scratch()` must **drop** the allocations, not `clear()` them: `clear()` keeps the capacity,
which is the whole 87–348 MB. `self.planar = Vec::new(); self.jpeg = Vec::new();` (or
`shrink_to_fit`, which is allowed to keep the allocation) — replacing the `Vec`s is unambiguous. The
turbojpeg `Compressor` itself is small and stays; `set_quality`/`set_subsamp` are applied per encode
already.

`LosslessEncoder` (`codec.rs:382-389,429-434,478`) is the second half of the same file and the same
pattern:

| buffer | 1080p | 1440p | 4K |
|---|---|---|---|
| `prev: Option<VideoFrame>` (one picture) | 8.29 MB | 14.75 MB | 33.18 MB |
| 16 × (`diff` n + `packed` max) | 16.59 MB | 29.49 MB | 66.36 MB |
| `lens` (16 × usize) | 128 B | 128 B | 128 B |
| **total** | **24.9 MB** | **44.2 MB** | **99.5 MB** |

Dropping `prev` is **safe and needs no new flag**: the keyframe rule is
`self.prev.is_none_or(|p| shape changed)` (`codec.rs:429-434`), so the next encode is a key by
construction. The receiver's C5 gate already asks for a keyframe after an idle pause
(`IdleGate`/`WANT_KEY`), so the two ends agree; the cost is one keyframe's bytes, not a wrong
picture.

**Post-idle cost.** The first JPEG encode after a release reserves `planar` (allocation, no zeroing)
and `resize`s `jpeg` (allocation + zero-fill): the same order as the receiver's measured 0.5–1.5 ms
for an 8.29 MB first touch — call it **0.5–1.5 ms at 1080p, 1–3 ms at 1440p/4K per worker**. The 14
workers run on separate cores and each pays it on its own first job, so the first burst adds roughly
one such cost to the critical path, not 14 serial ones. The lossless encoder pays one scratch
first-touch (16.6–66.4 MB) plus a keyframe. Nothing is re-decoded and no picture is lost.

### 13.3 Sequencing: a worker mid-encode is never pulled

Use the receiver's shape exactly (`receiver.rs:3595-3600`, worker select at `:3660-3695`):

* One **per-worker** release channel (`bounded::<()>(1)`), not one shared queue: a token must reach
  *that* worker's scratch, and a shared queue lets one worker take two.
* The dispatcher holds `release_txs` and `try_send`s one token per worker on the idle **edge**
  (`was_idle` false→true); a second idle tick sends nothing.
* The worker's loop selects between `wake_rx` (the existing job token) and `release_rx`. The release
  arm runs **only between jobs**, so it cannot observe an encoder borrowed by `encode`; the scratch
  is owned by the worker and touched only in the job arm.
* A job queued at the moment of release: both orders are correct. Release first → the scratch drops,
  the queued wake token is still there, the job pops and re-allocates. Job first → the release token
  is handled after that encode. No wake token is consumed by a release, so no job is lost.
* On teardown, the wake channel closes and the worker exits; if the release channel closes first,
  the same `disconnected` flag as the receiver stops the select from spinning. `release_txs` lives
  until after the workers are told to stop.
* The **lossless** encoder is one `link-encode` thread (`sender.rs:1703-1715`), not a worker pool, so
  it needs no channels at all: the same `last_job` check at the top of its `frames_rx` loop releases
  `prev`/`scratch` inline, between frames. The next encode is a key by the `prev.is_none_or` rule.

### 13.4 Counters (make it observable, not assumed)

`SenderStats` (`sender.rs:562`) gains, mirroring the receiver:

| field | meaning |
|---|---|
| `encoder_scratch_bytes` | current sum across workers (gauge, bytes) |
| `encoder_idle_releases` | idle episodes that released (count) |
| `encoder_scratch_released` | workers that released (count) |
| `encoder_scratch_bytes_released` | bytes they dropped (cumulative) |
| `encoder_scratch_reacquired` | workers that allocated again after a release |

`stats_line` (`sender.rs:747`) appends, next to `frames_static_skipped`:

```
scratch 14 w / 154.8 MB now, released 14 (154.8 MB) in 1 episode, reacquired 1
```

Bytes are the headline here (the cost is the allocation), workers the count; the receiver reports
pictures because its cost is per picture. `sender_link_json` can carry the same fields additively
(the FFI is a separate additive change).

### 13.5 Every pool that survives idle in `ferrous-link`, `ferrous-render`, `ferrous-capture`

Sizes are for a canvas/source-sized picture at that resolution; `host` = process RSS (the 353 MB
question), `VRAM` = GPU/driver memory. "Survives idle" means it stays allocated after the source or
output stops producing, until session/canvas/size teardown. Pools that are **per source** multiply by
the source count — the capture rows are the worst offenders.

| crate | holder | what it holds | 1080p | 1440p | 4K | where | release path today |
|---|---|---|---|---|---|---|---|
| link-rx | `JpegDecoder::FramePool` per worker (`codec.rs:257`) | 8 × up to 6 BGRA | 398 MB | 708 MB | 1.59 GB | host | **idle release added (§12)** |
| link-rx | `JpegDecoder::planar` (NV12 decode scratch, `codec.rs:263`) | 8 × 1.5 B/px | 24.9 MB | 44.2 MB | 99.5 MB | host | **idle release added (§12)**; only populated when `set_nv12_decode` is on |
| link-rx | `BodyPool` (`receiver.rs:3208`) | ~25 record bodies, max record | 8–25 MB | 15–45 MB | ~100 MB (lossless) | host | **idle release added (§12)** |
| link-rx | `LosslessDecoder` prev+buf (`codec.rs:501-505`) | 2 pictures | 16.6 MB | 29.5 MB | 66.4 MB | host | **idle release added (§12)**; guarded by `idle_now`, one keyframe on resume |
| link-rx | `Timeline` queue+current | up to 33, idle 1 | 273 MB / 8 MB | 487 / 15 | 1.10 GB / 33 | host | **C5 trim (works)** |
| link-rx | `LinkReceiver::bgra` cache (`receiver.rs:1369`) | 1 BGRA conversion | 8.3 MB | 14.8 MB | 33.2 MB | host | **idle release added (§12)**; a consumer's clone survives |
| link-rx | native stream `FramePool` (`native.rs:144`) | 6 NV12 | 18.7 MB | 33.2 MB | 74.6 MB | host | **idle release added (§12)**; cleared between access units via `idle_now` |
| link-rx | native AU queue (`native.rs:69`) | 256 × access unit | 3–10 MB | 3–15 MB | 3–26 MB | host | bounded; drains |
| link | GPU ring (sender/rx) | 4 × NV12 | 12.4 MB | 22.1 MB | 49.8 MB | VRAM | session end |
| link-tx | **`JpegEncoder` planar+jpeg** | 14 workers × 3 B/px | **87 MB** | **155 MB** | **348 MB** | host | **none — §13.2/13.3** |
| link-tx | `LosslessEncoder` prev+chunks | 1 picture + 16 chunks | 24.9 MB | 44.2 MB | 99.5 MB | host | none — drop + auto-key (§13.2) |
| link-tx | `MessageWriter.staged` | 64 KiB × client | 0.06 MB | 0.06 | 0.06 | host | none (tiny) |
| link-tx | per-client video deque + orderer | 3 payloads × client | 2–7 MB | 2–7 | 2–7 | host | bounded / drains |
| render | `Slot.bgra` readback ×2 (`gpu.rs:4450`) | 2 BGRA host-visible | 16.6 MB | 29.5 MB | 66.4 MB | host | canvas release/rebuild only — **lazy-allocate** |
| render | `Renderer.pool` (`lib.rs:62`, `frame.rs:180`) | 6 BGRA | 49.7 MB | 88.5 MB | 199 MB | host | canvas/size change only — **idle trim** |
| render | `nv12_pool` (`gpu.rs:8294`) | 6 NV12 | 18.7 MB | 33.2 MB | 74.6 MB | host | cleared when no NV12 consumer |
| render | CPU preview target (`preview_pass`) | 1 preview-sized RGBA (1280 wide ≈ 3.7 MB) | 3.7 MB | 3.7 MB | 3.7 MB | VRAM | canvas release only (survives the preview being turned off) |
| render | source `cache` | 1 texture per source | per source | per source | per source | VRAM | evicted to `spare` when absent |
| render | `spare`/`spare_yuv` (`gpu.rs:2805-2807`) | ≤8 textures / ≤64 MiB | 64 MiB | 64 MiB | 64 MiB | VRAM | canvas release only |
| render | prefix target | 1 canvas | 8.3 MB | 14.8 MB | 33.2 MB | VRAM | canvas release / prefix invalidation |
| render | filter `fx` pool | a few layer targets | layer-sized | layer-sized | layer-sized | VRAM | canvas release only |
| render | transition scratch | 2 canvas + mask (2.25 B/px) | 18.7 MB | 33.2 MB | 74.7 MB | VRAM | kept after a transition; canvas release |
| render | shared preview ring | 3 canvas (only if requested) | 24.9 MB | 44.2 MB | 99.5 MB | VRAM | withdraw/device loss |
| render | multiview sheet ring | 3 × sheet size (while the grid is open) | sheet-sized | sheet-sized | sheet-sized | VRAM | released when the grid withdraws |
| render | NVENC encoder pools | slots/bitstreams | — | — | — | VRAM/driver | output stop |
| capture | WGC `Readback.staging` + `pool` | 1 staging + 6 BGRA | 58.1 MB | 103.2 MB | 232.3 MB | host | size change/stop only — **idle trim** |
| capture | WGC `HandlerState.pool` | 6 BGRA (HDR/CPU) | 49.7 MB | 88.5 MB | 199 MB | host | stop only — **idle trim** |
| capture | WGC held ring | 3 API BGRA surfaces | 24.9 MB | 44.2 MB | 99.5 MB | VRAM | stop/size change |
| capture | WGC copy ring | 4 NV12 | 12.4 MB | 22.1 MB | 49.8 MB | VRAM | stop/size change |
| capture | DXGI `Readback.staging` + `pool` | 1 staging + 6 BGRA | 58.1 MB | 103.2 MB | 232.3 MB | host | size change/stop only — **idle trim** |
| capture | DXGI held/copy rings | 3 BGRA / 4 NV12 | 37.3 MB | 66.3 MB | 149.3 MB | VRAM | stop/size change |
| capture | browser `FramePool` + `rgb` | 6 BGRA + 3 B/px scratch | 55.9 MB | 99.6 MB | 223.9 MB | host | screencast stops at 1 s idle, **buffers stay** |
| capture | FFmpeg source pool | 6 waiting + current | 58.1 MB | 103.2 MB | 232.3 MB | host | source stop only — **idle trim** |
| capture | camera `latest` + `bgra` cache | 2 pictures | 16.6 MB | 29.5 MB | 66.4 MB | host | source stop only |
| capture | media `latest`/`latest_gpu`/`held` | up to 5 + staging | 41.5 MB | 73.8 MB | 166 MB | host | source stop only |

Not survivors, listed so they are not mistaken for the pattern: `last_preview` is taken every render
frame (`gpu.rs:1296-1297`), the `FrameReader` body is one `BodyPool` entry, `MessageWriter` is 64 KiB,
`Scratch`/`last_layers` are per-frame metadata, and `memo` shares the one composed `Arc` with the
pool.

**The pattern the list exposes.** The receiver's six rows are now closed (§12); the same pattern
remains in the sender and in the per-source capture/render pools. The worst multipliers are not the
Link at all: each CPU-read capture source can hold **7 BGRA pictures** (staging + 6 pool) — 103 MB at
1440p — and a scene with four display/browser/media sources can hold **four of them**. The renderer
adds 2 readbacks + 6 pooled pictures, and every one of those is also per compositor (program and
vertical). A single idle-trim rule ("no consumer for 1 s → clear the pool") applied at these sites
recovers the same hundreds of MB the Link did, with the same re-allocation-on-resume cost.

### 13.6 What blocks the sender patch

`sender.rs` carries another lane's uncommitted changes (`git status`: modified; +42/-13), so editing
it now would mix the two. The change itself is small and self-contained:

1. `codec.rs`: `JpegEncoder::release_scratch()` (drop the two `Vec`s) and
   `LosslessEncoder::release_scratch()` (drop `prev`, `scratch`, `lens`); a fresh-allocation count
   for the re-acquire metric. (Allowed; `codec.rs` is clean.)
2. `sender.rs`: per-worker `release_txs`/`release_rx`, the `last_job` edge in the JPEG dispatcher,
   the worker select, the five `SenderStats` fields and the `stats_line` fragment.
3. `tests/link_e2e.rs`: static-link release + live-overload no-release + resume.

No render/engine/capture/output file is needed. When the lane frees `sender.rs`, the patch is the
above, with the receiver's tests as the template.

### 13.7 Tests the design owes (same template as §12)

* **Unit (dispatcher, fake clock):** no token at 0.9 s; one token per worker at 1.0 s; a dispatched
  job rescinds and resets; a `REPEAT`/static refresh does not count as a job.
* **e2e (real sender/receiver):** a static link for 2 s asserts `encoder_scratch_bytes == 0`,
  `encoder_scratch_released == 14`, `bytes_released` = 14 × the per-worker scratch; then a changed
  frame asserts re-acquire ≥ 1, a correct picture at the receiver, and reports the first-picture
  time. The falsifier: a 4K120 overload run for 10 s must show **zero** releases while
  `frames_skipped > 0` (a slow live stream is not idle).

### 13.8 Landed (2026-12-09, `perf(link): release the sender's idle JPEG scratch`)

Written, measured and tested in `opt/link-sender-idle`. The shape is §13.3's: per-worker
`bounded::<()>(1)` release channels, the dispatcher's own `last_job` as the signal, the token handled
in the worker's `select!` between jobs. What the measurements changed from the design:

* **The scratch is 2.5x the estimate above. `JpegEncoder::jpeg` is sized to turbojpeg's
  `tj3JPEGBufSize`, which is 6 bytes a pixel at 4:2:0, not the 1.5 a compressed frame needs** - so a
  worker holds **15.56 MB at 1080p** (3.11 planar + 12.44 output), i.e. **217.8 MB** on the 14-worker
  default and **387.1 MB** at 1440p, not 87/155. Measured over 60 s of a static link: scratch gauge
  217.8 -> 0.0 MB and process private 301.2 -> 83.0 MB at 1080p; 387.1 -> 0.0 MB and 530.4 ->
  142.5 MB at 1440p. On the base commit (`641f0a0`) the same harness shows private flat over the
  same 60 s (301.3 -> 301.2 MB, 530.4 -> 530.4 MB).
* **The threshold is 2 s, not 1 s, and the release is bounded.** 1 s is the `STATIC_REFRESH` cadence;
  2 s is above it, so a scene that changes once a second never fires. On top of that: at most one
  release per 10 s, and a picture within 10 s of a release doubles the next threshold (2 -> 4 -> 8 ->
  16 -> 30 s). A scene that changes every few seconds therefore pays for **one** release; the
  threshold never resets by itself, and a link idle for the cap still releases. The idle edge fired
  **2.06 s / 2.09 s** after the last changed picture.
* **The cost is the allocation only.** The first encode after a release is byte-identical (compared in
  the codec test) and pays 0.9-2.6 ms at 1080p / 3.9 ms at 1440p; the e2e's resume handed over one
  frame period later (29.4 / 16.9 ms at 30 fps, where the pacer sets the floor) with identical
  pixels.
* **The signal is evaluated on `REPEAT` wakes only** (`poll` in the dispatcher's repeat arm), which
  also means a changed picture and a release can never share a tick - the design's "release first,
  then re-allocate" case does not arise in practice, and the worker additionally skips a release if
  a job is already queued.
* **Lossless is included** (the single `link-encode` thread drops its chunk scratch and `prev`
  inline). `prev` is a clone of a frame the engine may still hold, so a still-shared reference frees
  nothing and its bytes are not claimed; dropping it makes the next picture a key by construction.
* **Counters:** `encoder_scratch_bytes` (gauge), `encoder_idle_releases`, `encoder_scratch_released`,
  `encoder_scratch_bytes_released`, `encoder_scratch_reacquired`, plus the lossless buffers/bytes;
  `stats_line` appends `scratch 15.6 MB now, released 14 worker(s) (217.8 MB) in 1 episode(s),
  reacquired 1 | lossless scratch released 0 buffer(s) (0.0 MB)`.
* **Tests:** `idle_scratch_policy_releases_on_the_edge_and_never_thrashes` (injected clock, no
  sleeping: the edge, one release per episode, the 3 s scene settling after one release, the
  cooldown, the cap), `jpeg_scratch_release_reallocates_and_encodes_the_same_bytes` (1080p and 1440p:
  allocation dropped, payload byte-identical, re-allocation timed), the lossless release test, and
  the e2e `a_static_1080p_jpeg_link_releases_the_sender_scratch_and_resumes_identical` (static
  release + gauge/counters, identical resumed picture, and a 5 s live phase with **zero** releases as
  the falsifier). `cargo test -p ferrous-link` 166 unit + 20 e2e.

**Still open here:** the output buffer is 12.44 MB a worker at 1080p for a picture that compresses to
a few hundred KB. Sizing it to the observed maximum and growing on `compress_to_slice`'s "too small"
error would remove most of the scratch on **live** links too; it changes the encode path's failure
mode and is a separate change.

