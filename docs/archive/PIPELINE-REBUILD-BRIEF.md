# Pipeline rebuild brief: what OBS taught us, and what to apply to Ferrous

**Status:** active brief for the rebuild.
**Written:** 2026-12-03.
**Audience:** any agent or engineer working on the compositor, capture, encoder or output pipeline.
**Read this first if** you are about to change `ferrous-render`, `ferrous-capture`, `ferrous-nvenc`,
`ferrous-output` or the render loop in `ferrous-engine`.

The OBS findings below come from a read-only audit of `obsproject/obs-studio` `master`
(`b14c153`, 2026-11-28). The Ferrous status comes from reading this tree on `ui/modern-shell`.
Both are **code-reading plus arithmetic**, not GPU traces. Numbers marked "estimate" need a
profile before they are treated as targets.

**The one rule:** the wins are in *pipeline shape* — copies, pass counts, ownership and
back-pressure — not in the language. Do not rewrite a hot path in Rust and expect a speedup; Rust
is already the language here. Change what the pipeline does, then measure.

> **Going further:** [`BEYOND-OBS.md`](BEYOND-OBS.md) takes the same areas and proposes designs that
> surpass OBS rather than match it — one conversion feeding many encoders, damage/tile compositing,
> static-layer atlases, filter-chain fusion, held-frame capture, GPU-resident media, on-demand
> browser frames, plugin isolation and auto-tune. Read it after the P0/P1 catch-up work.
>
> **Binding constraint:** [`GPU-BUDGET.md`](../GPU-BUDGET.md). No task may raise app GPU usage. It
> classifies every P/B/S/U task and rejects the CPU→GPU offloads (nested scenes on the GPU, GPU
> transitions, content-aware probing, multi-adapter) under this budget.

---

## 1. How to use this document

1. Read §2 (what OBS actually does and where it still wastes time) and §3 (what Ferrous already
   solves, and what it does not).
2. Before starting a task, read its entry in §5, then the cited files.
3. Make one task per branch/PR. Add a benchmark or test that fails before the change where possible.
4. Run the verification in §6. If a number regresses, stop and explain why.
5. Update the task checkbox and the "Result" line in §5 in the same PR.
6. Never regress the invariants in §7.

If the rebuild replaces a file wholesale, carry over the **invariant**, not the code. The task text
says which invariant matters.

---

## 2. What the OBS audit found

### 2.1 OBS is not unoptimised — but "zero-copy" is not end-to-end

Verified in OBS `master`:

- libobs has a **real GPU-texture encoder hand-off** (`OBS_ENCODER_CAP_PASS_TEXTURE`,
  `start_gpu_encode()`, `struct obs_tex_frame`, `encode_texture`/`encode_texture2`).
- Hardware encoders run on a **dedicated GPU encode thread** with a 10-texture ring and keyed
  mutexes (`libobs/obs-video-gpu-encode.c`, `libobs/obs-video.c:445-519`). The render thread does
  not call the encoder.
- CPU encoders run on the `video-io` thread. x264 reads the video-output cache **without** a
  per-frame plane memcpy (`plugins/obs-x264/obs-x264.c:698-716`).
- Colour conversion is GPU shaders, not `sws_scale`. WGC and DXGI duplication are GPU-resident.
  Per-frame `gs_texrender` caching means a filtered source is rendered once even for preview +
  projector + multiview.

So the naive claims ("OBS copies every frame", "encoding blocks rendering", "x264 memcpy") are
false. The real remaining costs are:

### 2.2 OBS's remaining costs (the part worth learning from)

| # | Cost | Where | Why it matters | Size (estimate) |
|---|---|---|---|---|
| O1 | **Async-source API forces two CPU copies per frame** | `libobs/obs-source.c:3556-3612`, `graphics.c:1187-1225` | Every webcam, capture card, media, NDI, DeckLink source pays cache copy + texture upload | ~2 GB/s @1080p BGRA |
| O2 | **Scaled game/browser sources copy the frame to get an sRGB view** | `win-capture/game-capture.c:1900-1968`, `obs-browser-source.cpp:619-625`, root `libobs-d3d11/d3d11-subsystem.hpp:128-140` | D3D11 can alias an `_SRGB` SRV on the same `_UNORM` resource for free | ~1 GB/s @1080p, ~4 GB/s @4K, per source |
| O3 | **Compose at base resolution, then scale, then convert in separate passes** | `libobs/obs.c:425-430`, `obs-video.c:172-217, 270-407` | 4K canvas → 1080p does 4× fragment work plus an output-res RGBA round trip | ~1 GB/s @1080p, ~4 GB/s @4K |
| O4 | **Each GPU encoder still copies into a private surface** | `nvenc-d3d11.c:245`, `common_directx11.cpp:457`, `texture-amf.cpp:853`, `obs-ffmpeg-vaapi.c:789` | Hand-off is copy-free; encoder input is not | ~1.5 GB/s per encoder @4K60 |
| O5 | **Stream + record can encode the same frame twice** | `frontend/utility/AdvancedOutput.cpp:119-129, 364-383` | No automatic encoder dedup | ~2× encode |
| O6 | **Hardware-decoded media downloads to CPU, then pays O1** | `media-playback/decode.c:301-320`, `media.c:402-422` | `av_hwframe_transfer_data` is a GPU→CPU sync, then two copies, then upload | full-frame per frame |
| O7 | **Canvas renders with no consumer** (preview off/minimised) | `obs-video.c:871-935` | Full scene render for nothing | full frame |
| O8 | **Encoder-only mix "reuse" still blits the canvas into its own RT** | `obs-video.c:136-169, 197-202` | `can_reuse_mix_texture` avoids re-rendering the scene but not the copy | ~0.5-2 GB/s |
| O9 | **HDR canvas → SDR output re-renders the scene** | `obs-video.c:144` | `render_space` must match for reuse | second scene render |
| O10 | **Filter chains cost N−1 full source-resolution RTs; no fusion** | `obs-source.c:2717-2730, 4402-4479` | A 4K source in a 300 px thumbnail still runs the 4K chain | N passes + N×VRAM |
| O11 | **NVENC is synchronous; buffers/lookahead are over-provisioned** | `nvenc.c:166, 306-339`, `nvenc-properties.c:47-56` | No pipelining; 12–16 buffers; ~180–250 ms first-packet delay @4K60 | latency + VRAM |
| O12 | **NVENC device always uses adapter 0** | `nvenc-d3d11.c:55-63` | Silent CUDA/readback fallback on multi-GPU/Optimus | H on affected systems |
| O13 | **WGC copies on the callback thread at 2× canvas rate** | `winrt-capture.cpp:145-212, 35-44` | Copy contended with render, then thrown away | up to 4 GB/s @4K |
| O14 | **VAAPI allocates/exports/imports a surface every frame** | `obs-ffmpeg-vaapi.c:423-447, 762-814` | Driver/EGL round trip per frame | H on Linux VAAPI |
| O15 | **macOS VideoToolbox has no texture path** | `mac-videotoolbox/encoder.c:1135-1147` | Full readback + `CVPixelBuffer` copy | H on macOS |
| O16 | **CPU encoders serialise on one `video-io` thread** | `media-io/video-io.c:142-162` | One slow encoder delays the others | M–L |

