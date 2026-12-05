# Pipeline options for low 3D during a recording (single-PC)

**Context.** Measured 2026-12-05: a 1080p60 NVENC record costs ~9–11.6 % 3D versus 5.1 % on
libx264. The difference is the NVENC hand-off, and the falsifications in
[`ATTRIBUTION.md`](ATTRIBUTION.md) show it is not capture, compose, the canvas copy, the video
processor (VP skip: 8.4 vs 9.5 %), the per-frame flush (9.0 vs 8.7 %) or the preset. What remains is
NVENC's own submission plus the look-ahead (2 pp measured).

OBS does not pay this because it is D3D11 end to end: capture → one local texture → one compose →
NV12 written on the same device → NVENC. We cross D3D12 (compose) → D3D11 (BGRA, VP, NV12) → NVENC.

Options, cheapest to deepest:

## 1. Encoder profile (hours; quality trade, no code risk)

Measured end to end with `tools/gpu-encode-budget.ps1`:
default (B=2, look-ahead 8) **12.2 %**; B-frames 0 **10.5 %**; low-GPU (B=0, look-ahead 0, p3)
**10.0 % / 16.1 % peak**. The whole feature surface is therefore **~2.2 pp** — real, safe and
user-selectable, but not the 6.5 pp. Compression efficiency drops a few percent at the same bitrate;
visual quality at high bitrate is close. OBS exposes both and defaults them off for recordings.

Ship as a setting ("Encoding effort: Performance / Balanced / Quality"), default Balanced.

## 2. Async NVENC submission (days; no quality cost)

The brief's P0-3 is the "sync half": `enableEncodeAsync = 0`. Synchronous `nvEncEncodePicture`
serialises every frame with the previous submission. Async is documented in `encoder.rs` and was
deferred. This is the last part of the hand-off that is ours; measure before designing anything else.

## 3. Encode on the iGPU (days–weeks; removes the cost, not shaves it)

If the rig has an Intel iGPU, run the encoder there (QSV H.264/HEVC) through Media Foundation — the
engine already has MF plumbing for hardware decode (P0-4). The gaming GPU then does zero encode work,
and the 3D cost of recording on it drops to the compose + capture. Quality at high bitrate is close;
the trade is 1–2 % compression efficiency and a second encoder backend to maintain.

This is the best single-PC architecture if the hardware is present, and the only option that removes
the ~6 pp rather than halving it.

## 4. CUDA interop for NVENC (weeks; removes the D3D11 device)

NVENC accepts CUDA arrays. Convert to NV12 with a CUDA kernel from the D3D12 shared texture and feed
NVENC directly: no D3D11 device, no video processor, no second conversion. NVIDIA-only, which is
acceptable — NVENC is NVIDIA-only anyway. This is OBS's shape without leaving D3D12.

## 5. D3D12 Video Encode (spike first)

Same device, no SDK interop, but NVIDIA's H.264/HEVC support for the D3D12 Video Encode API is the
open question. A one-day spike settles whether the driver exposes an encoder; if it does, this is the
cleanest long-term path.

## 6. Rejected: move the compositor to D3D11

That is OBS's shape, but wgpu has no D3D11 backend; it would mean replacing the renderer. The VP skip
already showed the conversion is not where the cost is, so this buys the least for the most risk.

## Recommendation

1. Ship the **Performance profile** (measured, immediate).
2. Measure **async** (cheap, no quality cost).
3. Spike **iGPU encode** on the target rig — it is the only option that takes the encode off the
   gaming GPU entirely.
4. Only then CUDA/D3D12 interop, if the above do not reach the target.

The preview side is separate and small: the ring write costs ~0.4 pp during a record (matrix 13.0 vs
12.6 %), and a 30 fps ring is a known lever (`FERROUS_PREVIEW_RING_FPS`) still to be measured on a
desktop where the pane actually paints.
