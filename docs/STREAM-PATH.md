# The stream path: where frames are copied, and what NVENC settings cost

**Status:** measurement snapshot of branch `perf/obs-render`. The FFmpeg sweep and the in-process
matrix in §5 were measured at `600adcc`/`df02d01`. Since then `Config` has gained `tuning`,
`aq`/`aq_strength`, `lookahead_depth` and a `Multipass` mode (in flight when this was written), so
the knobs that §5 could only sweep through FFmpeg are now expressible in-process too; re-running the
in-process half with them is the obvious next step. The benchmark lives in
`crates/ferrous-nvenc/tests/stream_settings.rs` and is hardware-gated (`--ignored`).

**Machine:** RTX 4070 Ti SUPER (16 GB, driver 621.01), 32 GB RAM, Windows. Source: `testsrc2` with
animated noise, 300 frames at 60 fps, CBR 12 Mbps at 1080p60 and 25 Mbps at 1440p60.

This document answers two questions:

1. For each output path, how many CPU copies, GPU copies and readbacks a frame pays, and where it
   crosses a process boundary.
2. What the NVENC settings knobs cost (wall time, GPU/encoder utilisation) and buy (SSIM/PSNR/VMAF
   against the source) at a fixed bitrate — and therefore what Ferrous should default to.

## 0. Measured vs estimated

| Kind | How |
|---|---|
| **Measured** | Encode wall time and effective fps; BGRA GPU→CPU readback cost; SSIM, PSNR, VMAF; GPU/encoder utilisation (nvidia-smi, 250 ms); frame sizes in bytes. |
| **Measured elsewhere** | The scaled-NV12 CPU-conversion saving (1440p→1080p: 4.975 → 0.574 ms/frame) is from commit `b0479be`, which contains its own benchmark. |
| **Estimated** | NV12 readback cost (from the measured BGRA bandwidth and the byte ratio); CPU cost of BGRA→YUV/vcam conversion when it was not part of a measured path; GPU copy bandwidth per path; the "per frame" totals in the copy table. Estimates are marked *(est.)*. |

Caveats: the host also ran other builds during some runs, so throughputs are single 900-frame
steady-state measurements (the shorter repeats only estimate the spread) and utilisation is a
900-frame probe average. The quality metrics come from one deterministic encode per setting. Treat
differences under ~5% in fps and under ~0.001 SSIM as noise.

## 1. The frame model

A composed frame is a `VideoFrame` (`crates/ferrous-core/src/frame.rs`) that can carry:

- `data` — tightly packed BGRA8, `w*h*4` bytes. This is the only form every consumer can use.
- `nv12` — the same picture as BT.709 limited-range NV12, made by the GPU compositor.
- `gpu` — a shared D3D11 texture from WGC or a Link receiver (drawn directly, never read back).
- `src_nv12` — NV12 planes from a hardware decoder (uploaded/converted on the GPU).

The engine decides once per frame what the program picture must come back as (engine
`compose_*`/`program_bgra` policy): video NV12 when an output or a Hardware Link takes it, JFIF NV12
for a JPEG Link at canvas size, BGRA only when something on the CPU reads pixels (a CPU encoder, the
virtual camera when it is due, a transition, studio mode). One readback per view kind per frame,
cached on the frame.

The program picture is usually **pipelined**: the frame returned now was drawn on the previous tick,
so the GPU can finish the readback while the next composition runs (one frame of latency, no stall).
A transition, studio preview or a scene-target Link breaks the pipeline for that frame.

## 2. Path map (engine → output → encoder)

Legend: **CPU copy** = pixels copied by the CPU (memcpy, conversion, row copy). **GPU copy** = a GPU
blit/copy. **Readback** = texture → mapped buffer (the PCIe round trip). A "—" means none.

### 2.1 In-process NVENC (zero-copy on) — `ferrous-nvenc`

Compositor canvas → `wgpu` `copy_texture_to_texture` into one of 3 shared BGRA slots → D3D11 video
processor (BGRA → NV12, BT.709 limited, scaling if the output size differs) → NVENC → compressed
packet.

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| — (packet bytes only) | 1 BGRA canvas→slot copy per encoder + 1 BGRA→NV12 video-processor blit | — | none for pixels; compressed packets go to an FFmpeg muxer (`-c:v copy`) over a pipe |

Used by: recording, streaming (when `zero_copy_encoding` and the codec is NVENC), replay buffer, and
Hardware Links. This is the OBS model: the picture is encoded where it already is.

