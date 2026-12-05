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

## 4. NVENC's native D3D12 input (weeks; the actual answer)

Since Video Codec SDK 12.x the NVENC guide documents D3D12 input: a `D3D12_HEAP_TYPE_DEFAULT` NV12
texture, registered with `NvEncRegisterResource` (set `NV_ENC_REGISTER_RESOURCE::pInputFencePoint` and
`version = struct_ver(5)`), with `NV_ENC_INITIALIZE_PARAMS::bufferFormat` set for the DX12 session and
the **output** fence supplied per frame via `NV_ENC_OUTPUT_RESOURCE_D3D12::outputFencePoint`
(`docs/wip/nvenc-d3d12/SPEC.md`; there is no `NV_ENC_REGISTER_RESOURCE_PARAMS_D3D12` in our bindings).
This removes the D3D11 device, the shared BGRA slot and the VP, keeps look-ahead/B-frames/CQ and
needs no CUDA.

**It does not remove `nvEncEncodePicture` or the per-frame `MapInputResource`/`Unmap`** (we already
map/unmap each frame, `encoder.rs:1087`/`:1159`). If the measured 4-5 pp is that submission path, a
D3D12 input will read the same. The spike must therefore be judged by the 3D number, not by
compiling: if it stays ~10 %, NVENC's submit is the floor and the only removing option is encoding on
another engine.

Spike first: register one D3D12 NV12 texture and encode one frame on this driver (13.1). Then replace
the `fabric.rs` BGRA-slot + VP path with an NV12 ring on the compositor's device. Watch the session
rule that bit us with D3D11: two sessions on one device returned `NV_ENC_ERR_INVALID_DEVICE`; the same
question must be re-answered for a D3D12 input device when stream+record run together.

## 4b. CUDA interop (superseded)

CUDA arrays were a way to reach the same place without D3D11. With NVENC's own D3D12 input there is no
reason to add a CUDA context.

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