Micro-items OBS also leaves on the table: D3D11 rebuilds both shaders' constant-buffer `vector` on
every draw (`d3d11-shader.cpp:381-408`); per-item width/height queries lock `filter_mutex` 4+ times
per frame (`obs-scene.c:708-714, 897-919`); Lanczos does 12 `sin()` + 36 taps per pixel
(`lanczos_scale.effect:46-68`); browser reopens its shared texture every paint and ignores CEF dirty
rects; legacy BitBlt runs under the graphics lock; legacy `ffmpeg_output` has an unbounded queue.

### 2.3 Would Rust help OBS?

No, for every item above. They are GPU resource ownership, driver API calls, copy topology,
thread/queue policy and frontend policy. A Rust rewrite emits the same `CopyResource`,
`nvEncEncodePicture` and pass graph. The only plausible Rust win is a lock-free bitstream/packet
queue, and that is not where the time goes.

---

## 3. Ferrous today: what is already solved, what is not

### 3.1 Already solved (do not regress; do not "fix" again)

| OBS problem | Ferrous answer | Where |
|---|---|---|
| O1 async double copy | Capture is a shared D3D11 texture + shared fence; compositor samples it directly. CPU readback only when a CPU consumer asks. | `ferrous-capture/src/gpu_ring.rs`, `dxgi.rs`, `wgc.rs`; `ferrous-capture/src/hdr.rs` |
| O7 idle canvas | `main_reasons` / `main_idle` skip the program composition when nothing consumes it. | `ferrous-engine/src/lib.rs` `render_loop` |
| O8 mix blit / O9 HDR re-render | There is no "mix" copy: one program composition feeds outputs. HDR is tone-mapped on the GPU at ingest, so the canvas is SDR. | `ferrous-engine/src/lib.rs`, `ferrous-capture/src/hdr.rs` |
| O13 WGC copy-before-drop | Frame cap runs before tone-map/copy; one copy per accepted frame, not per delivered refresh. | `ferrous-capture/src/wgc.rs` `on_frame_arrived` |
| O16 CPU encoder serialisation | Each output has its own thread/process; conversion is per-output. | `ferrous-output/src/lib.rs`, `convert.rs` |
| Static scene cost | Memoised compositions; pipelined readback; GPU preview from the canvas texture; texture cache by frame identity. | `ferrous-render/src/lib.rs` `compose_timed`, `ferrous-render/src/gpu.rs` |
| O4 encoder copy (partly) | NVENC D3D11 device is created on the compositor's **LUID**, and the video processor writes NV12 **directly into the registered NVENC texture**. There is no private copy after conversion. | `ferrous-nvenc/src/encoder.rs` `GpuEncoder::new` |
| O12 adapter 0 | Solved by the LUID device above. | `ferrous-nvenc/src/encoder.rs` |

Ferrous is ahead of OBS on: no encoder work on the render thread, same-LUID encoder device,
video-processor scale+convert into the registered NV12 surface, three fenced slots, per-frame
readback choice (NV12/JPEG-YUV/BGRA/none), GPU preview, memoised static scenes, idle-canvas gating.

### 3.2 Still open, and how the OBS audit applies

| OBS finding | Ferrous status | Evidence / gap |
|---|---|---|
| O2 sRGB copy | **N/A** | Sources are `Bgra8Unorm` and blended in gamma space by design (`gpu.rs` shader). No sRGB SRV alias needed. Do not "fix" into linear blending without a quality decision. |
| O3 base-res compose | **Applies** | Canvas is always composed at `base_width×base_height`; NVENC's video processor then scales. 4K canvas → 1080p still pays 4× fragment work. |
| O4 encoder input copy | **Partial** | One `copy_texture_to_texture` per GPU encoder in `GpuCompositor::feed_encoders` (canvas → encoder slot). With stream + record, that is two copies. |
| O5 duplicate encodes | **Applies** | `start_zero_copy` creates one encoder per output; no dedup. Stream + record both on in-process NVENC = two sessions, two copies. |
| O6 HW media download | **Fixed (P0-4)** | MF now publishes the decoder's NV12 surface as a shared BGRA ring slot via the D3D11 video processor (no staging, no `Map`); 4K60 probe: 0 readbacks/s, ~3–8 % CPU, 60 fps. FFmpeg-only formats remain a documented CPU pipe. |
| O10 filter chain RTs | **Partial** | `gpufx.rs` runs one full-screen pass per filter with pooled intermediates; no fusion. Per-filter uniform buffer + bind group per frame (see `PERFORMANCE-AUDIT.md`). |
| O11 NVENC sync/buffers | **Partially fixed (P0-3)** | Async is still off (`enableEncodeAsync = 0`), but the pool is now `bframes + lookahead + 2` (13 NV12 textures at 4K ≈ 154 MiB, was 27/320 MiB), look-ahead defaults to 8 for recordings and 0 for live, and `begin` scans all slots. First packet ~209 ms vs ~415 ms. Async remains needs-proof. |
| O1 async API for media/browser | **Partial** | Capture has GPU frames; `VideoFrame` also has a `gpu` variant. Media and browser still produce CPU planes and upload. |
| Browser cost | **Applies, different shape** | Browser source uses CDP `Page.startScreencast` lossless WebP (PNG fallback), decoded on the CPU every frame (`browser.rs`). P0-5 now switches opaque pages to JPEG q95 after 8 opaque frames, dedups identical payloads and reuses buffers. OBS's CEF shared-texture path is still not used (D7). |
| O13 WGC | **Solved/acceptable** | Accept-then-copy; no 2× delivery; no copy for dropped frames. |
| O14/O15 VAAPI/VideoToolbox | **N/A** | Windows-only product. |
| O16 CPU encoders | **Solved** | Per-output thread/process. |
| Multi-track duplicate | **N/A** | One video track. |

### 3.3 Known Ferrous items that overlap this brief

From `docs/archive/PERFORMANCE-AUDIT.md` (do not duplicate; fold them into the tasks below):

- Nested scenes are CPU-composed at full canvas size and uploaded every frame.
- Auxiliary compositions (multiview, source projectors) drain the program pipeline.
- Studio mode composes + reads back two full canvases every frame.
- Vertical canvas composes every frame even when its preview is capped/hidden.
- Transitions blend on the CPU.
- GPU timestamp queries are resolved/read every composition even when unused.
- GPU filter passes allocate a uniform buffer and bind group per filter per frame.
- Shader `textureDimensions()` per tap.
- Redundant clears; spare texture pools never trimmed; stale first frame after idle.
- `FERROUS_GPU_STATS` env lookup per composition.

---

## 4. Rebuild decisions (make these now, before porting code)

These are architecture choices the rebuild should settle. Each has a recommendation; an agent may
propose a different one, but must write the trade-off in the PR.

