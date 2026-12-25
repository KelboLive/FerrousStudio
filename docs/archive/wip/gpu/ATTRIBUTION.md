# GPU path attribution — where the 10–15 % 3D actually goes

**Status:** measured 2026-12-05 on the owner's RTX 4070 Ti SUPER, `ui/modern-shell`.
Every number below is `\GPU Engine(pid_<ferrous_qt>_…_engtype_3d)\Utilization Percentage`,
single instance, sampled ~1 s for 35–45 s during a 1080p60 NVENC recording of the default scene.
This document exists because four plausible explanations were measured and **falsified**; do not
re-open them without a new measurement.

## 1. The pipeline, per recorded frame

| # | Step | Device / queue | Counter |
|---|---|---|---|
| 1 | compose the canvas (sources → BGRA8) | D3D12, 3D | `compose passes 1.00`, `GPU per pass 0.01–0.03 ms` |
| 2 | canvas → encoder group's shared BGRA slot | D3D12, 3D | `canvas copies 1.00`, `slot copies 1.00` |
| 3 | BGRA slot → NV12 (video processor) | **D3D11, second device** | `vp blits 1.00`, `conversions 1.00` |
| 4 | NV12 → bitstream | NVENC | `encode submits 1.00`, `engtype_VideoEncode` |
| — | preview ring (when the pane paints) | D3D12, 3D | `canvas copies` +1, `program ring request` |

The compositor itself is cheap: `render_bench` reports **compose GPU 0.01–0.03 ms** with 3 layers, and
the app's own timestamps agree.

## 2. Measurements

| Configuration | 3D avg / peak | VideoEncode | Verdict |
|---|---|---|---|
| NVENC, display capture, 1080p60 | **10.9 % / 15.6 %** | 5.6–6.0 % | baseline |
| **libx264** (FFmpeg process), same scene | **5.1 % / 11.6 %** | – | NVENC path costs **+5.8–6.6 pp** |
| NVENC, `FERROUS_NVENC_LOOKAHEAD=0` | **9.6 % / 16.9 %** | 5.6 % | look-ahead is **2.0 pp**, not the rest (validated run: encoder session present, VideoEncode 6.2 vs 5.6 %) |
| NVENC, **B-frames 0** | **10.5 % / 17.8 %** | 6.5 % | B-frames are **1.7 pp** of the 12.2 % default |
| NVENC, **low-GPU profile** (B=0, look-ahead 0, p3) | **10.0 % / 16.1 %** | 4.9 % | the whole feature surface is **2.2 pp**; the rest is the hand-off |
| NVENC, p1 vs p4 | 9.0 % vs 10.5 % | 3.3 % vs 6.0 % | preset moves VideoEncode, not the 6 pp |
| NVENC, **D1-B** (`slot_shared=1`) | 13.1 % / 18.5 % | – | both copies removed (`canvas copies 0`, `slot copies 0`), 3D **did not fall**; also loses B3 tiling |
| NVENC at 720p vs 1440p canvas | **10.9 % vs 10.9 %** | – | not pixel-bound |
| NVENC, **no display capture** (test pattern) | 16.9 % / 23.3 % | – | capture is **not** the cost; the pattern is a heavier compose |
| `render_bench` `encode` scene (no shell, no capture) | 12.7 % / 19.6 % | – | reproduces in isolation |

Falsified, with evidence: capture ingest, HDR tone-map, compose cost, canvas→slot copy, tile/damage
mode, look-ahead, preset, resolution/pixels. The only surviving delta is the **NVENC hand-off**: the
D3D11 video-processor BGRA→NV12 blit (step 3) and/or the NVENC submission handshake (step 4), which no
engine timestamp currently covers.

## 2b. The floor: static frames and a reference encoder

A solid-colour scene removes every GPU step we own (compose, copies, VP, readbacks all read 0.00) and
leaves only the encoder re-submitting the same picture:

| Static colour, 1080p60 | 3D avg / peak | VideoEncode |
|---|---|---|
| libx264 | **0.1 % / 0.1 %** | 0.0 % |
| NVENC, default (look-ahead 8, B=2) | **14.9 % / 21.2 %** | 6.2 % |
| NVENC, look-ahead 0 + B=0 | **10.2 % / 16.9 %** | 6.0 % |
| FFmpeg's `h264_nvenc` p4 (reference) | **12.2 % / 15.6 %** | - |
| FFmpeg's `h264_nvenc` p1 (reference) | **14.4 % / 16.9 %** | - |

Also flat: multi-pass on/off (14.1 vs 15.1 %) and `NV_ENC_TUNING_INFO` high-quality vs low-latency
(14.1 vs 14.4 %). The card-wide 3D total tracks the pid (15.4 % vs 14.9 %), so the reading is real.

**Conclusion: ~10-12 % of the 3D engine is NVENC's own cost at 1080p60 on this driver, and our
pipeline is at parity with the reference libavcodec NVENC wrapper OBS uses.** No input-plumbing change
(D3D12 input, CUDA) removes it: there is nothing left to copy or convert in the static state. The only
lever we own is the feature profile (look-ahead/B-frames: up to 4.7 pp) and, for removing it entirely,
encoding on another engine.

## 3. Why OBS does not pay it

libobs is D3D11 end to end: capture → one local texture → one compositor pass → **NV12 written on the
same device** → NVENC. No cross-device surface, no second conversion device.

Ours crosses D3D12 (compose) → D3D11 (conversion) → NVENC, and the measured price of that hand-off is
~1.1 ms/frame ≈ 6 pp, independent of resolution, copies and look-ahead.

## 4. Next measurements (in order)

1. **Timestamp step 3 and 4** (the VP blit's D3D11 queue and the NVENC submit). One run names which
   half of the 6 pp it is. Nothing else should be attempted before this.
2. If it is the VP blit or the D3D11 interop → **NVENC native D3D12 input**: compose NV12 on the
   D3D12 device, register it (`pInputFencePoint`, `bufferFormat` in the init params) and encode with a
   per-frame `NV_ENC_OUTPUT_RESOURCE_D3D12`. Removes the D3D11 device, the shared BGRA slot and the VP;
   CUDA is not needed. It does **not** remove the per-frame map/unmap or `nvEncEncodePicture`, so
   judge it by the measured 3D number (`docs/archive/wip/nvenc-d3d12/SPEC.md`).
3. If it is the NVENC handshake → the submission/fence path in `ferrous-nvenc`; compare with libobs'
   `nvenc_encode` serialisation.

## 5. Reproduce

```powershell
# baseline (NVENC)
pwsh -File tools/soak-av.ps1 -Exe ui-qt\build\ferrous_qt.exe -Shell qt -Minutes 1 `
  -Width 1920 -Height 1080 -Encoder h264_nvenc -Preset p4 -Quality 20 -HidePanel preview -Keep
# CPU encoder contrast
... -Encoder libx264 -Preset veryfast ...
# look-ahead off
$env:FERROUS_NVENC_LOOKAHEAD = "0"
# D1-B on (removes both copies; measured no better)
$env:FERROUS_ENCODER_SLOT_SHARED = "1"
# no capture (test pattern) — needs the real profile store, not FERROUS_CONFIG_DIR
#   %APPDATA%\Ferrous\Ferrous Studio Qt Shell\collections\Default.json
```

Sample the pid's single 3D instance (`tools/gpu-probe.ps1`, or
`C:\Users\Administrator\AppData\Local\Temp\opencode\measure-one.ps1`). Never use the Task Manager
column or an instance **sum** for a per-process claim.