### 2.2 FFmpeg NVENC subprocess (fallback, CPU renderer, or `zero_copy_encoding` off)

Compositor converts to NV12 on the GPU when it can (`gpu_nv12_applies`: NV12 encoder, Ferrous
conversion, even canvas) → readback at the encoder's input size → pipe → FFmpeg uploads to the GPU
and encodes.

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| 1 row copy out of the mapped buffer (NV12 3.1 MB at 1080p, 5.5 MB at 1440p) | compositor NV12 pass + FFmpeg's upload | NV12 | pixels cross on stdin (pipe) |

If the encoder is not NV12 (libx264/libx265) or the conversion is set to FFmpeg, the frame is read
back as **BGRA** (8.3 / 14.7 MB) and converted on the CPU (rayon).

### 2.3 x264/x265 (software)

BGRA readback → CPU BGRA→YUV420 conversion → pipe → libx264 encode on the CPU.

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| full BGRA row copy + full-frame colour conversion | compositor only | BGRA 8.3 / 14.7 MB | pixels cross on stdin |

### 2.4 QSV / AMF / d3d12va (`h264_qsv`, `hevc_amf`, `hevc_d3d12va`, Vulkan…)

Same as 2.2: the compositor's NV12 is read back and piped; FFmpeg uploads it again with its own
`hwupload`/`d3d12va=…` device. There is no zero-copy hand-off from Ferrous's device to FFmpeg's.

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| 1 row copy (NV12) | compositor NV12 pass + FFmpeg upload | NV12 | pixels cross on stdin |

On this PC (NVIDIA only) QSV/AMF are not applicable; the path is listed for completeness.

### 2.5 Replay buffer

A normal FFmpeg output (`Target::Replay`) with the segment muxer; same copies as 2.2/2.3. Saving a
clip remuxes the segments with `-c copy` (compressed bytes only). The in-process encoder is used when
the settings allow, so a replay buffer on an NVENC codec is zero-copy. Replay is always "live": no
look-ahead and no multipass.

### 2.6 Link — Hardware, in-process encoder

Same as 2.1, but the compressed packets are wrapped in MPEG-TS (`es_mux`) and pushed into the
sender. `push_frame` returns immediately once `external_stream` is set.

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| — (MPEG-TS packet bytes) | 1 BGRA copy + 1 video-processor blit | — | compressed bytes over TCP |

### 2.7 Link — Hardware through FFmpeg

`LinkSender` runs its own FFmpeg: NV12 readback at link size when the GPU made NV12 at exactly that
size, otherwise BGRA readback + CPU conversion → pipe → FFmpeg encode → TCP.

### 2.8 Link — JPEG

BGRA readback, CPU colour conversion and JPEG encode (independent frames, not delta-coded), unless
the GPU made JFIF NV12 at exactly the link size, in which case the JPEG encoder reads the YUV
directly. The JPEG body crosses the process/network boundary; at high quality it is a few hundred KB
per frame.

### 2.9 Link — Lossless

BGRA readback → CPU delta/LZ4 encode → TCP. Lossless needs RGB precision, so the GPU's NV12 cannot
be used.

### 2.10 Virtual camera

Program frames are handed to a worker at 30 fps. When a send is due, the engine asks for a full BGRA
readback (only around the deadline), the worker converts BGRA→NV12 on the CPU and writes it to named
shared memory; the camera consumer is a separate process.

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| full-frame BGRA→NV12 conversion + shared-memory write | compositor only | BGRA 8.3 MB, ~30 times a second | NV12 in named shared memory |

### 2.11 UI preview

- Window on the compositor's device: `PreviewPass` draws a preview-sized RGBA copy into a texture
  egui samples. **No readback.**
- Preview on a separate device: preview-sized RGBA readback only (a fraction of the canvas).
- CPU compositor: the canvas is already BGRA.

### 2.12 Transitions

Two program frames are blended on the CPU into BGRA; if an encoder is active the blend is uploaded
again and composed so the encoder sees it (the GPU encoders otherwise get the canvas as it is).

| CPU copy | GPU copy | Readback | Process boundary |
|---|---|---|---|
| full-frame blend (+ upload staging) | re-upload + encoder copy | BGRA 8.3 / 14.7 MB | as the output |

### 2.13 Nested scenes

A nested scene is composed by a private CPU `Compositor` into BGRA, then uploaded as a layer texture
for the parent. Only the top level may take GPU-resident frames.

### 2.14 Projector / multiview