### D1. Encoder input ownership

**Question:** how does the composed canvas reach NVENC without a per-output copy?

Options:

- **A. Keep the copy, share it.** Keep the D3D12→D3D11 slot copy, but produce it once per
  *output group* (same input/output size, format, codec) and let multiple encoders read the same
  slot. Low risk; removes N−1 copies.
- **B. Invert ownership.** Allocate the shared BGRA/NV12 slot as a wgpu render target (via
  `create_texture_from_hal` around a shared D3D12 resource), compose into it, and let the D3D11
  video processor consume it directly. Removes the copy; requires the compositor to render into
  an externally owned texture and a keyed-mutex/fence protocol.
- **C. NVENC on D3D12.** Register the wgpu D3D12 canvas directly with NVENC. NVENC still needs
  NV12, so a conversion pass is required; the D3D11 video processor would have to move to a
  compute/shader conversion or a D3D12 video processor. Highest risk.

**Recommendation:** ship **A** during the rebuild, prototype **B** behind a flag. Do not attempt C
until B is measured.

**Invariant:** the render thread must never wait on an encoder; a slot is reused only after its
fence says the encoder is done with it.

### D2. Async encoding

Enable `enableEncodeAsync=1` with a completion event per buffer, or keep synchronous and run one
thread per NVENC session. Measure 4K HEVC P6/P7 and two-session (stream + record) throughput.
**Do not** enable async without an event-based input-lifetime protocol; reusing a buffer before
completion corrupts output.

### D3. GPU frame contract for non-capture sources

Extend the existing `VideoFrame` GPU variant (`ferrous-core/src/frame.rs`, `SharedFrame` +
`SharedFence`) to media and browser:

- Media Foundation: keep the decoder's `ID3D11Texture2D` (NV12), wrap it as a shared texture, and
  publish with a fence. No `Map`.
- FFmpeg source: either use a hardware decoder that can expose a D3D11 texture, or accept the pipe
  for formats MF cannot open and document it.
- Browser: see D7.

**Invariant:** a frame's producer signals a fence; the compositor waits on it once; the producer
may reuse its buffer only after the consumer releases it.

### D4. Composition resolution policy

Render at the **maximum resolution any current consumer needs**:

- display/preview/projector needs base canvas → compose at base;
- encoder-only, output smaller → compose at output size (scale item transforms into that space);
- preview at preview width (already done via `set_preview_width`);
- vertical canvas is a separate canvas by design, not a second pass of the program scene.

This is O3. It must not change the picture: add a GPU/CPU parity test at the smaller size and a
VMAF/SSIM check against the base-res render.

### D5. Encoder sharing policy

Share one encoder (and its packet stream) when the *encoding* settings match: codec, input size,
output size, fps, rate control + bitrate/quality, preset, B-frames, lookahead, multipass, colour.
Do **not** share when dynamic bitrate is on for only one consumer, or when one output needs
different keyframe cadence (replay segments).

**Invariant:** a shared encoder must fan out packets without blocking the encoder thread; a slow
consumer drops or buffers (bounded), never back-pressures the encoder into the render thread.

### D6. Filter graph

Keep one pass per filter for v1 (it is simple and correct). Do these first:

- persistent uniform buffer + cached bind groups (dynamic offsets);
- pass texture dimensions in the uniform instead of `textureDimensions()` per tap;
- remove clears on passes that fully overwrite;
- trim the spare texture pools.

Fusing consecutive built-in filters into one shader is a later optimisation; it changes the
filter ABI, so do it after the rebuild settles.

### D7. Browser host

Current: CDP screencast PNG → CPU decode → BGRA upload, per frame. Options:

- **Interim:** switch screencast to JPEG (cheaper decode), honour dirty rects, skip identical
  frames. Small, measurable.
- **Proper:** host WebView2/CEF offscreen with a shared texture (D3D11) and publish it as a GPU
  frame. This is the OBS CEF path; it removes the PNG decode and the upload.

**Recommendation:** interim now, shared-texture host when the browser source is on the rebuild
critical path.

### D8. Measurement harness

**Landed (6f518c6):** `PipelineCounters` (passes, copies, readbacks, blits, submits, sessions, VRAM), the `FERROUS_PERF_LOG` `pipe/frame` line, `Engine::pipeline_counters()` and `render_bench` reporting. The remaining D8 work is the CI budget mode in P2-4 and per-engine %/p50–p95 latency, which need the external sampler or PIX.

Add a repeatable "pipeline budget" mode that reports, per frame:

- CPU: compose, upload, conversion, readback, copy-to-slot, submit;
- GPU: compose pass, filter passes, NV12 conversion, video-processor blt, copies;
- counts: `CopyResource`/`copy_texture_to_texture`, `VideoProcessorBlt`, `nvEncEncodePicture`,
  readbacks, frame repeats;
- VRAM: encoder slots + NV12 pool + spare pools.

Without counters, every task below is guesswork.

---

## 5. Backlog

Format: **ID — title**, then Why / Where / Do / Accept / Verify. Check the box when done and add a
one-line Result.

### P0 — structural, do during the rebuild

#### [ ] P0-1 - Share one encoder between stream and record when settings match

> **Structural sharing landed with P0-2 (a2eab59).** Identical configs now share one session and one
> canvas copy. Stream+record with matching *user* settings still do not share because the engine's
> target profiles differ (`multipass`/`b_ref` on for File, off for Stream); that is a P2-1 product
> decision (align the profiles or expose the knobs), not a missing mechanism.

- **Why:** O5. Two in-process NVENC outputs are two sessions, two canvas→slot copies, two encodes.
- **Where:** `ferrous-engine/src/lib.rs` `zero_copy_config`, `start_zero_copy`, `EncoderRequest`;
  `ferrous-render/src/gpu.rs` `add_encoder`, `feed_encoders`; `ferrous-output/src/lib.rs`
  `Output::start_encoded`.
- **Do:** hash the encoding-relevant `Config`; keep a map of live encoders keyed by that hash;
  attach a new output as a packet consumer instead of creating a session. Respect D5's exclusions.
  If sharing is not possible, at least reuse the **slot copy** for identical input sizes.
- **Accept:** stream + record with identical video settings run one NVENC session and one
  canvas→slot copy; packets reach both muxers; stopping one output does not stop the other; total
  GPU encode time and VRAM drop measurably.
- **Verify:** `FERROUS_PERF_LOG=1` encoder stats; GPUView/PIX copy count; record 10 min with both,
  check duration/AV sync; start/stop record while streaming repeatedly.

#### [x] P0-2 - Remove the per-output canvas copy (D1)

- **Why:** O4. `feed_encoders` copies the full canvas into every encoder's slot.
- **Where:** `ferrous-render/src/gpu.rs` `feed_encoders`, `add_encoder`;
  `ferrous-nvenc/src/encoder.rs` slot setup.
