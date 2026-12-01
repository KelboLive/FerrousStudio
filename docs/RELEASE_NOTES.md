# Ferrous Studio 1.1.4

Ferrous Studio 1.1.4 is the performance and resource release after 1.1.2. It takes work off the
render thread and off the CPU: the preview can stay on the window's GPU device, auxiliary previews
compose at their target size, software encoders read NV12 instead of BGRA, and Ferrous Link sends
JPEGs at the receiver's geometry. There are no new editing features and no protocol changes.

Download **FerrousStudio-1.1.4-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

## Renderer and GPU

- **The preview can stay on the compositor's device.** Profiles that do not set the option now
  default to the window-device preview when the window and compositor share one D3D12 device, with
  an automatic fallback to the preview-sized read-back when they do not. That removes about
  0.30 ms per preview frame (a 3.7 MB read-back plus the upload back to egui) at every canvas size.
  Existing profiles keep their saved setting.
- **Auxiliary previews draw at their own size.** Projector and multiview previews no longer
  recompose the full canvas and downscale on the CPU: the projector path measured 2.345 -> 0.551 ms
  per update (4.26x) and multiview 0.305 ms, with the projector bit-identical to the full-canvas
  crop (max delta 0). Multiview and projectors publish one preview late instead of polling the
  auxiliary read-back on the render thread.
- **Filtered-offscreen layers stop defeating the memo.** Chroma Key, Colour, LUT and Matte layers
  that are fully offscreen are culled before the memo and compose; only Scroll may paint outside
  its box. The visible picture is bit-identical (max delta 0), and the whole tick is skipped while
  nothing visible changes.
- **Lanczos weights are hoisted and bind groups cached.** The separable Lanczos shader now computes
  24 `sin` per pixel instead of 84, with an identical output hash. Layer bind groups are kept for
  two frames, the NV12 source bind group is created once, and the auxiliary read is one memcpy.
- **NV12 output is timed and counted.** The output conversion now has real timestamps
  (`yuv_ms` is 0.012 ms at 1080p) instead of `NaN`, and read-back bytes, read-backs per 100 frames,
  NV12 conversions and GPU copies are exposed to the stats dock and the performance log.
- **Scaled NV12 happens on the GPU.** A 1440p canvas feeding a 1080p output measured
  4.278 -> 0.730 ms (5.86x), and 1440p -> 720p 4.334 -> 0.555 ms (7.80x), against a full BGRA
  read-back plus CPU conversion. End to end a 1440p -> 1080p recording drops from 4.975 to 0.574 ms
  of CPU (8.67x) and reads back 3.1 MB of NV12 instead of 14.7 MB of BGRA, with 60 scaled frames and
  0 BGRA read-backs. Multiple output geometries share one compose and a pooled conversion:
  13.259 -> 2.430 ms (5.46x) in the harness, and 51 scaled frames, 0 canvas frames and 0 BGRA
  read-backs end to end (1.789 ms versus 13.636 ms, 7.6x).
- **The scaled path adapts to the downscale ratio.** Up to 1.5x scaling uses a fused two-plane pass
  that saves 11 MB (1080p) or 22 MB (1440p) of intermediate memory with no regression; above 1.5x
  it keeps the exact previous path. No measured case regresses by more than 0.02 ms.
- **Low GPU mode.** The mode defaults to Balanced (today's behaviour); Low is opt-in. Low caps the
  preview at 30 fps and 640 px, multiview at 2 updates/s and 240 px, and the projector at 10
  updates/s, shortens the hidden-source grace, and steps down adaptively from the existing engine
  status. Output recipes are never changed.

## Pipeline and encoders

- **Software encoders read NV12.** libx264 and libx265 now take the compositor's NV12 (1.5 bytes per
  pixel) instead of a BGRA read-back and a full-frame CPU conversion. GPU NV12 against the frozen CPU
  converter measures 54.80 dB / 0.9999 SSIM / max 1 LSB, and a decoded CQP-23 frame is byte-identical
  to the old I420 pipe.
- **Link JPEG is sent at the receiver's geometry.** The sender asks for JFIF NV12 at the receiver's
  size rather than the canvas size. The decoded picture measures 47.03 dB against the canvas JPEG
  downscaled, and the wire header carries the receiver size, so Link v4 is unchanged.
- **Link's TS path does less work per frame.** The sender scans and frames TS packets in one pass
  (0.010 -> 0.0035 ms per 1440p60 frame), and the muxer writes packets in place
  (0.0057 -> 0.0035 ms). Both remain byte-identical to the frozen implementation.
- **The CPU converter is cheaper.** BGRA -> NV12 measured 2.73 -> 2.00 ms at 1440p -> 1080p (-27%)
  and 1.23 -> 1.02 ms at 1080p -> 720p (-17%), byte-identical to the frozen scalar formula.