A full-canvas composition plus a CPU downscale/RGBA conversion (multiview runs at ~10 fps, the
projector at UI rate). Commit `b0479be` moves these to the GPU auxiliary preview pass, which removes
the full-canvas compose and CPU downscale.

### 2.15 Capture sources (for context)

- **WGC window capture**: the capture surface is copied once, GPU→GPU, into a 4-slot shared ring;
  the compositor opens the shared handle and samples it. No CPU pixels.
- **Desktop Duplication**: `AcquireNextFrame` → `CopyResource` into a ring slot (GPU). CPU readback
  only when a CPU consumer needs pixels.
- **Media Foundation camera/capture card**: hardware decode to NV12 (`src_nv12`); the GPU compositor
  uploads/converts; CPU consumers get `to_bgra()`.

## 3. Copy table (per frame, 1080p / 1440p)

| Path | CPU pixels | GPU copies | Readback | Boundary |
|---|---|---|---|---|
| In-process NVENC | 0 | BGRA copy 8.3 / 14.7 MB + VP blit | 0 | compressed only, pipe to muxer |
| FFmpeg NVENC (NV12, same size) | row copy 3.1 / 5.5 MB | NV12 pass + FFmpeg upload | 3.1 / 5.5 MB | stdin |
| FFmpeg x264/x265 | BGRA row copy + full BGRA→YUV conversion (8.3 / 14.7 MB) | upload | 8.3 / 14.7 MB | stdin |
| FFmpeg QSV/AMF/d3d12va | row copy 3.1 / 5.5 MB | NV12 pass + FFmpeg `hwupload` | 3.1 / 5.5 MB | stdin |
| 1440p canvas → 1080p NVENC (b0479be) | row copy 3.1 MB | scaled NV12 pass + upload | 3.1 MB | stdin |
| Replay (NVENC settings) | as the output | as the output | as the output | stdin |
| Link Hardware (in-process) | 0 | BGRA copy + VP blit | 0 | TCP |
| Link Hardware (FFmpeg) | as 2.2/2.3 at link size | + upload | NV12/BGRA | stdin + TCP |
| Link JPEG | JPEG encode on CPU | — | BGRA (or JFIF NV12 when exact) | TCP |
| Link Lossless | delta/LZ4 on CPU | — | BGRA | TCP |
| Virtual camera (due frame, ~30/s) | BGRA→NV12 + shared-mem write | — | BGRA 8.3 MB | named shared memory |
| UI preview (same device) | 0 | 1 preview-sized blit | 0 | — |
| UI preview (other device) | row copy, preview-sized | 1 preview blit | preview-sized RGBA | — |
| Transition | full-frame blend | re-upload + encoder copy | BGRA | as output |
| Nested scene | full CPU compose | upload | BGRA per nested layer | — |

## 4. Measured costs

### 4.1 BGRA readback (texture → mapped buffer → row copy)

60 iterations of: copy a BGRA texture into a readback-heap buffer on a copy queue, wait on a fence,
map and copy the rows into a `Vec` — the same shape as `GpuCompositor::collect`.

| Size | ms/frame | MB/frame | Effective |
|---|---|---|---|
| 1920×1080 | **1.58** | 8.3 | 5.2 GB/s |
| 2560×1440 | **2.33** | 14.7 | 6.3 GB/s |

An NV12 readback is 37% of the bytes; at the measured bandwidth that is **~0.6 ms at 1080p and
~0.9 ms at 1440p (est.)**, plus the same map overhead.

### 4.2 In-process zero-copy vs FFmpeg NVENC

Identical source, codec and settings (P5, HQ, no look-ahead, 2 B-frames, CBR), 900 frames:

| Size / path | fps | ms/frame | 3d% | enc% |
|---|---|---|---|---|
| 1080p, in-process | 302.3 | 3.31 | 8 | 50 |
| 1080p, FFmpeg subprocess | 275.7 | 3.63 | 10 | 45 |
| 1440p, in-process | 167.0 | 5.99 | 20¹ | 48 |
| 1440p, FFmpeg subprocess | 161.3 | 6.20 | 8 | 46 |

¹ one 36% sample; the average of the rest is 7%.

The zero-copy path is **+9.6% throughput at 1080p and +3.5% at 1440p** — but both are 2.7-4.6×
faster than real time, so the point is not fps: it is that no pixels cross PCIe, no row copy runs on
the CPU, and no FFmpeg process uploads a 3.1 MB frame 60 times a second. At 60 fps the FFmpeg path
moves **186 MB/s up** (NV12 upload) and **186 MB/s down** (readback) at 1080p, 332 MB/s each way at
1440p; the in-process path moves 0 over PCIe (one 8.3/14.7 MB GPU-to-GPU copy inside the card).