- **Do:** implement D1-A first (one copy per output group, shared slot). Then prototype D1-B:
  allocate the slot as a shared D3D12 resource, wrap it with `create_texture_from_hal`, and compose
  into it. Measure before choosing.
- **Accept:** one encoder = at most one full-canvas copy per frame; two identical encoders = one
  copy; D1-B removes it entirely with no fence stalls and no visual change.
- **Verify:** copy counter per frame; GPU time; static and moving scenes; 1080p and 4K.

#### [x] P0-3 — NVENC async + right-size the pool and lookahead

- **Why:** O11. `enableEncodeAsync=0`; lookahead 20 for recordings; pool `4+20+B` (27 textures at
  4K ≈ 335 MB).
- **Where:** `ferrous-nvenc/src/encoder.rs` `Session::initialize`, `GpuEncoder::new`,
  `Worker::repeat`, `begin`; `ferrous-engine/src/lib.rs` `zero_copy_config`.
- **Do:** implement async submission with an event per buffer and a documented input-lifetime
  protocol (or one thread per session as the low-risk variant). Size the pool as
  `B-frames + lookahead + 2`; set `output_delay` to the real reorder depth. Make lookahead
  configurable (default 8) and keep live streams at 0. Fix `begin` to scan all slots, not just
  `next`.
- **Accept:** 4K HEVC P6/P7 sustains the target fps with no `NEED_MORE_INPUT` stalls; first-packet
  delay and VRAM drop; stream + record overlapped; no packet reorder or B-frame timestamp bugs.
- **Verify:** encode a 10-minute 4K clip; check PTS/DTS monotonicity, keyframes, playback; measure
  first packet and VRAM before/after; two sessions at once.

#### [x] P0-4 — GPU frames for media (no decode readback)

- **Why:** O6. MF decodes NV12 on the GPU, then `mfmedia.rs` copies to staging and `Map`s it; the
  compositor uploads it again.
- **Where:** `ferrous-capture/src/mfmedia.rs` (staging/`Map` around the NV12 texture),
  `ferrous-core/src/frame.rs` (`VideoFrame::gpu`/`SharedFrame`), `ferrous-capture/src/ffsource.rs`.
- **Do:** keep the decoder texture, publish it as a shared GPU frame with a fence (D3). If MF gives
  a decoder-owned texture that cannot be shared, copy once into a ring slot and publish that.
  Document FFmpeg-only formats as CPU.
- **Accept:** hardware-decoded media has zero CPU plane copies; GPU usage stays flat; seeking,
  looping and pause still work; CPU fallback unchanged.
- **Verify:** `FERROUS_CAPTURE_STATS=1` (gpu path), PIX readback count, CPU% at 4K60.

#### [x] P0-5 — Browser source: stop decoding PNG on the CPU every frame

- **Why:** Browser is a per-frame lossless WebP/PNG decode + RGBA→BGRA swap + upload on the CPU.
- **Where:** `ferrous-capture/src/browser.rs` `decode_frame`, the screencast handler.
- **Do:** interim: request JPEG, decode once per delivered frame, skip identical frames, use dirty
  rects if the protocol provides them. Proper: D7 shared-texture host.
- **Accept:** CPU per browser frame drops by a large factor; a static page costs almost nothing;
  transparency and overlays still composite correctly.
- **Verify:** static and animated page at 1080p60; CPU% and frame time; visual diff.

#### [x] P0-6 — Compose encoder-only canvases at output resolution

- **Why:** O3. 4K canvas → 1080p output pays 4× fragment work.
- **Where:** `ferrous-render/src/gpu.rs` `GpuCompositor::new`/`ensure_nv12`, `ferrous-engine/src/lib.rs`
  `render_loop`, `compose_nested`.
- **Do:** when the only consumers are encoders at a smaller output and no display/preview needs the
  base size, create the compositor at the output size and scale item transforms into it. Keep the
  base path when a preview/projector is due. Gate per frame, like `main_reasons`.
- **Accept:** 4K→1080p GPU compose time approaches 1080p; preview still correct when it returns;
  VMAF/SSIM vs the old path within tolerance.
- **Verify:** render bench at 4K canvas/1080p output with preview off/on; compare frames.

### P1 — render and output efficiency

#### [ ] P1-1 — Fuse scaling into the NV12 conversion for the FFmpeg/CPU path

- **Why:** The GPU `Nv12Pass` samples the canvas with a bilinear tap and writes Y/UV; the layer
  scaler offers bicubic/Lanczos but the output scale does not. OBS has the same split (O3/O4).
- **Where:** `ferrous-render/src/gpu.rs` `Nv12Pass`, `nv12_shader`, `ensure_nv12`; `ferrous-output/src/convert.rs`.
- **Do:** use the selected scale filter (or at least bicubic) in the Y/UV shader; pass source/target
  dimensions as uniforms; keep one pass for Y and one for UV (do not regress to three).
- **Accept:** output-quality parity or better at the same bitrate; no extra pass; 4K→1080p GPU time
  unchanged or lower.
- **Verify:** SSIM/VMAF at fixed bitrate; `nv12_matches_a_reference_conversion` test; visual check
  on text.

#### [ ] P1-2 — Repeat without copying; use any free slot

- **Why:** `Worker::repeat` does `CopyResource` of the whole NV12 frame on every static tick;
  `begin` checks only the next slot.
- **Where:** `ferrous-nvenc/src/encoder.rs` `Worker::repeat`, `GpuEncoder::begin`.
- **Do:** re-encode the last registered resource (or mark the last slot in use and submit it
  again), and scan all slots for a free one. Keep the `hold_static`/`Idle` behaviour for Links.
- **Accept:** a static scene produces zero NV12 copies and zero skipped frames; moving scene
  unchanged.
- **Verify:** static 10-minute recording; copy counter; `repeats`/`skipped` stats.

#### [x] P1-3 — Filter pass overhead

> **Result:** built-in chains now fuse into one pass (B5): a 3-filter chain runs **1.00 pass/frame**
> instead of 3.00 in `render_bench filters`, and a 1080p timing harness measures **0.151 → 0.081
> ms/frame (−47 %)** for the same colour + chroma + LUT chain. Identity/default steps cost no pass
> (a defaults-only chain composes with 0.00 filter passes and byte-identical output). Fused output
> is **byte-identical** to the per-pass path (new test compares both paths on 24,576 bytes, 0
> differ; the shader rounds to 8-bit after each op exactly like the intermediate targets). Compose
> GPU time is unchanged at 0.01 ms, engine work 1.13 → 1.10 ms in the same binary (within noise);
> no extra copies or read-backs. A scroll is a fusion barrier and a second distinct LUT/mask starts
> a new pass, so long chains fall back cleanly. `FERROUS_NO_FILTER_FUSION=1` restores the per-pass
> reference. Deferred: the persistent dynamic-offset UBO/bind-group cache, dimensions in the
> uniform and spare-pool trimming; fusing removed most of the per-filter UBO/bind-group churn and
> the redundant clear.

- **Why:** per-filter uniform buffer + bind group allocation per frame; `textureDimensions()` per
  tap; redundant clears; untrimmed spare pools.