- **Browser sources size themselves to the display.** A new source captures at the size it is shown
  with 2x supersampling: decode for a 1600x900 or 4K page shown at 640x360 falls from 7.4 / 29.1 ms
  to 3.3 ms, at 51.63 dB / 0.99989 against the full-size capture. Browser UI frames also decode from
  PNG by default: 7.91 -> 2.59 ms (flat 3.11 -> 1.71 ms, alpha 2.26 -> 1.13 ms), pixel-identical.
- **Media and cameras keep decoded frames on the GPU.** Hardware-decoded media no longer round-trips
  through the CPU: 0.73 -> 0.055 ms at 1080p, 1.77 -> 0.064 ms at 1440p and 3.72 -> 0.113 ms at 4K,
  byte-identical (0 LSB). The camera path shares the same helper; its synthetic test is 0 LSB, while
  real camera hardware still needs testing.
- **Single-output encoder sessions reconfigure instead of restarting.** Bitrate, rate control, VBV,
  AQ, look-ahead and multipass changes apply in place: 1.95 ms without B-frames and 3.85 ms with
  look-ahead and 2 B-frames, against 37-54 ms for a full session init, with one forced IDR and
  continuous PTS. Shared-hub and multi-consumer sessions still restart when the plan changes. The
  slot ring grows from 3 to 4, cutting repeats under a 300 ms stall from 28 to
  23 (about 20% fewer) for 1.9 ms of mean latency and one texture, and encoder workers run at the
  right priority. Split-frame encoding uses both NVENC engines for HEVC and AV1 where the driver
  allows it (H.264 stays single), quality-neutral.
- **Exact-config consumers share one encoder.** A CBR HEVC stream, replay buffer and recording
  resolve to 3 consumers and 2 encoder hubs; each shared encoder saves one NVENC session, D3D11
  device and context, four BGRA slots, the NV12 pool, one video-processor pass and one canvas copy
  per frame, and every sink receives one `Arc` packet per frame.
- **P6/P7 full-resolution multipass encodes.** The surface pool and bitstream priming now follow
  FFmpeg/OBS, fixing the status-8 failure: P6/P7 full-res multipass measured 264.9 fps at 1080p and
  143 fps at 1440p, while P5 remains 301.8 fps at 1080p60/12 Mbps.

## Quality

Every renderer and pipeline change was held to a picture gate. The projector auxiliary preview is
bit-identical (max delta 0, PSNR inf), the multiview thumbnail is compared by PSNR, scaled NV12 is
54.8 dB / 0.9999 SSIM with a 1 LSB maximum, the CPU converter and Link TS paths are byte-identical,
the browser PNG decode is pixel-identical, identity filters and offscreen culling leave the visible
pixels untouched, the Lanczos change is hash-identical, and media/camera shared textures are 0 LSB.
No quality regression is claimed beyond these measured results.

## Upgrading

Install 1.1.4 over 1.1.2; settings, profiles, scenes and plugins are kept. Ferrous Link is still
protocol v4, so a 1.1.2 PC and a 1.1.4 PC can connect without re-pairing. Both PCs should run the
same build to have the same behaviour and measurements.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.1.4-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.1.4-Setup.exe --repo KelboLive/FerrousStudio
```

## Requirements and status

- Windows 10 1809 or later, 64-bit. Windows 11 is needed for the virtual camera.
- The installer includes FFmpeg (GPL build with x264, x265, SVT-AV1, AOM, NVENC, QSV and AMF), the
  virtual camera source, the OBS plugin host and the example plugin.
- The same two-PC setup is used daily (an RTX 4070 Ti SUPER sending over Ferrous Link to an
  RTX 2070 SUPER): GPU compositing, zero-copy NVENC recording, the replay buffer, the vertical
  canvas and Ferrous Link.
- Hardware-dependent paths still need real testing: 4K Links, AMD and Intel Links, GoXLR and TikTok
  hardware, VST3 plugin editors, a real camera, and long 4K/HDR runs. The 1.1.4 work was measured on
  the RTX 4070 Ti SUPER development machine; the hardware-gated tests are among the 60 skipped by
  the full suite (565 passed).
- The virtual camera is unchanged in this release: it still reads back BGRA and converts on the
  CPU. Giving it the compositor's NV12 is future work. The texture-first canvas, GPU transitions,
  nested scenes as textures and compositor-side shared NV12 are also future releases, not 1.1.4.

This is a performance release, not a feature release. The detailed work log and every measurement
are in [`docs/PROGRESS.md`](PROGRESS.md), [`docs/OBS-WINS.md`](OBS-WINS.md),
[`docs/STREAM-PATH.md`](STREAM-PATH.md) and [`docs/GPU-CONTROL-PLAN.md`](GPU-CONTROL-PLAN.md).

Ferrous Studio is licensed under GPL-3.0-or-later. The TikTok LIVE dock is derived from the GPL-3.0
StreamLabsTikTokStreamKeyGenerator; the bundled FFmpeg GPL build is GPL-licensed; its exact source is
listed in [`docs/FFMPEG_SOURCE.md`](FFMPEG_SOURCE.md) and in the repository.