## 5. Settings matrix

`3d%` is nvidia-smi `utilization.gpu` (SMs/graphics), `enc%` is `utilization.encoder` (NVENC ASIC).
Both are whole-GPU averages over a 900-frame probe; treat ±5 points as noise. Quality is against the
source at the same bitrate.

### 5.1 1080p60, CBR 12 Mbps

FFmpeg `h264_nvenc`, 900 frames in one process; the in-process rows use `GpuEncoder` (tuning
HQ, AQ always on, look-ahead 0/20 — what `Config` exposed when these were measured). `×` is
throughput relative to the FFmpeg P5 default row. VMAF (libvmaf, default model) was run on the
decision-relevant rows only; a dash means it was not measured, not that it failed.

| path | preset / knobs | fps | ms/f | 3d% | enc% | SSIM | PSNR | VMAF | ×P5 |
|---|---|---|---|---|---|---|---|---|---|
| ffmpeg | p1 | 633.5 | 1.58 | 19 | 37 | 0.9130 | 37.85 | — | 2.30 |
| ffmpeg | p3 | 607.0 | 1.65 | 18 | 38 | 0.9144 | 38.12 | — | 2.20 |
| ffmpeg | **p5 (default)** | 275.7 | 3.63 | 10 | 45 | 0.9147 | 38.18 | 95.54 | 1.00 |
| ffmpeg | p7 | 261.1 | 3.83 | 10 | 46 | 0.9153 | 38.39 | — | 0.95 |
| ffmpeg | p5 tune=ll | 275.9 | 3.62 | 8 | 44 | 0.9141 | 38.00 | — | 1.00 |
| ffmpeg | p5 tune=ull | 274.7 | 3.64 | 8 | 41 | 0.9141 | 38.00 | — | 1.00 |
| ffmpeg | p5 mp=qres | 293.7 | 3.40 | 10 | 41 | 0.9151 | 38.32 | 95.87 | 1.07 |
| ffmpeg | p5 mp=fullres | 268.1 | 3.73 | 10 | 44 | 0.9150 | 38.26 | — | 0.97 |
| ffmpeg | p7 mp=fullres | 237.2 | 4.21 | 8 | 43 | 0.9156 | 38.55 | — | 0.86 |
| ffmpeg | la=8 | 274.1 | 3.65 | 9 | 43 | 0.9150 | 38.36 | — | 0.99 |
| ffmpeg | la=16 | 267.4 | 3.74 | 8 | 45 | 0.9150 | 38.36 | 95.83 | 0.97 |
| ffmpeg | la=16 + temporal AQ | 265.1 | 3.77 | 9 | 41 | 0.9149 | 38.34 | 95.82 | 0.96 |
| ffmpeg | spatial AQ off | 273.7 | 3.65 | 9 | 41 | 0.9155 | 38.61 | 96.37 | 0.99 |
| ffmpeg | 0 B-frames | 280.0 | 3.57 | 7 | 40 | 0.9153 | 38.68 | 96.52 | 1.02 |
| ffmpeg | 4 B-frames | 271.7 | 3.68 | 7 | 41 | 0.9129 | 37.48 | 94.29 | 0.99 |
| ffmpeg | p7 + fullres + la16 + taq + bf4 | 240.7 | 4.15 | 10 | 47 | 0.9155 | 38.54 | 96.24 | 0.87 |
| inproc | p5 | 302.3 | 3.31 | 8 | 50 | 0.9145 | 37.97 | — | 1.10 |
| inproc | p5 look-ahead (20) | 288.1 | 3.47 | 9 | 45 | 0.9145 | 38.12 | — | 1.04 |
| inproc | p5 multipass (qres) | 321.5 | 3.11 | 8 | 47 | 0.9149 | 38.08 | — | 1.17 |
| inproc | p5 0 B-frames | 304.0 | 3.29 | 10 | 46 | 0.9149 | 38.42 | — | 1.10 |
| inproc | p5 4 B-frames | 274.7 | 3.64 | 7 | 42 | 0.9124 | 37.30 | — | 1.00 |
| inproc | p1 | 781.3 | 1.28 | 16 | 39 | 0.9129 | 37.67 | — | 2.83 |

### 5.2 1440p60, CBR 25 Mbps