- **Where:** `ferrous-render/src/gpufx.rs`, `gpu.rs` shader/`prepare`, `spare`/`spare_yuv`.
- **Do:** persistent dynamic-offset uniform buffer, cached bind groups keyed by filter+texture,
  dimensions in the uniform, skip clears on full overwrite, trim pools to a high-water mark.
- **Accept:** filter-heavy scene CPU submit time drops; GPU time unchanged; identically filtered
  output (existing filter parity tests pass).
- **Verify:** `gpu_filter_chains_run_in_order`, `filtered_layers_do_not_disturb_unfiltered_ones`,
  `blend_modes_and_filters_match_the_cpu`; render bench `heavy`.

#### [ ] P1-4 — Gate GPU timestamps and cache env lookups; drop stale pending frames

- **Why:** `PERFORMANCE-AUDIT.md` open items; timestamp resolve/copy/map/read every composition.
- **Where:** `ferrous-render/src/gpu.rs` `take_perf_ms`/`collect`, `FERROUS_GPU_STATS` lookup.
- **Do:** only resolve when a stats consumer is active; cache the env flag at startup; discard
  pending after a long idle.
- **Accept:** no timestamp work when the stats dock is closed; no stale first frame.
- **Verify:** idle/active traces; stats dock open/closed.

#### [ ] P1-5 — Nested scenes on the GPU

> **Deferred by `GPU-BUDGET.md`:** a GPU nested-scene pass is classified as needs-proof/rejected because it can raise 3D work and VRAM. Do not start it without a measured product decision; the CPU path stays the correctness reference.

- **Why:** `compose_nested` CPU-composes at full canvas size and uploads every frame; largest
  structural cost for PiP/scene-in-scene.
- **Where:** `ferrous-engine/src/lib.rs` `compose_nested`; `ferrous-render/src/lib.rs`
  `compose_transparent`.
- **Do:** add a transparent GPU target/pass and composite nested scenes as a texture layer.
- **Accept:** nested scene costs one GPU pass, no CPU readback/upload; output identical.
- **Verify:** nested-scene render bench; pixel parity; CPU%.

#### [ ] P1-6 — Auxiliary renderer for multiview/projectors; studio at preview size; gate vertical

- **Why:** `PERFORMANCE-AUDIT.md` open items: auxiliary compositions drain the program pipeline;
  studio composes/reads back two full canvases; vertical composes when hidden.
- **Where:** `ferrous-engine/src/lib.rs` render loop, `set_pipelined`, studio/vertical paths;
  `ferrous-render`.
- **Do:** separate renderer/target for aux compositions; compose the studio preview at preview
  width; gate vertical on `preview_due`/visibility.
- **Accept:** program pipelining stays on with multiview/projector open; studio and vertical costs
  scale with preview size, not canvas size.
- **Verify:** frames-in-flight/pipeline stats; GPU time with multiview open; render bench.

#### [ ] P1-7 — GPU transitions

> **Deferred by `GPU-BUDGET.md`:** a GPU transition pass is classified as needs-proof/rejected (extra 3D work/VRAM for a few hundred ms). Keep the CPU path until a measurement and product decision justify it.

- **Why:** transitions blend on the CPU, allocate a full frame per frame, rebuild maps, disable
  pipelining.
- **Where:** `ferrous-render/src/transitions.rs`, `ferrous-engine/src/lib.rs` transition block.
- **Do:** a GPU pass for cut/fade/luma/matte/stinger; keep CPU path for fallback. Cache maps and
  reuse scratch frames.
- **Accept:** transitions keep 60 fps at 4K and do not disable pipelining; visual parity.
- **Verify:** transition stress test; frame time; visual diff.

#### [ ] P1-8 — Lanczos/bicubic cost

- **Why:** 12 `sin()` + 36 taps per pixel in the layer shader; `textureDimensions()` per tap.
- **Where:** `ferrous-render/src/gpu.rs` `kernel_sample`, `lanczos_w`.
- **Do:** precompute the window into a 1D LUT texture indexed by fractional offset; pass dimensions
  in the uniform; consider a separable two-pass implementation for large downscales.
- **Accept:** identical output within tolerance; GPU time drops when Lanczos/bicubic is selected.
- **Verify:** `bicubic_and_lanczos_are_sharper_than_bilinear`; per-pixel diff; render bench.

### P2 — quality and platform

#### [ ] P2-1 — Encoder defaults by target

Recordings currently use lookahead (20) and multipass; live streams do not. Expose the
latency/quality trade-off and right-size it per target. Replay should use live-ish settings.
**Where:** `zero_copy_config`, `ferrous-nvenc/src/lib.rs` `Config`.

#### [ ] P2-2 — Browser dirty rects / frame dedup

If P0-5 is the interim JPEG path, add dirty-rect upload and identical-frame skip.

#### [ ] P2-3 — 10-bit / HDR output path

Ferrous tone-maps HDR capture to SDR at ingest. If 10-bit output is on the roadmap, keep P010
end-to-end and do not tone-map to 8-bit early. **Decision needed;** do not start without a spec.

#### [ ] P2-4 — Pipeline budget bench in CI

> **Partially landed:** the counters and `render_bench` reporting shipped in D8 (6f518c6); the CI mode, per-engine % and p50/p95 latency are still open.

Make D8 a `render_bench` mode with pass/copy counters and a VRAM report; run it on the standard
scene set (light, heavy, vertical, nested, filters, 4K→1080p) so regressions are visible.

### P3 — additional Ferrous-specific findings (not OBS-derived)

These came from a second pass over this tree. They are independent of the OBS list; pick them up
when the P0/P1 work is done or when the affected path is being rewritten anyway.

#### [ ] P3-1 — FFmpeg sources: output NV12, not BGRA

- **Why:** `ffsource.rs` asks FFmpeg for `-pix_fmt bgra` (`ffsource.rs:297`). At 4K60 that is
  33.2 MB/frame through the pipe and a full decoder→RGB conversion inside FFmpeg; NV12 is
  12.4 MB/frame and is what the compositor already knows how to take.
- **Where:** `crates/ferrous-capture/src/ffsource.rs` (args, `parse_output_size`, the video thread).
- **Do:** request `-pix_fmt nv12`, read the two planes (pitch handling), and publish
  `VideoFrame::from_nv12`. Keep a BGRA fallback for inputs/outputs that cannot do NV12. Check CPU
  filters and the CPU renderer path still get pixels.
- **Accept:** pipe bytes and FFmpeg CPU drop by ~60%; the compositor's NV12 upload path is used;
  no visual or A/V-sync change.
- **Verify:** 4K60 file and webcam; CPU%, pipe byte counter, SSIM, audio sync.

#### [ ] P3-2 — Batch NV12 source conversion; cache its bind groups

- **Why:** `GpuCompositor::texture_for_nv12` creates a bind group, a command encoder and a queue
  submission **per NV12 source per frame** (`gpu.rs:1779-1831`), before the composite. With a
  capture card + webcam + media source that is three extra submits and three BGRA intermediates.
