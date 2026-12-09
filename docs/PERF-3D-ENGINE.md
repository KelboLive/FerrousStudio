# PERF — can the NV12/format-conversion path move off the 3D engine?

**Status: analysis + measurement. No behaviour changed by this document.**
Branch `perf/nv12-off-3d` (worktree `..\fs-nv12-3d`). The two temporary instruments described in §8
were applied to take the numbers and then **reverted**; the branch carries only documentation.

**The question.** While a game runs, the 3D engine is what the game saturates; the video engine
(`VideoProcessorBlt`, NVENC, decode) and the copy engine are idle. The app already uses the D3D11
video processor for the in-process encoder's canvas→slot conversion. The compositor's **NV12 pass** —
the two 3D render passes that feed FFmpeg outputs and the JPEG Link — is still a 3D pass. Can it move
to the video engine?

**Short answer: no.** The NV12 pass is **2 3D passes costing 0.0023 ms/frame at 1080p (0.14 ms/s)** and
that is not where the money is. The expensive half of the path is the **read-back to CPU**
(3.11 MB/frame of copy plus a padded-row memcpy) that exists because every consumer of that pass is a
**CPU byte buffer** (`VideoFrame.nv12: Arc<Vec<u8>>`). A `VideoProcessorBlt` cannot remove the
read-back, and it cannot read the D3D12 canvas at all: the VP takes D3D11 input views, so the first
step of the move is a **full-canvas D3D12→D3D11 copy (8.29 MB/frame at 1080p)** — the exact copy the
encoder path already pays. Net: two 0.001 ms passes out, one ~0.8–1.1 ms copy plus a cross-device
fence in. **NO-GO.** The profitable move for an FFmpeg output is to stop needing CPU planes at all
(the in-process NVENC path), not to convert on a different engine.

---

## 1. Per-pass inventory, split by engine

`wgpu` submits **everything** to one D3D12 **DIRECT** queue (`gpu.rs`, one `queue.submit` per frame,
`gpu.rs:7621`). There is no wgpu copy queue, so `copy_texture_to_buffer` and the render passes are
both recorded on the 3D/DIRECT queue and both count as `engtype_3D` in Windows' per-engine counters.
The *only* real off-3D engine in the tree is the D3D11 **video processor** in `ferrous-nvenc`
(`VideoProcessing`) and the link decoder's VP (`mfdec.rs`).

| Pass | Engine | Passes / frame | Size | GPU ms / frame | ms/s @60 | Consumer | Verdict |
|---|---|---:|---|---:|---:|---|---|
| **NV12 encode — luma** (`Nv12Pass::encode`, called at `gpu.rs:7536-7543`) | 3D (DIRECT) | 1 | 1080p (dst) | ~0.0018 | ~0.11 | FFmpeg output / JPEG Link | the subject |
| **NV12 encode — chroma** (same call) | 3D (DIRECT) | 1 | 960×540 | ~0.0005 | ~0.03 | same | the subject |
| **both passes, measured** (GPU timestamps) | 3D (DIRECT) | **2** | 1080p + 960×540 | **0.0023** | **0.14** | FFmpeg output / JPEG Link | the subject |
| NV12 plane copy-out (`copy_texture_to_buffer` ×2, `gpu.rs:9526-9537`) | DIRECT, **copy command** | 2 copies | 2.07 + 0.52 MB | not timestamped | — | CPU planes | not a pass |
| NV12 map + row copy (`gpu.rs:8454-8482`, `:7705-7711`) | **CPU** | 1 | 3.11 MB memcpy | — | — | FFmpeg stdin | not GPU |
| Source NV12 → BGRA ingest (`texture_for_nv12`, `gpu.rs:5849-5881`) | 3D (DIRECT) | 1 | source size | 0.00 in these rows | 0 | a source that delivers NV12 | candidate (unused here) |
| Preview downscale (`PreviewPass::draw`, `gpu.rs:8844`) | 3D (DIRECT) | 1 | preview size (720p) | ~0.01 | ~0.6 | Qt preview / ring | candidate (but see §5) |
| Encoder canvas→slot `copy_texture_to_texture` (`gpu.rs:2458-2472`) | DIRECT, copy | 1 | canvas | 0.8–1.1 (nested-analysis estimate) | 48–66 | NVENC BGRA slot | **the copy a VP route would add** |
| Encoder BGRA→NV12 `VideoProcessorBlt` (`fabric.rs:1042`) | **VideoProcessing (D3D11)** | 1 | output | driver | — | NVENC ring | already off 3D |
| Transition mix (`gpu.rs:7326`) / scratch (`:7935`) | 3D | 3 during a transition | canvas | ~0.01/pass | — | transition | compose, not a format change |
| Compose (`gpu.rs:7363`), damage tiles (`:8203`) | 3D | 1 | canvas / damaged tiles | 0.01 (measured `main canvas`) | 0.6 | the picture | compose |
| Multiview sheet (`gpu.rs:8020`) | 3D | 1 | 1440×810 | 0.02 @30 | 0.6 | grid dock | compose of 9 cells |
| Filter chain (`gpufx.rs:735`) | 3D | 1 | layer size | 0.01 | 0.6 | filtered layer | real pixel work |
| Shared-slot restore (`gpu.rs:8165`) | 3D | 1 | 0 pixels (barrier only) | ~0 | ~0 | tracker | no work |
| HDR tone-map (`ferrous-capture/src/hdr.rs:253-261`) | capture's own **D3D11** device | 1 per captured frame | scRGB→BGRA | capture-side | — | canvas is SDR | not the compositor's |