| path | preset / knobs | fps | ms/f | 3d% | enc% | SSIM | PSNR | VMAF | ×P5 |
|---|---|---|---|---|---|---|---|---|---|
| ffmpeg | p1 | 392.1 | 2.55 | 18 | 41 | 0.9138 | 38.30 | — | 2.43 |
| ffmpeg | p3 | 384.7 | 2.60 | 18 | 41 | 0.9152 | 38.61 | — | 2.39 |
| ffmpeg | **p5 (default)** | 161.3 | 6.20 | 8 | 46 | 0.9157 | 38.71 | 96.54 | 1.00 |
| ffmpeg | p7 | 149.4 | 6.69 | 8 | 46 | 0.9160 | 38.84 | — | 0.93 |
| ffmpeg | p5 mp=fullres | 154.4 | 6.48 | 8 | 45 | 0.9157 | 38.72 | — | 0.96 |
| ffmpeg | p7 mp=fullres | 137.9 | 7.25 | 8 | 46 | 0.9162 | 38.97 | — | 0.85 |
| ffmpeg | la=16 | 153.4 | 6.52 | 8 | 46 | 0.9160 | 38.81 | 96.72 | 0.95 |
| ffmpeg | la=16 + temporal AQ | 157.8 | 6.34 | 8 | 46 | 0.9160 | 38.81 | 96.72 | 0.98 |
| ffmpeg | spatial AQ off | 161.7 | 6.19 | 7 | 45 | 0.9162 | 39.14 | 97.27 | 1.00 |
| ffmpeg | 0 B-frames | 167.6 | 5.97 | 8 | 46 | 0.9160 | 39.15 | 97.40 | 1.04 |
| ffmpeg | 4 B-frames | 161.4 | 6.20 | 9 | 45 | 0.9140 | 37.87 | 95.03 | 1.00 |
| ffmpeg | p7 + fullres + la16 + taq + bf4 | 142.3 | 7.03 | 8 | 47 | 0.9161 | 38.96 | 96.84 | 0.88 |
| inproc | p5 | 167.0 | 5.99 | 7¹ | 48 | 0.9153 | 38.45 | — | 1.04 |
| inproc | p5 look-ahead (20) | 166.0 | 6.02 | 7 | 48 | 0.9154 | 38.48 | — | 1.03 |
| inproc | p5 multipass (qres) | 183.5 | 5.45 | 7 | 48 | 0.9156 | 38.60 | — | 1.14 |
| inproc | p5 0 B-frames | 174.6 | 5.73 | 8 | 48 | 0.9155 | 38.88 | — | 1.08 |
| inproc | p5 4 B-frames | 163.4 | 6.12 | 6 | 45 | 0.9135 | 37.72 | — | 1.01 |

¹ one 36% sample; the average of the rest is 7%.

In-process SSIM/PSNR are measured against the `yuv420p` source, but the encoder saw
BGRA→video-processor→NV12; that colour round trip costs ~0.2 dB PSNR relative to the FFmpeg path and
is not a setting difference. The 1440p in-process `p7 + multipass` row is missing because it fails —
see §11.

## 6. Reading the matrix

**At a fixed CBR the quality spread is small; the throughput spread is 2-5×.** Every setting lands
between SSIM 0.9129-0.9156 and VMAF 94.3-96.5 at 1080p, and 0.9135-0.9162 / 95.0-97.4 at 1440p.
That is expected: the rate control, not the encoder tools, is the binding constraint at 12/25 Mbps
on this content. Choose settings for throughput and latency, not for the third decimal of SSIM.

- **Presets.** P1 is 2.3× the throughput of P5 and loses 0.19% SSIM / 0.33 dB PSNR. **P3 is the
  surprise: 2.2× P5's throughput and within 0.03% SSIM / 0.06 dB** at 1080p, and +2.4× at 1440p
  within 0.05% SSIM. P7 costs 5-7% versus P5 for +0.07% SSIM. So the useful speed lever is
  P5→P3 (or even P1 at 1440p), not P5→P7.
- **Tuning.** `ll` and `ull` encode at the same speed as `hq` here (the pipeline is not
  latency-limited when look-ahead is off) and score 0.07% SSIM lower. They change frame pacing and
  latency, not throughput at 60 fps.
- **Multipass.** `qres` is *faster* than disabled in both paths (294 vs 276 fps; in-process 321 vs
  302) and slightly better (VMAF +0.33). `fullres` costs 3% at P5 for no measurable quality gain;
  combined with P7 it is 14% below the P5 default (237 vs 276 fps) for +0.09% SSIM. The
  quarter-resolution first pass is essentially free on this GPU and helps rate control; the
  full-resolution one is not worth it for a live stream.