- **Where:** `crates/ferrous-render/src/gpu.rs` `texture_for_nv12`, `prepare`, `record`.
- **Do:** keep one "source conversion" command encoder for the frame and submit it once before the
  composite; cache the bind group on the stable `YuvSet`; longer term, add a YUV sampling path to
  the layer shader to remove the BGRA intermediate for unfiltered layers.
- **Accept:** N NV12 sources produce one extra submit (not N); no bind group created per frame;
  same pixels.
- **Verify:** three NV12 sources at once; GPU stats `nv12_passes`/submits; pixel diff.

#### [ ] P3-3 — Skip the canvas clear when it is covered; cull covered layers

- **Why:** `record` always uses `LoadOp::Clear` (`gpu.rs:2215`) even when the bottom layer is an
  opaque full-canvas capture, and it draws every layer even if a higher opaque full-canvas layer
  covers the ones below. The CPU path already has a pass-through fast path
  (`ferrous-render/src/lib.rs:637`); the GPU path does not.
- **Where:** `gpu.rs` `record`, `layer_draws`, `prepare`.
- **Do:** if the first drawn layer is opaque, unrotated, unfiltered and covers the canvas, use
  `LoadOp::Load` (or draw it unblended as the clear) and skip the clear. If a later layer is an
  opaque full-canvas layer, start drawing from it and skip everything below.
- **Accept:** no clear when covered; fewer draws; identical output.
- **Verify:** full-screen display/game capture scenes; pixel parity; GPU stats compose passes.

#### [ ] P3-4 — NV12 output in one pass (MRT)

- **Why:** `Nv12Pass` writes Y and UV in two separate full-screen passes (`fs_y`, `fs_uv`,
  `gpu.rs:2591-2602`). A single pass with two colour attachments can write both.
- **Where:** `gpu.rs` `Nv12Pass`, `nv12_shader`, `Nv12Pass::encode`.
- **Do:** one render pass, attachments `R8Unorm` (Y) and `Rg8Unorm` (UV), sampling the source once;
  keep the same row padding and readback layout.
- **Accept:** one conversion pass instead of two; same bytes and picture; GPU time lower.
- **Verify:** `nv12_matches_a_reference_conversion`; GPU stats `nv12_passes`.

#### [ ] P3-5 — Pipeline prime without a second composition

- **Why:** `compose_pipelined` records the same layers into **both** slots on the first call after a
  pipeline restart (`gpu.rs:1882-1883`). Transitions, studio mode and auxiliary compositions toggle
  pipelining, so this can happen often.
- **Where:** `gpu.rs` `compose_pipelined`.
- **Do:** record one slot and either copy/alias it into the second or accept one frame of latency
  without the duplicate record.
- **Accept:** pipeline start costs one composition; no visual change.
- **Verify:** transition/aux start frame time; render bench.

#### [ ] P3-6 — Reuse the preview readback buffer

- **Why:** `collect` allocates a fresh `Vec` for the preview every frame (`gpu.rs:2491`).
- **Where:** `gpu.rs` `collect`, `PreviewFrame`.
- **Do:** keep a per-slot preview buffer and reuse it; the consumer copies or takes it as today.
- **Accept:** no per-frame preview allocation; same preview.
- **Verify:** allocator counter/profiler; GPU preview on/off.

#### [ ] P3-7 — Reuse CPU conversion scratch

- **Why:** `convert.rs` `for_each_init` allocates two `dw*3` vectors and a `sw*3` temp per rayon
  worker per frame (`convert.rs:195`).
- **Where:** `crates/ferrous-output/src/convert.rs`.
- **Do:** thread-local or pooled scratch keyed by size; clear/reuse per row.
- **Accept:** no per-frame scratch allocation; same output.
- **Verify:** allocator counter; 4K software encode CPU%.

#### [ ] P3-8 — Refcounted encoded packets

- **Why:** the zero-copy sink copies each packet with `data.to_vec()` before handing it to the
  muxer (`ferrous-engine/src/lib.rs:713-716`), and the output path copies again in places.
- **Where:** `ferrous-engine/src/lib.rs` `start_zero_copy`; `ferrous-output/src/lib.rs`.
- **Do:** a pooled/refcounted encoded buffer, or a slab with explicit release; bounded.
- **Accept:** one copy less per packet; no lifetime bugs; no unbounded memory.
- **Verify:** high-bitrate 4K recording; CPU%; leak check over 30 min.

#### [ ] P3-9 — Remove O(n²) layer bookkeeping

- **Why:** `prepare` counts duplicate NV12 pictures by scanning all layers per layer
  (`gpu.rs:1913-1931`), and evicts cache keys with `keys.contains` per key (`gpu.rs:1945-1950`).
- **Where:** `gpu.rs` `prepare`.
- **Do:** a `HashMap<usize, u32>` for picture refs and a `HashSet<usize>` for live keys.
- **Accept:** no behaviour change; lower CPU with 50+ layers.
- **Verify:** render bench `heavy`; CPU time.

#### [ ] P3-10 — Snapshot engine state once per frame

- **Why:** the render loop locks `outputs`, `links`, `studio_scene` and `preview_cfg` several times
  per frame (`ferrous-engine/src/lib.rs` `render_loop`). Each lock is cheap alone; together they
  are avoidable contention with the UI.
- **Where:** `ferrous-engine/src/lib.rs` `render_loop`.
- **Do:** take one snapshot per frame and pass it down; keep the locks out of the per-layer loop.
- **Accept:** fewer lock acquisitions per frame; no behaviour change.
- **Verify:** lock contention profile; frame time under UI load.

---

## 6. Verification

### Commands

```powershell
cargo test --workspace
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu heavy
cargo run --release -p ferrous-engine --example render_bench -- 10 cpu light
```

Environment:

- `FERROUS_PERF_LOG=1` — frame time, stage split, missed frames, GPU pass times.
- `FERROUS_GPU_STATS=1` — GPU stats (only when a consumer is open, after P1-4).
- `FERROUS_CAPTURE_STATS=1` — delivered/accepted/tone-mapped and path (gpu/cpu).
- `FERROUS_NVENC_BREF=1` — force B-frame refs for testing (see the TikTok note in
  `ferrous-nvenc`).

### Metrics to record for every P0/P1 task

| Metric | How |
|---|---|
| Frame work avg/p95/max | `FERROUS_PERF_LOG` |
| Compose GPU ms | `take_perf_ms` / perf log |
| Canvas→slot copies/frame | GPUView, PIX, or a counter added in `feed_encoders` |
| `VideoProcessorBlt` ms | PIX/Nsight |
| NVENC submit + collect ms, first packet | encoder stats + timestamps |
| VRAM (dedicated) | Task Manager / `nvidia-smi` / `FERROUS_GPU_STATS` |
| CPU % (process and per stage) | Task Manager / ETW |
| Quality | SSIM/VMAF at fixed bitrate (`docs/BENCHMARKS.md`) |

