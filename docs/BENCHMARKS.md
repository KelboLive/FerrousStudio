# Measuring against OBS

The README calls Ferrous Studio a modern successor to OBS. This is how that claim gets measured:
one machine, one source, one set of settings, three runs each. Record the numbers before claiming
anything.

## Setup

- Same game or scene, same display resolution/refresh rate, same 5-minute capture (2 minutes of
  menus, 3 minutes of representative gameplay).
- Same canvas: 1920x1080, 60 fps, no scaling.
- Same encoder settings: NVENC H.264, CQP 20, preset P6, keyframe 2 s, B-frames 2, AAC 192k.
  (Use the equivalent AMF/Quick Sync settings on those GPUs.)
- Record to the same SSD, nothing else recording, no browser/chat open.
- OBS version: ______. Ferrous Studio commit: ______.
- Three runs per tool; report the median.

## What to measure

| Metric | Where |
|---|---|
| Average and 1% low frame time | PresentMon, or the RTSS overlay, over the last 3 minutes |
| CPU and GPU busy | Ferrous: Performance Monitor dock. OBS: Stats dock and Task Manager |
| Dropped / duplicated frames | OBS Stats; Ferrous Stats dock |
| Encoder speed (`speed=`) | Ferrous log / FFmpeg stderr; OBS log |
| File size and bitrate | File properties |
| Quality against a lossless reference | SSIM/VMAF, below |

## Quality against the source

Encode the **same** source with both tools, then compare each recording with the source:

```powershell
# Lossless reference (FFV1) from a capture, or use a short clip of the same scene
ffmpeg -i source.mkv -c:v ffv1 -an reference.mkv

# SSIM and PSNR (always available)
ffmpeg -i reference.mkv -i ferrous.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -

# VMAF, if this FFmpeg has libvmaf
ffmpeg -i reference.mkv -i ferrous.mkv -lavfi "[0:v][1:v]libvmaf" -f null -
```

Run the same pair against `obs.mkv`. A higher SSIM/VMAF at the same bitrate wins; report both, plus
the measured bitrate, because a higher quality at a much larger file is not a fair comparison.

## Result template

```
commit:      <sha>
host:        CPU, GPU + driver, Windows build
adapter:     <name from Settings → Stats>
obs:         <version>
settings:    1920x1080p60, NVENC H.264, CQP 20, P6, keyframe 2 s, B-frames 2
source:      5 min, <scene>, recorded <date>
ferrous:     avg frame time ___ ms, 1% low ___ ms, CPU ___%, GPU ___%, dropped ___,
             bitrate ___ Mbps, SSIM ___, VMAF ___
obs:         avg frame time ___ ms, 1% low ___ ms, CPU ___%, GPU ___%, dropped ___,
             bitrate ___ Mbps, SSIM ___, VMAF ___
notes:       first mismatch / diagnostic, or "no difference seen"
```

A result on one GPU does not generalise: record the adapter (`docs/HARDWARE.md` lists the rest of
the hardware matrix).