- **Look-ahead.** Depths 8 and 16 buy no measurable VMAF at these bitrates (95.83 vs 95.54) and cost
  3-5% throughput plus one frame of latency per 8 frames of depth. Temporal AQ on top changes nothing
  measurable. Keep both off for streaming; look-ahead earns its latency only at quality (CQ) targets,
  which this CBR sweep does not model.
- **Adaptive quantisation.** Turning spatial AQ off scores *better* on this content (VMAF +0.83,
  PSNR +0.43 dB) at the same speed. AQ moves bits into flat/dark areas where SSIM/VMAF see no
  reward; on real content it is the anti-banding tool. Keep it on (OBS does), but it is not a
  quality win in these metrics.
- **B-frames.** 4 B-frames is the one clear regression: −1.25 VMAF at 1080p, −1.5 at 1440p, and
  slower. 0 B-frames scores best here (+1 VMAF over 2) — an artefact of noisy synthetic content
  under CBR, where temporal prediction has little to gain; on real content 2 B-frames is the
  compression win. Do not go to 4; 2 is the safe default.
- **The "maximum quality" combination** (P7 + fullres + la16 + temporal AQ + 4 B-frames) costs 13%
  throughput for +0.03% SSIM / +0.7 VMAF over the P5 default. That is a recording setting, not a
  streaming one.

## 7. CUDA/3D versus the encoder ASIC

Measured: `enc%` stays between 37% and 50% across the whole matrix, i.e. the NVENC ASIC is busy
about half the time while encoding 4-10× faster than real time. At 60 fps it would be ~4-10% busy:
**the ASIC is never the constraint for a 60 fps stream on this card.** `3d%` tracks how many frames
per second are *moved and analysed*, not the preset: P1/P3 at 600+ fps push 18-19% (their upload
bandwidth), P5 at 276 fps is 10%, and the in-process path at 302 fps with no upload is 8%.

What runs where (ASIC/fixed-function vs SMs), with the measured throughput cost where it shows:

| Feature | Engine | Measured cost here |
|---|---|---|
| Motion estimation, transform/quant/entropy, rate control, spatial AQ, B-frame coding | NVENC ASIC | in `enc%`; no separate SM spike |
| Preset ladder P1…P7 (more tools / more analysis) | ASIC + some GPU-side analysis | 2.3× throughput P1 vs P5 |
| Canvas→slot copy, video-processor BGRA→NV12, FFmpeg upload | GPU copy / video processor (3D queue) | visible in `3d%`; 8-19% at 4-10× realtime |
| Look-ahead (and temporal AQ) | CUDA/3D (documented) | −3…−5% throughput, +1 `3d` point, +latency |
| Multipass first pass, qres/fullres | CUDA/3D (documented) | qres ≈ free; fullres −3…−14% |
| B-frames as references, hierarchical B | ASIC | −1.5 VMAF at bf4, slower |

"Documented" means NVIDIA's NVENC programming guide describes look-ahead and multi-pass as GPU
(CUDA) work; this benchmark measures their *cost*, not their engine attribution directly.

## 8. What a GPU-bound gamer should turn off first

In order, by measured cost per unit of quality:

1. **Look-ahead / temporal AQ.** Extra CUDA work every frame, extra latency, no measurable quality
   gain at stream bitrates. Off.
2. **Full-resolution multipass** (what P6/P7 recordings ask for). −3% at P5, −14% at P7, for
   ≤0.09% SSIM. Use `qres` or disabled.
3. **Preset P7 → P5 → P3.** 2.2× throughput from P5 to P3 for 0.03% SSIM. If the game is GPU-bound,
   P3 is the right streaming preset on this card.
4. **B-frames 4 → 2.** Four is worse in every metric here *and* slower.
5. **Leave alone:** spatial AQ (ASIC, no throughput cost), CBR, `hq` tuning, 2 B-frames.

The encoder ASIC lives beside the game's 3D pipeline, so `enc%` is not what costs a gamer frames.
The 3D/analysis work (look-ahead, first pass), the frame copies and the PCIe readbacks are — which
is why the zero-copy path matters more than the preset.

## 9. Recommended streaming default

**P5, tune HQ, multipass qres, 2 B-frames, look-ahead off, temporal AQ off, spatial AQ on, CBR.**

Measured at 1080p60/12 Mbps: **293.7 fps (4.9× real time), 3.40 ms/frame, SSIM 0.9151, PSNR 38.32,
VMAF 95.87**; the current Ferrous live default (multipass disabled) is 275.7 fps / 0.9147 / 38.18 /
95.54. In other words `qres` is free-to-positive here and matches OBS's NVENC streaming defaults.

