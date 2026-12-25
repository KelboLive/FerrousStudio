# ANALYSIS — can the NVENC group convert BGRA→NV12 on the compositor's D3D12 device?

**Status:** read-only analysis of `ui/modern-shell` (2026-12-05). No `cargo`, `cmake`, `git` or
`ferrous_qt.exe` was run and nothing was built; a measurement run owns the single instance. Every
line reference is from the tree as it is now. Numbers are either arithmetic (bandwidth), taken from
`docs/archive/wip/copies/ANALYSIS.md`, or quoted from the repo's own measurement logs, and each inference
names the run that would confirm it.

**Question this answers.** Per recorded frame the encoder path costs one `copy_texture_to_texture` of
the full canvas into a **D3D11-shared BGRA slot** (`gpu.rs:1612-1629`, ~0.8–1.1 ms, transaction-bound)
and one **D3D11 video-processor blit** into an **NV12 ring slot** (`fabric.rs:817`, `:894-934`). The
3D cost of a 1080p60 recording with the preview up is 13.0 %, of which the two 1080p shared-surface
hand-offs are ~2 ms/frame, while the compose is 0.02 ms. Is the BGRA slot a necessity of the NVENC
interop, or a wgpu limitation, or history — and can the group convert on D3D12 instead?

---

## 0. Verdict

**Why the detour exists: interop plus history, not a fundamental limit.**
The converter is the **D3D11 video processor**, and a D3D11 video processor can only take a D3D11
texture (`fabric.rs:413-448`). The NV12 ring is also D3D11 by necessity: every NVENC session is
deliberately given **its own D3D11 device** because two sessions on one device return
`NV_ENC_ERR_INVALID_DEVICE` from this driver (measured, `fabric.rs:23-28`), so the ring is created
once on the conversion device and shared to each session through NT handles
(`fabric.rs:894-934`, `encoder.rs:241-248`, `:1068-1078`). That shape predates the group: the
original `GpuEncoder` already owned three D3D11 BGRA slots and a video processor
(`docs/archive/PROGRESS.md:1443`), and B1 hoisted the same mechanism to the group. There was also a genuine
wgpu limit at the time: wgpu has no renderable NV12 format, and the engine's only BGRA→NV12 pass
writes **CPU readback buffers**, not a texture (`gpu.rs:4659-4714`, `:4937-4944`, `:6227-6280`). So
nothing in the tree could produce an NV12 texture on the D3D12 device.