### Quality gates

- GPU and CPU compositors still match (`nv12_sources_convert_on_the_gpu_byte_for_byte_like_the_cpu`,
  filter parity tests).
- No dropped frames in `render_bench` at the target fps.
- No A/V drift in a 30-minute record.
- No new per-frame allocation in the render/encode hot path (check with a profiler or a counter).

---

## 7. Do not regress

1. **Render thread never blocks** on a source, output, encoder, disk or network.
2. **Bounded queues with a drop/back-pressure policy.** No unbounded packet/frame queues.
3. **Fences, not sleeps.** GPU frames are handed off with a fence; a producer does not reuse a
   buffer until the consumer releases it.
4. **Read back only what this frame needs** (NV12 / JPEG-YUV / BGRA / none), as the engine does
   today.
5. **Idle canvas stays idle**, and a memoised scene stays memoised.
6. **GPU preview stays on the GPU** when the window shares the device.
7. **Same-LUID encoder device.** Never fall back silently to a different adapter.
8. **CPU fallback still works** and still matches the GPU picture.
9. **One program composition feeds all outputs**; do not add a per-output scene re-render.
10. **Capture copies only accepted frames**; never copy a frame that the cap will drop.

---

## Appendix A — OBS evidence, by area

### Render/compositing

- `libobs/obs-video.c`: `render_main_texture`, `output_frame`, mix reuse
  (`can_reuse_mix_texture`/`draw_mix_texture`), scale (`render_output_texture`), conversion
  (`render_convert_texture`), staging/readback.
- `libobs/obs-scene.c`: item transforms and per-frame size queries.
- `libobs/obs-source.c`: filter chain (`obs_source_process_filter_begin/end`), async frame cache.
- `libobs-d3d11`: state cache, constant buffers, `gs_stage_texture`/`Map`.
- Frontend: `OBSBasic_Preview.cpp`, `OBSProjector.cpp`, `Multiview.cpp`.
- Already good: `gs_texrender` per-frame reuse, transform caching, opt-in item texrender, base
  filter bypass, `resolution_close` guard, waitable swap chain.

### Encoders

- `libobs/obs-encoder.h`: `OBS_ENCODER_CAP_PASS_TEXTURE`, `encoder_frame`, `encode_texture`.
- `libobs/obs-video-gpu-encode.c`: GPU encode thread, 10-texture ring, keyed mutex.
- `plugins/obs-nvenc`: D3D11 register + private `CopyResource`, `enableEncodeAsync=0`, lookahead/
  buffer sizing, adapter 0.
- `plugins/obs-qsv11`, `obs-amf`, `obs-ffmpeg-vaapi`, `mac-videotoolbox`: per-frame copies.
- `plugins/obs-x264`: direct plane pointers; no per-frame memcpy.
- `frontend/utility/AdvancedOutput.cpp`: no encoder dedup.
- `media-io/video-io.c`: CPU encoder dispatch.

### Capture

- `plugins/win-capture/wgc-capture.c`, `winrt-capture.cpp`: copy on callback, 2× interval.
- `plugins/win-capture/duplicator.c`, `dc-capture.c`: DXGI duplication, BitBlt.
- `plugins/win-capture/game-capture.c`: shared texture, sRGB copy, shmem fallback.
- `plugins/obs-browser`: CEF OSR, shared texture reopen, dirty rects ignored.
- `shared/media-playback`: `av_hwframe_transfer_data` download; `sws_scale` fallback.
- Already good: WGC/DXGI stay GPU-resident; game capture shared texture; GPU YUV/PQ/HLG;
  pooled/refcounted async frames; `texcoords_centered` fast path; external begin-frame.

---

## Appendix B — Ferrous file map for these tasks

| Area | Files |
|---|---|
| Render loop, outputs, encoder requests | `crates/ferrous-engine/src/lib.rs` (`render_loop`, `zero_copy_config`, `start_zero_copy`, `EncoderRequest`, `compose_nested`) |
| Compositor, preview, NV12, shaders | `crates/ferrous-render/src/gpu.rs`, `lib.rs`, `gpufx.rs`, `filters.rs`, `transitions.rs` |
| NVENC | `crates/ferrous-nvenc/src/encoder.rs`, `lib.rs`, `sys.rs` |
| Capture shared ring / fences | `crates/ferrous-capture/src/gpu_ring.rs`, `dxgi.rs`, `wgc.rs`, `hdr.rs` |
| Media / browser / FFmpeg sources | `crates/ferrous-capture/src/mfmedia.rs`, `browser.rs`, `ffsource.rs` |
| Output process / CPU conversion | `crates/ferrous-output/src/lib.rs`, `convert.rs` |
| Frame / shared frame | `crates/ferrous-core/src/frame.rs` |
| Existing perf notes | `docs/archive/PERFORMANCE-AUDIT.md`, `docs/archive/PERFORMANCE.md`, `docs/BENCHMARKS.md` |

---

## Appendix C — Caveats and unverified items

- OBS numbers are arithmetic estimates from resolutions/formats, not measurements. Treat O2/O3/O4
  sizes as orders of magnitude, not targets.
- Unverified in OBS: direct registration of keyed-mutex shared textures with NVENC; whether WGC
  surfaces can be SRVs; VAAPI dmabuf reuse; the visual equivalence of cross-colour-space mix reuse.
- Ferrous status is code-reading at `ui/modern-shell` on 2026-12-03; the rebuild may already have
  changed it. Re-check the cited function before editing.
- The Ferrous NVENC path's D3D12→D3D11 copy is real even though the README's "zero copy" claim is
  true for system memory: the picture never visits RAM, but it does make a GPU→GPU copy into the
  encoder slot. D1 is about removing that copy.
- Do not turn "gamma-space blending" into "linear blending" as a drive-by. It changes the picture
  and needs a product decision.
- Do not enable async NVENC or shrink the pool without testing B-frames, lookahead, keyframes,
  PTS/DTS and two concurrent sessions.

---

## Appendix D — Task status log