- If the machine is GPU-bound in game: **P3, qres off, 2 B-frames, look-ahead off, AQ on** — 607 fps
  at 1080p, within 0.03% SSIM of P5.
- If it is CPU-bound (x264 fallback): use the NVENC path whenever possible; x264 pays a full BGRA
  readback plus a full-frame CPU conversion per frame at 60 fps.
- Recording: **P7 + fullres + 2 B-frames**, look-ahead only with a quality (CQ) target, AQ on. Do not
  use 4 B-frames. P6/P7 full-res multipass now has a hardware regression test.

"No substantial quality loss" holds for everything recommended: the deltas against the best measured
combination are under 0.1% SSIM and under 1 VMAF point.

## 10. Zero-copy wins for Ferrous, prioritised

Already done on this branch: **scaled NV12 for FFmpeg outputs** (`b0479be`). A 1440p canvas feeding a
1080p output used to force a 14.7 MB BGRA readback plus a 4.975 ms CPU conversion; it now gets 3.1 MB
of GPU-made NV12 and a 0.574 ms CPU row copy (54.8 dB / 0.9999 SSIM against the old converter). That
is the largest single readback removed so far.

What is left, in impact order. "Impact" is per frame at 60 fps unless stated; bytes are for 1080p
(1440p in brackets).

1. **Give in-process encoders the compositor's NV12 instead of BGRA.**
   Today each in-process encoder copies the full BGRA canvas (8.3 [14.7] MB) GPU→GPU and then runs a
   video-processor BGRA→NV12 blit. When the compositor already made NV12 for an FFmpeg output or a
   Link, an encoder could copy that plane pair instead: 3.1 [5.5] MB and no VP blit.
   *Impact:* 5.2 [9.2] MB less GPU bandwidth and one blit per encoder per frame — with stream +
   record + replay that is ~10-18 MB/frame and three blits. At 60 fps, 0.3-1.1 GB/s of VRAM
   bandwidth. Throughput is already sufficient, so this is a GPU-contention/thermals win, not fps.
   *Risk:* medium — colour pipeline must stay bit-exact (the compositor's NV12 and the VP's NV12
   differ by rounding), the input size/scaling contract changes, and a session restart is needed
   when the NV12 source appears or disappears.
   *Status:* the `Config::reconfigure_plan` groundwork (`90711bd`) is what a live session switch
   needs, so this can be done without tearing the encoder down when the NV12 source appears.

2. **Virtual camera from NV12.**
   At 30 fps the engine reads back full BGRA (8.3 [14.7] MB) and the worker converts BGRA→NV12 on the
   CPU before writing shared memory. Read back the GPU's NV12 when it exists (3.1 MB) and skip the
   conversion; when no output runs, ask the compositor for NV12 at 1920×1080 instead of BGRA.
   *Impact:* −5.2 [−11.6] MB per due frame, ~156-350 MB/s at 30 fps, and ~2-4 ms of CPU per due
   frame (est.).
   *Risk:* low-medium — the vcam needs 1920×1080 NV12 regardless of canvas size, so the view policy
   must include it and scale.

3. **Transitions on the GPU.**
   A transition blends two BGRA frames on the CPU and, when an encoder is active, uploads the blend
   and re-composes it. Doing the blend as a shader pass and letting the encoder read the composed
   texture removes a readback, an upload and a full-frame CPU blend per transition frame.
   *Impact:* ~1 readback + 1 upload + 2-6 ms CPU per frame while a transition plays (est. from the
   measured readback cost: 1.6 [2.3] ms each way).
   *Risk:* medium — transition kinds (stingers, mattes), colour and the bit-exact preview tests.

4. **Nested scenes composed on the GPU.**
   A nested scene is composed by a CPU compositor into BGRA and uploaded as a layer texture every
   frame. Composing it into a GPU texture (texrender-style) removes a full-canvas CPU compose and an
   upload per nested layer.
   *Impact:* one 8.3 [14.7] MB upload + one full CPU compose per nested layer per frame — the
   largest per-frame win for setups that nest scenes, zero for setups that do not.
   *Risk:* high — filters, transforms, colour handling and the CPU/GPU parity tests.

5. **A shared-texture hand-off for FFmpeg's hardware encoders** (`h264_qsv`, `hevc_amf`,
   `*_d3d12va`, Vulkan). These still read back NV12 and let FFmpeg upload it again. Only relevant on
   non-NVIDIA GPUs, where the in-process NVENC path does not exist.
   *Impact:* removes one readback + one upload per frame on those vendors.
   *Risk:* high (FFmpeg device sharing and driver quirks) and low priority on NVIDIA hardware.