Measured: `encode-mixed` (1080p canvas, one in-process NVENC recording **and** one FFmpeg NVENC
destination at 1080p), `render_bench`, dev profile, 10 s + 3 s warm-up. It is the only bench row that
produces the compositor's NV12 pass with a hardware FFmpeg destination; it also carries the in-process
recording, and the `encode` row (same fabric, no FFmpeg destination) is the control that isolates the
pass and its read-back.

```
pipe/frame: compose 1920x1080, nv12 passes 2.00, readbacks 2.00 (bgra 0.00), canvas copies 1.00,
            slot copies 1.00, vp blits 1.00, sessions 1, vram 96 MB (encoder 24 / nv12 45) + canvas 11 MB
nv12 consumers/frame: encode 1.00, output 1.00, preview 0.00
| GPU per pass: main canvas 0.0122 ms x300, compose total 0.6183 ms x300,
                NV12 conversion (main) 0.0023 ms x300
```

`NV12 conversion (main)` is the sum of **both** passes (luma + chroma) for one converted frame, taken
from GPU timestamp queries around the two render passes. At 60 fps that is **0.14 ms/s**, i.e.
**0.014 % of a 16.67 ms frame**. It is *idle* whenever no consumer needs NV12 on that frame
(`plan_nv12` returns `Off`, `set_nv12(false)` stops the pass from being recorded at all).

For scale, in the same row: the single **compose** pass is `0.0122 ms` and the **whole command
stream** (`compose total`, which brackets the compose, the copies between them and the encoder feed)
is `0.6183 ms`. The control row `encode` — the same 1080p canvas and the same in-process encoder, but
no FFmpeg destination, so `nv12 consumers: encode 1.00, output 0.00` — is `main canvas 0.0061 ms`,
`compose total 0.343–0.392 ms`. So the pass is ~0.4 % of its own row's GPU command stream, and the
copies around it are two orders of magnitude larger. The engine's own aggregate says the same thing
twice: that row's `gpu busy` is `37.09 ms/s (ui 0.00, compose 0.73, encode 0.14, other 36.22)`, where
`encode` is exactly `gpu[3]+gpu[4]` — the NV12 pass timestamp — i.e. **0.14 ms/s of a 37.09 ms/s
stream**, and `other` (36.22 ms/s) is the copies, the presents and the read-back submission. (The
bucket is named `encode`, but it is the compositor's NV12 pass; the in-process encoder's own blit is
on the video engine and is not in this number.) The `compose total` difference between the two rows
(0.23–0.28 ms) **bounds** what the plane copies add on the GPU side; it is an upper bound, not an
attribution, because the second row also carries a second consumer and the box was contended — §6.1
is the clean A/B.