| Task | Status | PR | Result |
|---|---|---|---|
| P0-1 encoder sharing | structural done | a2eab59 | Engine uses SessionGroup: identical configs share one session + one canvas copy; stream+record still split by target profiles (P2-1 decision). |
| P0-2 remove canvas copy | done | a2eab59 | One canvas→slot copy and one fence signal per encoder group; 2 identical consumers = 1 session, 1 copy/frame (was 2/2), byte-identical packets, independent detach. D1-B flag (`FERROUS_ENCODER_SLOT_SHARED=1`) composes into the slot: 20/20 direct, 0 copies, 0.966 ms, slot parity; not default (single group, no preview/B3). |
| GPU attribution 2026-12-05 | measured | - | 1080p60 NVENC = 11.6 % 3D vs libx264 **5.1 %**: +6.5 pp is the NVENC hand-off, not the encoder engine. Falsified with numbers: capture (no capture = 16.9 %), compose (`render_bench` 0.01-0.03 ms), canvas-slot copy (D1-B: 0 copies, 13.1 %), look-ahead (0 vs 8 = 9.6 vs 11.6 %), resolution (720p = 1440p = 10.9 %), preset. Remaining: the D3D11 video-processor BGRA-NV12 blit / its per-frame hand-off; `FERROUS_SKIP_VP_BLIT=1` measures it, then the same-device NV12 route (`docs/archive/wip/nv12/ANALYSIS.md`). Evidence: `docs/archive/wip/gpu/ATTRIBUTION.md`. D1-B default-on was tried and reverted (no 3D change, loses B3 tiling). |
| P0-3 NVENC async/pool | done (sync half) | 30058a6 | Pool 27→13 at 4K (−174 MB, 320→154 MiB); first packet 209 ms vs 415 ms; live 2/5 slots; `begin` scans all slots; DTS monotonic; async protocol documented, not enabled. |
| P0-4 GPU media frames | done | eaac23d | MF hardware decode publishes a shared BGRA ring slot + fence via the D3D11 video processor (no staging, no `Map`); ≤3 decoder samples held by event query, slot reuse by the ring guard. 4K60: ~3–8 % CPU, 0 readbacks, 60 fps vs ~19–31 % NV12 readback and ~218–330 % CPU-BGRA at 38–52 fps. FFmpeg-only formats stay CPU. |
| P0-5 browser frames | done (interim) | f881719 | Opaque pages switch to JPEG q95 after 8 opaque frames; identical payloads skipped; buffers reused. 13.18 → 3.81 ms/frame animated (~3.5×), ~6.5× less CPU/s, static pages ~0 after first frame; PSNR 44.4 dB vs lossless; transparent pages stay lossless. D7 host still open. |
| P0-6 compose at output res | done | e015379 | 4K canvas → 1080p compose when encoder-only: tile work 8160→2040 (−75 %), compose GPU ~20 % lower, no lagged frames; 640×360→320×180 e2e composes 320×180 with 60 tiles. Parity Auto/Area mean 0.003/max 1, Bilinear 0.078/2, SSIM 1.00000. Base fallback for shared ring/studio/transitions/vcam/Link/nested/in-process encoders/cross-aspect. |
| P1-1 scale+convert | done | 3555e10 | Output scaling fused into the NV12 Y/UV pass; gate accepts smaller same-aspect targets, engine plans one NV12 size per frame (Scaled/Canvas/Off). 4K to 1080p NVENC: compose GPU 7.50/12.0 % to 2.60/3.0 %, engine work 10.27 to 1.15 ms/frame, BGRA read-backs 1.00 to 0.00, 60 fps, SSIM 0.999546. Default (Auto/Bilinear) pixel-identical; new bgra_readbacks counter. Also fixed a latent vertical-canvas pixel-less-frame stall. |
| P1-2 repeat/no-copy | done | af35c85 | Static frames re-submit the same immutable NV12 input with a separate bitstream ring; 10-minute static run: 0 NV12 copies, 0 skipped ticks, one packet per tick. Hardware test is `#[ignore]`. |
| P1-3 filter overhead | done | | Built-in pointwise chains fuse into one pass (colour/chroma/LUT in the bench): filter passes 3.00 → 1.00/frame, 1080p chain GPU time 0.151 → 0.081 ms/frame (−47 %), byte-identical parity; identity defaults cost 0 passes; `FERROUS_NO_FILTER_FUSION=1` keeps the per-pass reference. |
| P1-4 timestamps/env/stale | open | | |
| P1-5 nested scenes GPU | open | | |
| P1-6 aux/studio/vertical | open | | |
| P1-7 GPU transitions | open | | |
| P1-8 Lanczos cost | open | | |
| P2-1 encoder defaults | open | | |
| P2-2 browser dirty rects | open | | |
| P2-3 10-bit/HDR output | needs decision | | |
| P2-4 pipeline budget bench | open | | |
| P3-1 FFmpeg NV12 | open | | |
| P3-2 batch NV12 conversion | open | | |
| P3-3 clear skip / occlusion | open | | |
| P3-4 NV12 MRT | open | | |
| P3-5 pipeline prime | open | | |
| P3-6 preview buffer reuse | open | | |
| P3-7 conversion scratch | open | | |
| P3-8 encoded packets | open | | |
| P3-9 O(n²) bookkeeping | open | | |
| P3-10 engine snapshot | open | | |
| B3 damage tiles | done | e7e8356 | Persistent canvas + 32 px damage tiles; 320x240 webcam over static 1440p: 2.7 % of tiles, compose GPU 0.006 ms, byte-identical parity. `FERROUS_NO_DAMAGE=1`, `FERROUS_DAMAGE_DEBUG=1`. |
| B4 static prefix | done | be9df4c | Bottom static run cached as one BGRA atlas, exact parity; 21 % lower wall, 29 % lower compose GPU; layer draws 4 to 2. `FERROUS_NO_STATIC_PREFIX=1`. |
| B2 held surfaces | done (opt-in) | a41ed25 | WGC and DXGI publish the API surface, no `CopyResource` in steady state; `MAX_HELD = 3`; DXGI held frames are not poolable (opt-in `FERROUS_CAPTURE_HOLD_DXGI=1` + watchdog). |
| B1 shared conversion ring | done | 5be7f4d | One BGRA to NV12 video-processor blit per encoder group feeds a 3-fence NV12 ring shared by every session, each on its own D3D11 device via NT handles (one device for two sessions returns NV_ENC_ERR_INVALID_DEVICE). Stream+record 640x360: 2 conversions / 2 copies / 6 BGRA / 12 NV12 to 1 / 1 / 3 / 10, 0 drops; at 1080p ~106 to ~68 MB encoder VRAM and one full-frame NV12 write removed per frame. Bounded 100 ms slot wait, then drop + repeat; render thread never waits. A different output size, colour space, adapter or non-NVENC encoder still needs its own ring. |
| M3 output recovery | done (uncommitted, 2026-12-04) | | Record/replay restart with the bounded 1/2/4/8 s backoff (5 attempts, 30 s forgiveness). A record restart writes a **new** segment (`… (recovered).mkv`, `… (recovered 2).mkv`; `ferrous_output::recovered_recording_path` never overwrites, the failed file is untouched) and the event/`recording_path` carry the real path; a replay restart opens a new ring generation directory and drops the old ring after its FFmpeg exits. Events use the existing `FailureClass` (device/network/disk/encoder/unknown) and permanent failures (bad path, full disk, unsupported codec) stop once. Zero-copy restarts force an IDR through `Consumer::keyframe_handle` → `SessionControl::force_keyframe` (existing `NV_ENC_PIC_FLAG_FORCEIDR` binding). File recordings add `-flush_packets 1` so a killed encoder leaves its packets. `cargo test -p ferrous-engine --test output_recovery_e2e`: attempts measured 1.46 s/2.57 s (1 s/2 s steps), failed file byte-identical, recovered segment 66 frames/2.25 s, replay 120 frames/4.02 s, non-recoverable one event. |