No Link wire changes are proposed; every item above stays inside the sender/receiver.

## 11. Gaps in the benchmark harness

- **`Config` did not expose the knobs when §5 was measured.** Tuning was hard-coded to
  `NV_ENC_TUNING_INFO_HIGH_QUALITY`; spatial AQ was always on; look-ahead was a bool (0 or 20
  frames); multipass was a bool whose mode was chosen by preset (`qres` below P6, `fullres` at
  P6/P7). Those rows in §5 are therefore FFmpeg-only. `Config` now exposes `Tuning`,
  `aq`/`aq_strength`, `lookahead_depth` and `Multipass`, and the harness's `config()` helper has
  been adapted; re-running the in-process half with the new fields replaces the FFmpeg proxy with
  the production path. The one knob still missing is the B-frame hierarchy: `b_ref` is HEVC-only
  and there is no way to ask for a specific reference mode.
- **P7 + multipass used to fail in the in-process encoder; fixed.** The surface/bitstream pool was
  too small for full-resolution multipass (`4 + look-ahead + B-frames` versus FFmpeg/OBS's
  `max(4, frameIntervalP·2·2)`), and the worker locked a bitstream before `N−1` pictures were in
  flight, which the SDK rejects as status 8 (`NV_ENC_ERR_INVALID_PARAM`). The pool now uses the
  FFmpeg/OBS surface count and primes to `N−1` like FFmpeg's `async_depth` / OBS's
  `output_delay`. A reversed `reconfigure_plan` argument was also fixed. Hardware regression tests
  cover P6/P7 × Qres/Full at 1080p/1440p and a recording-shaped P7+Full+look-ahead-20 session;
  measured 264.9 fps at 1080p and 143 fps at 1440p. Priming to `N−1` raises output delay (11 frames
  at 2 B-frames versus 5 before); look-ahead configurations were already at that depth.
- **Utilisation is whole-GPU.** Per-process Windows GPU Engine counters cost ~1 s per query on this
  machine, too slow for a 1-5 s encode, so `nvidia-smi` is sampled instead. The final run checked
  that no other GPU client was busy, but the numbers still include the desktop compositor.
- **Quality content is synthetic.** `testsrc2` + noise is reproducible and detail-rich, but it is
  not a game or a face; B-frame and AQ conclusions should be re-checked on real footage before they
  become product defaults.
- **No 10-bit, HEVC or AV1 sweep.** The harness is H.264 8-bit here; the same code path drives HEVC
  and AV1, but their cost/quality curves differ.

## 12. Reproducing

The test is hardware-gated and lives in `crates/ferrous-nvenc/tests/stream_settings.rs`:

```text
cargo test -p ferrous-nvenc --test stream_settings -- --ignored --nocapture
```

It needs an NVIDIA GPU with NVENC and `ffmpeg` on `PATH` (with `h264_nvenc`; VMAF is skipped if
`libvmaf` is missing). Environment knobs:

| Variable | Meaning |
|---|---|
| `FERROUS_BENCH_FRAMES` | source frames, default 300 |
| `FERROUS_BENCH_RES` | `1080`, `1440`, or both (default `1080,1440`) |
| `FERROUS_BENCH_DIR` | scratch directory (source + outputs); needs ~5 GB free at 1440p |
| `FERROUS_BENCH_REPEATS` | short encodes per case for the spread, default 2 |
| `FERROUS_BENCH_ONLY` | only cases whose label contains this string |
| `FERROUS_BENCH_SKIP_FFMPEG` | set to run only the in-process half (empty still counts as set) |
| `FERROUS_FFMPEG` | FFmpeg executable |

The measured tables above come from `results.md`, which the test writes next to its scratch files.
Note that a different commit may be checked out while other agents work on the branch; the full run
reported here was made from `600adcc` in a separate worktree because `ferrous-nvenc` was mid-edit at
the time. The file was then verified in place:

```text
cargo test -p ferrous-nvenc --test stream_settings --no-run
FERROUS_BENCH_FRAMES=60 FERROUS_BENCH_RES=1080 cargo test -p ferrous-nvenc --test stream_settings -- --ignored --nocapture
```

(warning: `FERROUS_BENCH_*` are Windows/PowerShell `$env:...` there; the shell above is shown for
brevity). A full sweep takes about 9 minutes for both resolutions on this machine.