### Separating the read-back from the passes

The pass writes two `R8Unorm`/`Rg8Unorm` textures (`gpu.rs:9314-9316`), then, inside the same command
encoder, `copy_texture_to_buffer` copies both planes into `MAP_READ` buffers (`gpu.rs:9526-9537`).
Those two copies are **not** render work and **not** in the timestamp above. The render thread then
maps both buffers (`gpu.rs:7705-7711`) and, because `bytes_per_row` is 256-aligned (1920 → 2048), the
row-by-row `memcpy` in `gpu.rs:8462-8478` copies **3.11 MB per frame on the CPU**. The `Arc<Vec<u8>>`
is what `Output::push_frame` (`ferrous-output/src/lib.rs:1911`) hands to the FFmpeg writer thread.
So of the whole path, only ~2.3 µs/frame is 3D render work; ~3.11 MB of copy + 3.11 MB of CPU memcpy is
the read-back; the rest is FFmpeg.

**The 4K column.** The pass writes `nv12_size()`, not the canvas size: `Nv12Plan::Scaled` makes it
write the *output* size and sample the canvas by that grid (`plan_nv12`, `lib.rs:772-800`;
`set_nv12_size`, `gpu.rs:1243`). So the two cases are:

| canvas → output | pass size | relative 3D cost |
|---|---|---|
| 1080p → 1080p | 1920×1080 | 1× — **measured 0.0023 ms/frame, 0.14 ms/s** |
| 4K → 1080p (E2's normal shape) | **1920×1080** | **1×** — same as measured, samples a 4K texture |
| 4K → 4K | 3840×2160 | ~4× (fill-bound; 2160p = 4 × 1080p pixels) ⇒ **~0.009 ms/frame, ~0.55 ms/s** |

The 4K→4K row is a derivation, not a run: no bench row produces a 4K canvas with a 4K
NV12-taking output (`4k` records with `libx264`, which is I420, and `encode4k` feeds everything
through the in-process encoder, `nv12 passes 0.00`). The derivation is fair because both passes are
fill-bound (one quad, one bilinear sample, write the plane), which is the same reason `compose GPU`
scales with the composed area.

---

## 2. The move, asked of the code

### 2.1 It cannot start from the canvas — the VP takes D3D11 input views

`Conversions::new` builds the BGRA slots as **D3D11** textures, shares them through NT handles, opens
them on the D3D12 device, and creates the VP input views from the *D3D11* texture
(`fabric.rs:496-531`, `:557-570`). The video processor only ever sees `ID3D11Texture2D`
(`CreateVideoProcessorInputView(tex, ...)`). The compositor's canvas is a **wgpu/D3D12** texture
(`gpu.rs:95` `CANVAS_FORMAT = Bgra8Unorm`, created on the D3D12 device).

So a VP blit "from the canvas" begins with `copy_texture_to_texture` canvas → shared BGRA slot — the
copy `feed_encoders` already records for the encoder (`slot copies 1.00` in the row above). That copy
is estimated at **0.8–1.1 ms/frame at 1080p** in `docs/wip/nv12/ANALYSIS.md` §5.1 (a 16.59 MB
transaction). The move would therefore *add* ~0.8–1.1 ms of 3D-queue copy to remove **0.0023 ms** of
render passes. There is no version of this that is GPU-cheaper on this architecture; making the
canvas itself a shared D3D12 texture that D3D11 can open is possible in principle, but it is a
canvas-allocation change (wgpu `texture_from_raw` + a hand-made shared allocation) with a
device-lifetime blast radius, and it still would not remove §2.2.

### 2.2 The consumer is CPU; the read-back survives the move

Every consumer of the compositor's NV12 pass is a byte buffer:

- `VideoFrame.nv12: Option<Arc<Vec<u8>>>` (`ferrous-core`; written at `gpu.rs:8479-8481`);
- `convert::ready_made` matches it **by length** (`ferrous-output/src/convert.rs:144-159`) — a
  `GPU-resident` frame with no CPU pixels is dropped, not converted;
- `Output::push_frame` clones the frame onto the FFmpeg writer's channel
  (`ferrous-output/src/lib.rs:1911-1925`);
- the JPEG Link sender takes `f.nv12` and encodes it in-process (`ferrous-link/src/sender.rs:525`,
  `:1893`).

A `VideoProcessorBlt` writes an **NV12 texture**, so it replaces only the two render passes. The
`copy_texture_to_buffer` + map + memcpy above still has to happen, now from a D3D11 texture (a D3D11
staging copy instead of wgpu's) — the same two plane copies, plus a fence from the D3D12 canvas copy
to the D3D11 blit and another from the blit to the CPU map. **Blocked by the consumer's contract, not
by the engine.**

### 2.3 Format support: NV12 out is proven, but the pass is not only video NV12

`DXGI_FORMAT_NV12` as a VP **output** already works on this driver — that is the encoder ring
(`fabric.rs:1156-1171`), and `mfmedia.rs:414-415` checks both `NV12` and `BGRA` with
`CheckVideoProcessorFormat`. So "NV12 as a VP output" is not a blocker.

What the pass *also* does, and the VP cannot:

- **JPEG's YCbCr (BT.601 full range)** — `set_nv12_jfif` swaps the shader's constants
  (`nv12_shader(jfif)`, `gpu.rs:9268-9277`). A VP would need
  `DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601` instead of `..._STUDIO_G22_LEFT_P709`; one VP has one
  output colour space, so a frame serving both a video output and a JPEG link (today: video wins and
  the link falls back, `plan_nv12_served`, `lib.rs:854-900`) would need **two** VPs and two blits.
- **4:4:4 full-resolution chroma for a 4:4:4 JPEG link** — `set_nv12_chroma(true)` renders `Rg8` at
  full size (`gpu.rs:9315-9316`, `:9530-9537`). NV12 is 4:2:0 by definition; a VP can emit AYUV/
  Y416, but then the link's "bytes are NV12" length check (`convert::ready_made`) and the JPEG
  encoder's layout both change. That is the L3 path that made JPEG links 70 % cheaper in CPU, and it
  is the one place the pass earns its keep.

### 2.4 Colour space and quality: nominally identical, unproven

Both converters are told the same model:

| | matrix/range | source |
|---|---|---|
| VP (encoder path) | `RGB_FULL_G22_NONE_P709` → `YCBCR_STUDIO_G22_LEFT_P709` | `fabric.rs:553-554` |
| shader (`Nv12Pass`) | BT.709 `KR/KG/KB = 0.2126/0.7152/0.0722`, `YOFF 16`, `YSCALE 219`, `CSCALE 224` | `gpu.rs:9272`, `:9087`, `:9243-9251` |
| FFmpeg output is told | `-color_range tv -colorspace bt709` | `ferrous-output/src/lib.rs:586-595` |

So the *colour model* matches. The differences that remain are the ones
`docs/wip/nv12/ANALYSIS.md` §4 already lists for the reverse direction: fixed-point vs float
rounding (≤1 code value), **chroma siting** (the shader sites chroma at the 2×2 block centre; the
VP's filter and siting are driver-defined), no `chromaLocInfoPresentFlag` is signalled in either case
(`encoder.rs:785-794`), and the scaler (VP driver scaler vs P1-1's bilinear/area pass).

On the audit's **L3 3.57 dB**: that number is *GPU full-chroma pass vs a CPU box-scaled path* at 4:4:4
(+0.49 dB at 4:2:0), recorded in `GPU-BUDGET.md` §2. It is evidence that the **shader is worth keeping
over the CPU alternative**, not evidence about the VP. It does not transfer to this question in
either direction; a VP-vs-shader claim needs the four-test bar in `nv12/ANALYSIS.md` §4 (SSIM ≥ 0.9995,
VMAF ≥ 99.5, |ΔY/Cb/Cr| ≤ 1, chroma-siting within 0.25 sample, and a plane-level unit test).

### 2.5 The L10 lifetime argument

L10's win (`docs/wip/perf/L10-DESIGN.md`, `AUDIT-LINK-FULL.md` §14.18) was to blit the video processor
**straight into the ring slot** instead of into a scratch then `CopyResource`, because the consumer
was a GPU encoder that reads the slot. Here the consumer is the CPU: today's pass writes private
textures and copies them out **in the same command encoder**, with the read-back buffers owned by the
slot and mapped in the same submit (`gpu.rs:7536-7543`, `:7680-7712`). There is no ring, no fence and
no lifetime problem to solve. A VP route *imports* L10's machinery — a claimable slot, a
`resolved`/`free` fence pair, the non-blocking claim and the repeat-last-picture miss policy
(`fabric.rs:294-309`, `:1000-1018`) — to protect a surface that is read once, immediately, by the
same thread's next map. **L10 is a reason this move is expensive, not a precedent for it.**

Corroboration in the tree: `begin_slot_compose` already refuses to compose into the encoder slot when
`want_nv12` is set (`gpu.rs:7187`), i.e. the compositor treats "needs NV12" and "encoder slot" as
mutually exclusive today.

### Verdict

| | |
|---|---|
| 3D removed | 2 passes, **0.0023 ms/frame at 1080p** (0.009 ms at 4K→4K) |
| 3D added | 1 canvas→BGRA `copy_texture_to_texture`, ~0.8–1.1 ms/frame at 1080p |
| Video engine added | 1 `VideoProcessorBlt` (cheap, the video engine is idle — but this is not the constraint) |
| Read-back | unchanged (still 2 plane copies + map + 3.11 MB CPU memcpy) |
| New machinery | a D3D11 slot ring + 2 fences for a surface read once |
| Quality | ≥1 code value risk, driver-defined siting and scaling; unproven |
| **Go/no-go** | **NO-GO** — net 3D cost rises by ~350–500×, and the expensive half is untouched |

---

## 3. Same question for the other conversions, ranked by 3D ms/s

Ranked by the 3D time they would remove if moved off the 3D engine, largest first.

| # | Pass | Engine today | 3D passes / frame | 3D ms/s removed | What blocks it | Quality cost | Go/no-go |
|---:|---|---|---:|---:|---|---|---|
| 1 | **NV12 encode (video + JPEG)** | 3D | 2 | **0.14** (0.55 at 4K→4K) | VP needs a D3D11 input ⇒ +1 full-canvas copy; consumer is CPU planes; 4:4:4/BT.601 JPEG variants are not NV12 | unproven (≤1 LSB, siting, scaler) | **NO-GO** (§2) |
| 2 | **Source NV12 → BGRA** (`texture_for_nv12`) | 3D | 1 | ~0.07 ms/s per 1080p NV12 source (half the pixels of the pair above) | the planes arrive as CPU bytes and must be uploaded either way; `mfmedia`/`mfcam` (the real NV12 sources) already use a VP on the capture device | the shader is a direct 709/601 matrix, VP would be the same class | **NO-GO now**; revisit only if a CPU-side NV12 source becomes common (0.00/frame in every row measured) |
| 3 | **Preview downscale** | 3D | 1 | ~0.6 (estimate; 0.01 ms) | the destination is the shared-ring D3D12 texture the Qt side imports; a VP writes D3D11 | preview only | **NO-GO** |
| 4 | **BGRA→I420 for software encoders** | *not 3D* (CPU, `convert.rs`) | **0** | **0** | it is not a GPU pass at all: `encoder_pix_fmt` gives `yuv420p` for `libx264`, so `gpu_nv12_applies` is false and the frame is read back as **BGRA (8.29 MB)** and converted on the CPU | n/a | **not applicable** to this question — see §4 |
| 5 | **HDR tone-map** | capture's own D3D11 device | 0 in the compositor | 0 | not a compositor pass (`hdr.rs:253-261`); a tone curve is not a VP colour-space matrix; the canvas is BGRA8 SDR by design (`PIPELINE-REBUILD-BRIEF.md:108`) | n/a | **not applicable** |
| 6 | Transition mix, damage tiles, multiview sheet, filters, vertical/studio composes, cursor | 3D | 1–3 | — | these **composite/blend**; a video processor cannot sample-and-blend N layers | — | excluded: not format changes |
| 7 | Shared-slot restore pass | 3D | 1 | ~0 | zero pixels (barrier bookkeeping) | — | nothing to move |

Only ranks 1–3 are format/scale passes; 1 is the biggest and it is still under 1 ms/s.

---

## 4. What actually costs, and the change that would pay

The NV12 path's cost is **not** the 3D engine. Per converted frame at 1080p:

| term | engine | cost |
|---|---|---|
| 2 render passes | 3D | **0.0023 ms measured** |
| 2 plane copies to `MAP_READ` | DIRECT (copy command) | not timed; 3.11 MB moved |
| 2 buffer maps + padded-row memcpy | CPU | 3.11 MB memcpy |
| frame clone + channel + FFmpeg stdin write | CPU (writer thread) | 3.11 MB write to a pipe |
| FFmpeg NVENC's own conversion/upload | FFmpeg process | — |

For comparison, the **BGRA** path it replaced (still used whenever a software encoder or a BGRA
consumer is attached — `4k`, which records with `libx264`: `nv12 passes 0.00`, `readbacks 2.01
(bgra 1.00)`) reads back **8.29 MB** and runs `convert.rs` on the CPU: P1-1/L3 already removed
5.18 MB/frame and a full-frame CPU conversion from the common case. Moving the *conversion* to the
video engine would not move any of the remaining bytes, because their destination is a pipe.

The change that would remove the read-back is **not** an engine choice: it is feeding the output from
the **in-process encoder** instead of an FFmpeg child, where the NV12 surface stays a GPU texture and
NVENC reads it directly (`fabric.rs`, `vp blits 1.00`; the in-process encoder never reads a picture
back — in `encode-mixed` both `readbacks` are the preview and the NV12 picture, `bgra 0.00`). That is
the E10 direction already recorded in `docs/wip/perf/AUDIT-ENCODE-OUTPUT.md` §E10, and it is a
product/packaging decision (FFmpeg destinations vs in-process sessions), not a render-lane one.

Cheap within-3D options, for completeness:

- **P3-4 (NV12 MRT)**: Y and UV in one pass with two attachments, sampling the canvas once —
  `nv12 passes 2.00 → 1.00`. Removes ~0.001 ms/frame. Legal under `GPU-BUDGET.md` (fewer passes), but
  the win is noise.
- **E10 sharing**: when an in-process encoder *and* an FFmpeg output both need NV12, the picture is
  converted twice (`encode 1.00, output 1.00` in the row). Sharing removes the second conversion —
  again ~0.001 ms of 3D, and it needs the fenced NV12 ring the E10 design describes. Worth doing for
  the *counter* honesty, not for the GPU time.

---

## 5. Measurement notes

- `render_bench`, dev profile (`optimized + debuginfo`), 10 s measured after a 3 s warm-up, sequential,
  one process at a time, RTX 4070 Ti SUPER (Dx12), `FERROUS_PERF_LOG=1` + `FERROUS_GPU_STATS=1`.
- Rows used for timing (each held 60.0 fps at a stable 16.67 ms interval, `lagged 0`; the
  `encode-mixed` row also reported `missed 0`):
  `encode-mixed` (`nv12 passes 2.00`, `main canvas 0.0122`, `compose total 0.6183`,
  `NV12 conversion (main) 0.0023` over 300 frames) and `encode` (`nv12 passes 0.00`, `main canvas
  0.0061`, `compose total 0.343–0.392` over 296/300 frames).
- The box was **contended** during this round: Edge/WebView2 (this shell) and `EncoderServer` are
  always resident, and **another lane ran `render_bench` on this GPU at the same time**
  (`<worktree>\fs-fx-3d`, `5 gpu filters` rows) — one run even fell back to the CPU compositor because
  the adapter was busy. Runs whose `frame interval` / `lagged` / `missed` showed that contention were
  **discarded**, not averaged; the `4k` row quoted in §4 (`nv12 passes 0.00`, `readbacks 2.01
  (bgra 1.00)`) was one of those contended runs and is used only for its **counters** (structural),
  never for its milliseconds.
- The two temporary instruments (§8) add GPU timestamp queries to the NV12 passes and print four
  decimals for the per-pass line. They are **diagnostics only**, gated on the same
  `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` flag, and are reverted before this branch is offered; the
  product path is unchanged either way.
- The **per-engine** split (`engtype_3D / Copy / VideoProcessing / VideoEncode`) that `GPU-BUDGET.md`
  §1 asks for could not be sampled cleanly while another lane held the GPU; the numbers above are the
  engine's own GPU timestamps (`main canvas`, `compose total`, `NV12 conversion (main)`) and its
  `gpu busy` line. A per-engine A/B is the outstanding measurement (see §6).

## 6. What is still unmeasured

1. **Per-engine A/B with a quiet GPU**: `encode` (in-process encoder only, `nv12 passes 0.00`) vs
   `encode-mixed` (`nv12 passes 2.00`) with `GPU Engine(*)\Utilization Percentage` split by engine,
   same scene, alternating order. Expect `3D` flat within noise (the pass is 0.0023 ms) and
   `VideoProcessing` flat (both rows blit once); the numbers that would move are `Copy` and the
   read-back path.
2. **4K→4K NV12**: no row produces a 4K canvas with a 4K NV12-taking output; §1's 4× is a derivation.
   A row would need a 4K `VideoSettings.output_width/height` and a hardware encoder destination.
3. **VP-vs-shader parity** for the video path (the four tests in `nv12/ANALYSIS.md` §4). Not needed for
   the no-go above, but it is the gate if anyone ever moves the *encoder's* conversion the other way.

---

## 7. Sources

- `crates/ferrous-render/src/gpu.rs` — `Nv12Pass` (struct `:8897`, shader `:9070-9277`, `encode`
  `:9466-9538`), the record site and read-back (`:7511-7545`, `:7680-7719`, `:8454-8482`), the
  source-NV12 ingest (`:5727-5896`), the preview pass (`:8834`), `plan`-adjacent setters
  (`:1197-1290`).
- `crates/ferrous-engine/src/lib.rs` — `plan_nv12` / `plan_nv12_served` (`:772-900`), the per-frame
  consumer choice and the `set_nv12*`/`set_nv12_size` unit (`:7460-7600`), the perf line
  (`:1066-1080`).
- `crates/ferrous-nvenc/src/fabric.rs` — BGRA slots and the VP colour spaces (`:496-570`), the blit
  (`:1026-1072`), the NV12 ring (`:1151-1171`), the claim/fence policy (`:294-309`).
- `crates/ferrous-output/src/lib.rs`, `convert.rs` — the encoder's pixel format (`args.rs:12-17`),
  `gpu_nv12_applies` (`:288-299`), `ready_made` (`convert.rs:144-159`), `push_frame` (`:1911-1925`),
  the colour declaration (`:586-595`).
- `docs/wip/nv12/ANALYSIS.md` (the reverse direction: making the *encoder* use the shader), §4 quality
  bar and §5.1 cost model; `docs/wip/perf/AUDIT-ENCODE-OUTPUT.md` §E10 (the duplicate conversion);
  `docs/wip/perf/L10-DESIGN.md`; `docs/GPU-BUDGET.md` §2 (L3's 3.57 dB, Q1 area filter).

## 8. The temporary instruments (not to land)

Two edits were made to read the NV12 encode passes, then reverted; neither is on the branch.

1. `crates/ferrous-render/src/gpu.rs` — `Nv12Pass::encode` takes
   `ts: Option<(&wgpu::QuerySet, u32)>` and sets `timestamp_writes` on each of its two render passes
   (`base + 2i` / `base + 2i + 1`), exactly as `texture_for_nv12` already does (`:5862-5881`); the
   record site passes `(query_set, yuv_timed_now)` when both passes fit in `YUV_TIMED` (4) and
   advances `yuv_timed_now` by 2. That is what fills the existing (but previously always-empty)
   `main yuv` / `NV12 conversion (main)` slot in the perf line.
2. `crates/ferrous-engine/src/lib.rs` — the per-pass line prints `{:.4}` instead of `{:.2}` so
   0.0023 ms is not rounded to `0.00`.

Reproducing §1 needs both; with (1) alone the pass prints as `0.00 ms` (an upper bound of 0.005).