**A same-device NV12 path is reachable — two of them.**
(a) The minimal one: keep the NV12 ring exactly as it is (D3D11-created, NT-handled, one per group,
read by per-session D3D11 devices) and only change **who writes it** — the compositor's D3D12 queue
renders the existing `Nv12Pass` Y/UV pipelines straight into the ring texture's two planes. wgpu
30.0.2 in this registry has exactly the hook for it: `wgpu::hal::dx12::Texture::with_plane_slice`
(`wgpu-hal-30.0.2/src/dx12/mod.rs:1084-1123`; the pinned registry copy,
`…\cargo\registry\src\index.crates.io-*\wgpu-hal-30.0.2\`), which pins `PlaneSlice` on the RTV/SRV/UAV
it creates (`view.rs:47-51`; SRV `:115`, `:135`; UAV `:201`, `:210`; RTV
`D3D12_TEX2D_RTV { PlaneSlice }` at `:260-262`, `:280`). Then the BGRA slot, the video processor, the
`gpu-convert` thread and the `ready`/`free` fences all disappear, and the NVENC side does not change at
all.
(b) The literal one in the question: open NVENC on the compositor's `ID3D12Device` and register a
D3D12 NV12 texture. The bindings already carry the D3D12 registration and fence-point fields
(`sys.rs:9207-9345`, `:9370-9386`) and they are unused. **Not recommended:** it puts the encoder on
the render device (device-loss blast radius) and collides with the measured two-sessions-one-device
constraint that B1 was built to avoid.

**Estimated 3D saving: −0.7…−1.05 ms/frame = −4.2…−6.3 pp** (13.0 % → ~6.9–8.8 %) *if* the audit's
calibration model is right; ~−0.05…−0.2 ms (−0.3…−1.2 pp) if it is the bandwidth model. Run
`docs/archive/wip/copies/ANALYSIS.md` §5.1's A/B **before** building this.

**But it is not the cheapest route to the same 3D transaction, and it conflicts with the one that
is.** `docs/archive/wip/pane-slot/DESIGN.md` stage 2 (D1-B: compose into the BGRA slot, pane reads that slot)
removes the *same* copy with ~20 lines and an existing, measured prototype (0 copies, 0.966 ms, slot
parity, `REBUILD-PROGRESS.md:47`). The D3D12 route is the one to take instead **only** if the goals
are the ones D1-B cannot reach: delete the second BGRA→NV12 converter, delete the video processor
from the encode path, and stop paying a *canvas-sized* copy when a 4K canvas feeds a 1080p encoder
with the preview up. The two designs are mutually exclusive on the same surface: you cannot both
"the pane samples the encoder's BGRA slot" and "there is no encoder BGRA slot".

---

## 1. Q1 — why the group uses a D3D11 BGRA slot and a video-processor blit

Four independent reasons, all visible in the code.

### 1.1 The converter is D3D11-only

`fabric.rs:413-448`:

```rust
// Shared BGRA canvas slots: D3D12 copies into them, D3D11's video processor reads them.
let (iw, ih) = key.input;
let bgra_desc = D3D11_TEXTURE2D_DESC {
    Width: iw, Height: ih, MipLevels: 1, ArraySize: 1,
    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
    ...
    BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
    MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
};
```

and `fabric.rs:450-471`:

```rust
// The video processor: BGRA (sRGB-encoded, full range) -> NV12 (BT.709, limited range),
// scaling to the output size when it differs from the canvas.
vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
vctx.VideoProcessorSetOutputColorSpace1(&vp, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
```

The video processor is the only BGRA→NV12 converter the encoder path has ever had. It reads the
BGRA slot and writes the NV12 ring (`fabric.rs:807-821`), so the canvas has to be in a D3D11 texture
before it can be encoded. wgpu's canvas is a D3D12 texture, hence one copy (`gpu.rs:1613-1627`).

Note the slot is **canvas-sized**, not output-sized: `zero_copy_config` sets
`input: (v.base_width, v.base_height)`, `output: ferrous_output::encoder_input_size(v)`
(`engine lib.rs:1555-1558`). The video processor is therefore also the output scaler, and at 4K
canvas → 1080p output the copy is 33.2 MB, not 8.29 MB.

### 1.2 NVENC sessions must not share a device

`fabric.rs:23-28`:

```rust
//! All sessions of a group read the *same* NV12 textures, but each opens them on **its own D3D11
//! device** (through an NT handle): NVENC's D3D11 path is driven from one thread per device, and
//! two sessions encoding on one device returns `NV_ENC_ERR_INVALID_DEVICE` from
//! `nvEncLockBitstream` on this driver.
```

`encoder.rs:241-248`:

```rust
// NVENC's D3D11 path is driven from one thread per device, so each session gets its own
// device on the ring's adapter and opens the ring's NV12 textures through their shared
// handles. That is what lets one conversion feed several sessions without sharing a device.
let (device, context) = crate::fabric::create_device(ring.luid())?;
let session = Session::open(api.clone(), device.as_raw())?;
```

So the ring cannot live on one device that all sessions use; it is created on the conversion device
and published as NT handles (`fabric.rs:894-935`), which is also why every session re-registers the
same textures on its own device (`encoder.rs:1068-1078`). This constraint is measured and is the
reason B1 is shaped the way it is — it is not incidental.

### 1.3 Nothing in the tree could produce an NV12 *texture* on D3D12

The compositor's NV12 work is a CPU path: `Nv12Pass::new` creates two render targets
(`R8Unorm` and `Rg8Unorm`, `gpu.rs:6094-6095`), and `encode` immediately copies them into
`MAP_READ` buffers (`gpu.rs:6253-6280`, buffers from `map_buffer`, `gpu.rs:5856-5863`). The counter
is bumped for exactly that path (`gpu.rs:4937-4944`):

```rust
if nv12 {
    if let (Some(n), Some((yb, uvb))) = (&self.nv12, &s.planes) {
        n.encode(&mut enc, yb, uvb, nw, nh);
        // Luma and chroma are two full-screen passes.
        self.pipe.nv12_passes += 2;
    }
}
```

wgpu has no renderable NV12 format, so through the *format* API there is no way to render into an
NV12 resource; the engine never wrote one with raw D3D12 either (the only raw-D3D12 writer in the
tree is a test feeder that clears BGRA slots, `session.rs:284-394`). So the D3D11 detour was the only
route that existed, and the wgpu route that does exist today is the per-plane wrapper of §0/§2.3 —
not a format.

### 1.4 It is also the recorded decision

`PIPELINE-REBUILD-BRIEF.md:159-180` (D1):

> - **C. NVENC on D3D12.** Register the wgpu D3D12 canvas directly with NVENC. NVENC still needs
>   NV12, so a conversion pass is required; the D3D11 video processor would have to move to a
>   compute/shader conversion or a D3D12 video processor. Highest risk.
>
> **Recommendation:** ship **A** during the rebuild, prototype **B** behind a flag. Do not attempt C
> until B is measured.

A (one copy per output group) shipped in `a2eab59`; B (compose into the slot, D1-B) is implemented
behind `FERROUS_ENCODER_SLOT_SHARED` and measured (0 copies, 0.966 ms, slot parity) but is not
default because a single group and no preview ring are required (`gpu.rs:4726-4749`). C was deferred,
**not rejected** — this document is the "B is measured" follow-up.

---

## 2. Q2 — does a D3D12-side BGRA→NV12 conversion exist, who uses it, and what would routing NVENC through it take?

### 2.1 What exists, and what consumes it

`Nv12Pass` (`gpu.rs:5875-5894`, shader `:5948-6051`, pipelines `:6066-6216`) is a real
BGRA→NV12 conversion on the D3D12 device: BT.709 limited range video coefficients
(`KR/KG/KB = 0.2126/0.7152/0.0722`, `YOFF 16`, `YSCALE 219`, `CSCALE 224`), a JFIF variant for JPEG
YCbCr, and fused output scaling (P1-1). It renders luma full-size and chroma at half size, then
reads both planes back.

What uses it today:

| consumer | how it gets NV12 | code |
|---|---|---|
| FFmpeg output with a hardware encoder whose layout is NV12 | `Output::takes_nv12()` → engine `Nv12Plan` → `nv12 passes` + plane readback | `ferrous-output/src/lib.rs:1076-1090`, `:230-241`; `engine lib.rs:4301-4317`, `:4340-4350` |
| JPEG Link (4:2:0) | the `jfif` variant of the same pass | `engine lib.rs:4341`, `:4352` |
| in-process NVENC | **not this pass** — the D3D11 video processor | `fabric.rs:817` |
| virtual camera | no (BGRA) | `engine lib.rs:4323-4338` |
| `source nv12` | the *opposite* direction: NV12 capture/media → BGRA before composing | `gpu.rs:3691-3875`, `:3852` |

So "NV12 on the GPU" exists twice, in two different implementations, for two different encoder
paths — and that duplication is itself a quality-support cost (see §4).

### 2.2 Literal route (b): NVENC on the compositor's D3D12 device

Mechanically available:

- `Conversions::new` already has the raw device (`gpu.rs:1326-1337`: `hal.raw_device()`), so
  `Session::open(device.as_raw())` would open on it (`encoder.rs:462-475`);
- `NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX` is the same constant for D3D11 and D3D12
  (`encoder.rs:637-653`, `sys.rs:782`), the registration struct already carries
  `pInputFencePoint`/`chromaOffset` (`sys.rs:9370-9386`), and the D3D12 input/output resource
  structs with fence points are bound (`sys.rs:9346-9367`);
- the heap for an NV12 resource would be created on that device (no NT handle at all — same device).

**Why not:** it violates the one measured constraint in the fabric. Two sessions (stream + record
with different profiles — the P2-1 state that exists today, `REBUILD-PROGRESS.md:74`) on one device
return `NV_ENC_ERR_INVALID_DEVICE` (`fabric.rs:23-28`). Recovering that would mean duplicating the
wgpu device or sharing the NV12 resource to per-session D3D12 devices — a second device-management
and fence protocol on top. It also puts NVENC, a vendor DLL that can fault, on the device the whole
UI renders with; today a TDR in the encoder does not take the compositor down.

### 2.3 Recommended route (a): keep the sessions, move the writer

Keep everything the session side already does, and change only the producer of the NV12 ring:

```
canvas (BGRA, wgpu D3D12)
  └─ Nv12Pass Y/UV into the NV12 ring slot's two planes  (D3D12, same submit as the compose)
       └─ resolved fence signalled from that same submit
            ├─ NVENC session A on its own D3D11 device (NT handle, unchanged)
            └─ NVENC session B on its own D3D11 device (NT handle, unchanged)
```

Concretely:

1. **The ring stays.** `create_slots` (`fabric.rs:894-935`) is unchanged: D3D11-created
   `DXGI_FORMAT_NV12`, `BIND_RENDER_TARGET`, `MISC_SHARED | MISC_SHARED_NTHANDLE`, one NT handle per
   slot. Sessions keep opening and registering it (`encoder.rs:1068-1078`), so **NVENC needs no
   change and never sees D3D12**.
2. **The group opens each slot on D3D12** (the exact pattern the BGRA slots already use,
   `fabric.rs:442-446`: `d3d12.OpenSharedHandle(handle, &mut res)`), and the compositor wraps the
   resource **twice** — once per plane:
   ```rust
   // per slot: plane 0 = luma, plane 1 = chroma; both alias one NV12 resource
   let hal = wgpu::hal::dx12::Device::texture_from_raw(
       slot_resource.clone(), wgpu::TextureFormat::R8Unorm, D2, (w, h, 1), 1, 1,
   ).with_plane_slice(0);
   let y = device.create_texture_from_hal::<Dx12>(hal, &desc_r8, TextureUses::COLOR_TARGET);
   // plane 1: Rg8Unorm at (w/2, h/2), with_plane_slice(1)
   ```
   (`wgpu-hal-30.0.2/src/dx12/mod.rs:1084-1123`; the RTV carries the plane slice,
   `view.rs:229-280`; the barrier subresource index includes the plane, `mod.rs:1145-1164`).
3. **`record`/`feed_encoders` render instead of copy.** `Nv12Pass` already targets `R8Unorm` and
   `Rg8Unorm` with the exact formats and sizes (`gpu.rs:6094-6095`, `:6203-6204`), so the pipelines
   are reused; only the destination changes from the pass's private textures to the slot's plane
   views. The picture source stays the canvas (`self.target`), which is valid because the shared-ring
   copy-back is recorded earlier in the same encoder (`gpu.rs:4878-4910` before `:4937`).
4. **Signal `resolved` from the same submit.** `feed_encoders` already stages a D3D12 fence signal on
   wgpu's queue (`gpu.rs:1634-1640`, `q.add_signal_fence(...)`). The conversion now finishes in that
   submit, so the same mechanism signals `resolved` — and `ready`/`free` (a D3D12→D3D11→D3D12 round
   trip per frame today, `fabric.rs:367-372`, `:783-829`) are no longer on the per-frame path.
5. **The slot must be chosen before the passes are recorded, without waiting.** Today
   `Conversions::begin` refuses when no BGRA slot is free (`fabric.rs:607-621`) and the *converter
   thread* is the one that waits, up to `SLOT_WAIT = 100 ms` (`fabric.rs:787-798`). The render thread
   never waits — that is an invariant (§7.1). So the ring needs a non-blocking `claim_for_frame()`
   (the existing `claim_slot`/`min_cursor` rule, `fabric.rs:298-309`, `:702-710`) that returns
   `None`; the frame is then skipped and counted (`stalled`), and the session repeats, exactly as the
   current backpressure policy says (`fabric.rs:75-82`). **This is the one behaviour that changes and
   must be measured** (see §6.2, risk 3).

Diff size: mostly deletion. `fabric.rs` loses `BgRing`, `bg_resources`, `begin`, `ready`, `free`,
`Converter`, `Job`, the `gpu-convert` thread and `BGRA_SLOTS` (~250 lines out, ~60 in for the
D3D12-opened slot resources and the non-blocking claim); `gpu.rs` loses `feed_encoders`' copy
(`:1612-1629`), the BGRA slot wrapping (`:1339-1398`), `begin_slot_compose`'s reason to exist
(`:4726-4749`) and gains a target-size/plane-view path in `ensure_nv12` (~80 lines); `Nv12Pass` gains
an `encode_into(views)` next to `encode(buffers)` (~20 lines).

---

## 3. Q3 — does it remove the shared BGRA hand-off, and what replaces it?

**Yes: one fewer full-canvas transaction, and the pane's ring write is untouched.** The pane still
needs BGRA (Qt imports a BGRA texture), so `canvas copies` goes **2.00 → 1.00** — the encoder copy
goes, the preview ring write stays. (For comparison: D1-B alone goes 2.00 → 0.00 because the pane
then reads the *encoder's* slot and the program ring is withdrawn; this design and D1-B cannot both
hold, §0.) Adding the 30 fps ring gate (`docs/archive/wip/copies/ANALYSIS.md` R1) on top gives 0.50.

| per 1080p frame | today | after | engine |
|---|---|---|---|
| canvas → BGRA slot `copy_texture_to_texture` | 1 op, 8.29 read + 8.29 write = **16.59 MB** | **gone** | 3D/DIRECT queue |
| BGRA slot → NV12 slot `VideoProcessorBlt` | 1 blit, 8.29 read + 3.11 write = **11.40 MB** | **gone** | VideoProcessing (D3D11 device) |
| Y render pass (full size) | — | 1 pass, **2.07 MB** write + canvas sample | 3D/DIRECT queue |
| UV render pass (half size) | — | 1 pass, **0.52 MB** write + half-res canvas sample | 3D/DIRECT queue |
| cross-device fence round trip | `ready` (D3D12→D3D11 `Wait`) + `free` (D3D11→D3D12) + `Flush` | one `resolved` signal from the same submit | — |
| NVENC read of NV12 | 3.11 MB | 3.11 MB (unchanged) | VideoEncode |

Traffic: ~28 MB → ~3 MB of writes plus two canvas reads (~16.6 MB of sampling; the shader samples the
canvas twice for the same reason it does today, `gpu.rs:6038-6050`, and an 8.3 MB canvas is likely
L2-resident on this class of GPU — confirm with PIX). `P3-4` (NV12 MRT, brief `:527-535`) collapses
the two passes into **one** and samples once, which is the shape this should land with.

At 4K canvas → 1080p encoder **with the preview up** (the state where P0-6's output-res compose is
disabled because the base canvas is due): today the copy is 33.2 MB, after the change it is a 1080p
render grid sampling the 4K canvas and writing 3.11 MB. That is the case where this design is
strictly better than D1-B, which still writes a 4K surface.

VRAM: −3 × 8.29 MB (BGRA slots) ≈ **−24.9 MB per group** at 1080p; the NV12 ring is unchanged.
When the FFmpeg NV12 path is also live, that pass's private R8 + Rg8 targets (2.6 MB) are replaced by
the ring's own planes, so the net stays around −25 MB rather than -24.9 + 2.6.

---

## 4. Q4 — is the conversion quality-equivalent to the D3D11 video processor?

**Same colour model, different arithmetic and possibly different chroma siting; not expected
byte-identical, and it must be proven, not assumed.**

What matches:

- both take the canvas as **BGRA8, full range**, treated as display-referred (the VP is told
  `DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709`, `fabric.rs:470`, i.e. the 709 matrix applied to
  gamma-encoded values, not linear light; the shader applies the same 709 matrix to the same
  gamma-encoded values, `gpu.rs:6055-6059`);
- both output **BT.709 limited range** 8-bit 4:2:0 (VP: `DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709`,
  `fabric.rs:471`; shader: `YOFF 16 / YSCALE 219 / CSCALE 224`, `gpu.rs:6058`);
- the stream is told BT.709 limited in both cases (`vui709`, `encoder.rs:677-686`, `videoFullRangeFlag
  = 0`), and the FFmpeg path is told the same (`-color_range tv -colorspace bt709`,
  `ferrous-output/src/lib.rs:366-375`), so the two converters share a declared colour space.

Where they can differ:

1. **Rounding/quantisation.** The VP is fixed-point inside the driver; the shader computes float and
   rounds to UNORM on write. Expect ≤ 1 code value per sample, not zero.
2. **Chroma downsampling.** The shader's UV pass renders at half size and samples the canvas with a
   bilinear tap whose footprint is the 2×2 block, so chroma is sited at the **block centre**;
   the VP's filter and siting are driver-defined (typically a 2×2 box at the block centre for RGB
   input, but not contractual).
3. **No chroma siting is signalled.** `vui709` sets primaries/transfer/matrix but **not**
   `chromaLocInfoPresentFlag`/`chromaLocType` (H.264) or the HEVC equivalents
   (`encoder.rs:677-686`). A half-sample chroma shift introduced by a converter change would therefore
   be invisible in the bitstream and only visible on screen. If the parity run shows a shift, the fix
   is to signal the siting the shader actually produces — not to accept it.
4. **Scaling.** At 1:1 (the measured 1080p case) neither scales. At 4K→1080p the VP's scaler is
   driver-chosen; the pass's scaler is the P1-1 one (bilinear by default, measured at SSIM 0.999546
   for the same 4K→1080p NVENC case, `REBUILD-PROGRESS.md:76`).

**Parity proof (all four are needed; any one alone is not enough):**

1. **Same-scene encoded comparison.** Record the same deterministic scene twice (before/after), then
   `ffmpeg -i a.mkv -i b.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -` and
   `libvmaf`. Bar: **SSIM ≥ 0.9995, VMAF ≥ 99.5**, and no frame below SSIM 0.998 — the P1-1 bar for
   the same conversion maths. Bit-identity is *not* the bar here (unlike the pane/ring changes, this
   changes the encoder's input samples), and a run that gets it should be treated as suspicious
   rather than lucky.
2. **Colour bars / flat patches.** A 75 % SMPTE bar pattern, decoded from both clips: sample Y, Cb,
   Cr at the centre of each patch and at a black/white ramp. Bar: **|ΔY|, |ΔCb|, |ΔCr| ≤ 1** code
   value, and no patch where the sign of the error flips between luma and chroma (a matrix error, not
   rounding).
3. **Chroma-siting test.** A 1-pixel-wide vertical red/green stripe pattern and a 2×2 checkerboard at
   Nyquist: decode both, extract the chroma plane, and compare the phase/position of the chroma edge
   against the luma edge. Bar: **same half-sample offset** (both centre-sited, or both shifted, by
   the same amount), measured as the Cb/Cr edge centroid relative to Y within 0.25 sample.
4. **Plane-level unit test.** Extend the existing conversion tests (`nv12_matches_a_reference_conversion`,
   cited in brief `:366` and `:535`) with a hardware test that reads both the VP output and the
   shader output for the same BGRA input and asserts per-plane PSNR and the max sample difference
   (bar: max |Δ| ≤ 1 on Y and ≤ 1 on UV over 24 frames, including a gradient and a noise frame, to
   catch dithering behaviour).

---

## 5. Q5 — estimated 3D saving and the counters that must move

### 5.1 The estimate

Using the calibration model in `docs/archive/wip/copies/ANALYSIS.md` §5.1 (the encode row: 13.0 % = 2.17
ms/frame = compose 0.02 + ring 0.8–1.1 + encoder copy 0.8–1.1 + presents + instrumentation):

| term | ms/frame |
|---|---|
| removed: canvas → BGRA slot transaction | −0.8 … −1.1 |
| added: Y pass (2.07 Mpx, one quad, 4 bilinear taps) | +0.03 … +0.06 |
| added: UV pass (0.52 Mpx) | +0.02 … +0.04 |
| net | **−0.7 … −1.05** |
| at 60 Hz | **−4.2 … −6.3 pp** (13.0 % → 6.9–8.8 %) |

The pass costs are anchored on the measured compose (2.07 Mpx = 0.02 ms, `GPU per pass: main canvas
0.02 ms`) and the filter-pass measurement (0.081 ms for a 1080p chain, `REBUILD-PROGRESS.md:77`), so
two simple full-screen passes are ~0.05–0.1 ms. The video-processor blit leaves the video path, so
it is not a 3D cost to recover — **VideoProcessing should fall to ~0** and does not offset the 3D
saving.

If the true cost of the hand-off is bandwidth (16.59 MB at ~300–670 GB/s = 25–55 µs, plus ~20 µs of
submit), the saving is only **−0.05…−0.2 ms = −0.3…−1.2 pp**, and this whole change is not worth its
risk. That is why Stage 0 is a measurement, not a build.

### 5.2 Counters, before → after (60 s, one group, pane visible)

| counter | today | after | note |
|---|---|---|---|
| `canvas copies` | **2.00** | **1.00** | the encoder-slot copy disappears; the preview ring write remains |
| `slot copies` / `encoder_slot_copies` | **1.00** | **0.00** | no BGRA slot is written |
| `encoder conversions` | 1.00 | 0.00 (or redefined as the slot claim) | the conversion is now inside the record submit, not a job sent to another device |
| `nv12 passes` | **0.00** | **2.00** | today's pass is two render passes; **1.00 only after P3-4 (MRT)** |
| `vp blits` | **1.00** | **0.00** | no video processor |
| `encode submits` | 1.00 | 1.00 | NVENC submit unchanged |
| `readbacks (bgra)` | 0.00 (0.00) | 0.00 (0.00) | the new path must not read back |
| `compose passes`, `layer draws` | 1.00, 0.66 | 1.00, 0.66 | unchanged (the compose is not touched) |
| `encoder direct composes` | 0.00 | 0.00 (concept removed) | D1-B is replaced by the pass |
| `skipped` / `repeats` | 0 / 0 | must stay 0 / 0 (or match the baseline scene's repeats) | a non-zero `skipped` means the non-blocking slot claim is too tight |
| 3D (per pid) | 13.0 % | **6.9–8.8 %** target | bar: ≥ 1.0 pp; expected ≥ 4 pp |
| VideoProcessing (per pid) | > 0 (`vp blits 1.00`) | **~0** | proves the blit left |
| VideoEncode (per pid) | 11.8 % | 11.8 % ± 0.2 | must not move |
| VRAM | unchanged | **−24.9 MB** at 1080p | the three BGRA slots |

---

## 6. Q6 — staged plan, risks, measurement

### 6.1 Stages

**Stage 0 — settle the cost model first (no product change).**
Run `docs/archive/wip/copies/ANALYSIS.md` §5.1 A/B (60 s each, same scene: production `FERROUS_PERF_LOG`
unset vs ring withdrawn), plus `docs/archive/wip/pane-slot/DESIGN.md`'s I1 diagnostic (`blit_canvas_to` →
`copy_texture_to_texture`, 15 lines) for the *pane* hand-off. Decision rule: if the encoder hand-off
is ≥ 0.5 ms, the transaction model holds and this design is worth building; if it is ≤ 0.2 ms, stop —
D1-B/pane-slot stage 2 is the only copy change worth making, and the video processor should stay.

**Stage 1 — prove the plane-slice writer (hardware test only, no product path).**
Create a scratch NV12 texture with the ring's own desc, open it on D3D12, wrap both planes, render
the existing `Nv12Pass` into them, and read the planes back; assert byte equality against the current
`Nv12Pass` buffer path on 24 frames (`nv12_planes_render_like_the_readback`). This is where the
wgpu-hal aliasing caveat is either cleared or disproved — see risk 7. If it fails, the fallback is
two `copy_texture_to_texture` calls from the pass's private R8/Rg8 textures into the NV12 plane
subresources (`calc_subresource_for_copy` already resolves the plane, `mod.rs:1150-1164`), which is
two small copies instead of two passes' worth of writes, still on D3D12 and still one transaction
fewer.

**Stage 2 — one group, behind a flag.**
`FERROUS_ENCODER_NV12_SHADER=1`: the ring is opened on D3D12 and written by the compositor; the BGRA
slots, VP, converter thread, `ready`/`free` fences stay in the tree but unused for that group. A/B on
the 60 s scene (§6.3). Nothing is made default until the counters and per-engine rows match §5.2.

**Stage 3 — default on, delete the detour.**
Remove `BgRing`, `Converter`, `Job`, `BGRA_SLOTS`, `bg_resources`, `begin`/`ready`/`free`, the
`feed_encoders` copy, the BGRA slot wrapping and `begin_slot_compose`. Fold `encoder_slot_copies`
into the new `nv12_to_encoder_passes` counter and re-record `tools/pipeline-budget.ps1`'s baseline in
the same commit (its regex tolerates added fields but a changed *name* needs the baseline).

**Stage 4 — collapse the pass and unify the converters.**
Land P3-4 (Y+UV in one pass with two attachments) so `nv12 passes 1.00`, then point the FFmpeg NV12
output at the same pass. That deletes the second BGRA→NV12 implementation and makes the two encoder
paths colour-identical by construction. After that, `nv12 passes` counts one pass per conversion for
*both* paths, which is the counter shape the brief's D8 wanted.

### 6.2 Risks

1. **Two NVENC sessions on one device.** Do **not** open the session on the compositor's D3D12
   device (route (b)); the measured `NV_ENC_ERR_INVALID_DEVICE` and the P2-1 stream+record state make
   it a regression, not an optimisation. Stay on route (a) where each session keeps its own D3D11
   device and only the writer moves. *(This is the reason the recommendation is not the literal
   "hand NVENC a D3D12 texture".)*
2. **Device loss / blast radius.** Today the encoder lives on separate D3D11 devices; the compositor
   can survive an encoder TDR. Route (a) keeps that. The new failure mode is narrower: a bad NV12
   plane write corrupts the picture, not the device. The ring already has the "resolve anyway, repeat
   the last picture" rule (`fabric.rs:763-772`, `:834-842`) — keep it for a failed claim.
3. **The render thread must not block on a slot.** `Conversions::begin` was safe because the
   *converter thread* waited (`fabric.rs:787-798`). Moving the write into the record submit moves the
   choice onto the render thread, so it must be a non-blocking claim with the existing skip/repeat
   policy (`fabric.rs:75-82`, `gpu.rs:1655-1665`, `stalled`). Do not import a wait here — it is brief
   §7.1.
4. **HDR / P010.** Not reachable today: the canvas is BGRA8 SDR because HDR is tone-mapped at ingest
   (brief `:108`, `:473-474`; P2-3 is "needs decision"). Keep the ring keyed by
   `ConversionFormat` (`fabric.rs:121-168`) so P010 is a variant, and keep the shader's coefficient
   block parameterised (`nv12_shader`, `gpu.rs:6054-6064`) rather than hard-coding 709/limited in a
   new path. Do not start P2-3 from here.
5. **4:2:0 alignment.** NV12 needs even width and height; `ensure_nv12` already refuses odd sizes
   (`gpu.rs:4662-4664`) and `encoder_input_size` even-aligns the output
   (`ferrous-output/src/lib.rs:255-257`). The chroma plane is `(w/2, h/2)` and the plane-1 RTV is in
   chroma units — the one place an off-by-one would silently crop chroma instead of failing.
6. **Encoder sharing across outputs.** Unchanged in route (a): the ring is still one per
   `ConversionKey` (input, output, format, colour) and sessions still share it
   (`fabric.rs:134-168`, `gpu.rs:1303-1321`). Two groups at different output sizes still get two
   conversions, which is correct. What changes is that the conversion is now in one submit per frame
   instead of one job per group per frame — verify `encoder groups/consumers/conversions` on the
   P2-1 stream+record scene.
7. **Plane-slice aliasing.** The hal API is explicit that the two wrappers over one resource are
   *independently* tracked: *"wgpu's state tracker treats these wrappers as independent textures …
   the caller is responsible for ensuring that the underlying resource is not concurrently used by
   another wgpu texture wrapping a different plane in a way that would race or invalidate state
   tracking"* (`wgpu-hal-30.0.2/src/dx12/mod.rs:1089-1108`). Planes are distinct subresources, so
   barriers do not collide (`mod.rs:1145-1164`), but Stage 1 must prove same-submission Y+UV renders
   are correct, and the design must not let anything else view the NV12 resource (no `COPY_SRC`, no
   VP output view on the same slot in the same epoch).
8. **D3D12 rendering into a D3D11-created NV12 texture.** This is the interop direction
   the tree has *not* exercised yet (the BGRA direction is proven). The ring desc already has
   `BIND_RENDER_TARGET` + `MISC_SHARED_NTHANDLE`, which is what D3D12 needs to create an RTV on the
   opened resource, but it must be proven on hardware with the real driver — Stage 1's whole point.
9. **Shared monitor feed stays.** The pane still needs BGRA, so `canvas copies` cannot reach 0 by
   this route; if the owner later wants the pane on the encoder slot (pane-slot stage 1/2), that
   design and this one are alternatives, not complements (see §0).

### 6.3 Measurement plan — same 60 s scene

**Scene.** Media file (not desktop capture), looped, same start; 1920×1080p60; NVENC H.264 CQP 20,
P6, keyframe 2 s, B-frames 2, one muted audio source; preview pane visible. 10 s settle, then 60 s
measured, one process at a time. Note the harness gap already recorded in
`docs/archive/wip/pane-slot/DESIGN.md:382-390`: `render_bench`'s `encode` scene runs with `gpu_preview: false`
and no ring, so the owner's 13.0 % state is not reproducible there — either add the `pane` bench row
that design describes, or run these pairs in the real app and take the numbers from Task Manager +
the Stats dock in the same window.

**Runs** (each 60 s; the same binary, flipped in order for run C).

| run | state | instrumentation | what it settles |
|---|---|---|---|
| A | baseline (HEAD), pane up, recording | Stats dock + `FERROUS_PERF_LOG=1` | the counter baseline (must reproduce `canvas copies 2.00`, `vp blits 1.00`, `nv12 passes 0.00`) |
| B | HEAD + `FERROUS_ENCODER_NV12_SHADER=1` | Stats dock + `FERROUS_PERF_LOG=1` | the counters of §5.2 |
| A′ | as A | off | the production 3D baseline without the timestamp instrumentation |
| B′ | as B | off | the production 3D after the change |
| C | B′ then A′ again | off | rules out scene/thermal ordering |

**Accept (all, else revert):** 3D at least 1.0 pp lower on A′ vs B′ is the pass bar, ~4 pp lower is the
expected result (below 2 pp, re-examine the cost model before spending more); VideoProcessing ~0;
VideoEncode ±0.2 pp; `canvas copies 1.00`, `slot copies 0.00`, `vp blits 0.00`, `nv12 passes 2.00`
(1.00 after P3-4), `readbacks 0.00`, `skipped`/`repeats` equal to the baseline scene; VRAM −24.9 MB;
60.0 fps, 0 missed; the four quality proofs of §4; and a 30-minute soak with DTS monotonic, no device
removal, and the pane still drawing.

**Stop conditions.** 3D does not fall ≥ 1.0 pp → the hand-off was not the cost (run Stage 0's A/B
before anything else). `skipped` rises → the non-blocking claim is too tight, fix the roster rule
before tuning the slot count. Any quality proof fails → keep the VP and reconsider (the video
processor is then the better converter).

---

## 7. What is already decided, so this is not re-proposed

| item | status | consequence for this design |
|---|---|---|
| P0-2 / D1-A "one canvas copy per output group" | **done** (`a2eab59`) | one copy per group, not per session — this design removes that one |
| D1-B "compose into the slot" | **prototyped and measured**, not default (`FERROUS_ENCODER_SLOT_SHARED`, 0 copies, 0.966 ms, slot parity, `REBUILD-PROGRESS.md:47`) | it removes the *same* 3D transaction more cheaply, but needs the preview ring off the program path (`gpu.rs:4731`) — `pane-slot/DESIGN.md` stage 2 |
| D1-C "NVENC on D3D12" | **deferred**: *"Do not attempt C until B is measured"* (brief `:176-177`) | this document is that follow-up; the recommendation still avoids the literal C |
| B1 "one conversion per group, N sessions" | **done** (`5be7f4d`), keyed by input/output/format/colour | keep the ring and its lifetime rules; only the writer moves |
| P3-4 "NV12 in one pass (MRT)" | open | land it with Stage 4; `nv12 passes 2.00 → 1.00` |
| P1-1 "fuse scaling into the NV12 pass" | **done** (`3555e10`), SSIM 0.999546 at 4K→1080p | the pass already scales; the D3D12 route inherits it for free |
| P2-3 "10-bit / HDR output" | **needs a decision** | do not start P010 here; keep the key format-generic |
| GPU-BUDGET rule | binding | this moves ~2 ms of transaction into ~0.05–0.1 ms of passes; it is legal only with the before/after from §6.3 |

---

## 8. Report line

> The BGRA slot and the video-processor blit are **interop plus history**: the D3D11 video processor
> is the only BGRA→NV12 converter the encoder path ever had (`fabric.rs:413-448`, `:817`), the NV12
> ring must be D3D11 because every NVENC session needs its own device (`fabric.rs:23-28`,
> `encoder.rs:241-248`), and nothing in the tree could write an NV12 *texture* on D3D12 — the
> existing `Nv12Pass` converts to CPU readback buffers for the FFmpeg path (`gpu.rs:4937-4944`,
> `:6253-6280`). A same-device NV12 path **is** reachable: wgpu 30.0.2 exposes
> `hal::dx12::Texture::with_plane_slice` (`wgpu-hal-30.0.2/src/dx12/mod.rs:1084-1123`), so the
> compositor can render the existing Y/UV pipelines straight into the D3D11-created NV12 ring's two
> planes, in the same submit that composes the frame, while NVENC sessions keep their own D3D11
> devices and their NT-handle registration unchanged. That deletes the BGRA slot, the video
> processor, the `gpu-convert` thread and the ready/free fence round trip; `canvas copies 2.00 →
> 1.00`, `slot copies 1.00 → 0.00`, `vp blits 1.00 → 0.00`, `nv12 passes 0.00 → 2.00` (1.00 after
> P3-4), and the estimate is **−0.7…−1.05 ms/frame = −4.2…−6.3 pp** if the hand-off is
> transaction-bound (13.0 % → ~6.9–8.8 %). It is **not** the cheapest route to that transaction —
> D1-B/pane-slot stage 2 does it with ~20 lines and an existing measured prototype — and the two are
> mutually exclusive on the same surface. Take this route only for what D1-B cannot do: delete the
> second BGRA→NV12 converter, and stop copying a canvas-sized BGRA surface when a 4K canvas feeds a
> 1080p encoder with the preview up. First step is measurement, not code (§6.1 Stage 0).
