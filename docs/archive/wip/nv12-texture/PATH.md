# PATH — one D3D12 NV12 texture the compositor wrote, registrable with NVENC

**Status:** read-only research on `ui/modern-shell` (2026-12-05). Nothing was built, no `cargo`,
`cmake`, `git` or `ferrous_qt.exe` was run, and nothing outside `docs/wip/nv12-texture/` was written.
All line numbers are the tree as it is now; registry paths are the pinned
`D:\Rust\cargo\registry\src\index.crates.io-1949cf8c6b5b557f\…` copies.

**Version pins.** `wgpu = "30"` (`Cargo.toml:101`), resolved to **wgpu / wgpu-core / wgpu-hal /
wgpu-types 30.0.2** (`Cargo.lock:7083-7090`, `:7113-7116`, `:7184-7187`, `:7250-7253`). The
`wgpu-hal-30.0.2` source in the registry is **byte-identical to the crates.io archive** (archive
sha256 `a57452fe…813ff` equals `Cargo.lock:7187`; `src/dx12/mod.rs` md5 matches the tarball), so
the plane-slice hook below is *stock 30.0.2*, not a local patch. It does **not** exist in the
`wgpu-hal-27.0.4` copy also present here, i.e. it is new in the 30 line.

**Question.** The smallest *real* way to end up with a `DXGI_FORMAT_NV12` `ID3D12Resource` whose
pixels our wgpu compositor wrote, with no CPU round trip, so it can be handed to NVENC's D3D12 input
path (`NV_ENC_REGISTER_RESOURCE.resourceType = DIRECTX`, `resourceToRegister = ID3D12Resource*`,
`pInputFencePoint`, `chromaOffset` — all already bound and unused, `ferrous-nvenc/src/sys.rs:9348-9356`,
`:9370-9386`).

---

## 0. Answer in five lines

1. `wgpu-hal` 30.0.2 has `dx12::Texture::with_plane_slice` (`wgpu-hal-30.0.2/src/dx12/mod.rs:1109`),
   reachable from the `wgpu` layer because it is a public inherent method on the very type
   `wgpu::hal::dx12::Device::texture_from_raw` returns — and this tree already calls that
   (`crates/ferrous-render/src/shared.rs:451-469`).
2. It pins `PlaneSlice` on **views** and the **copy subresource index**, and *nothing else*: the
   transition-barrier path ignores it (`dx12/command.rs:507-579`).
3. So "render the Y pass and the UV pass into two wrappers of one resource" (option **A**) is
   accepted by the type system but is exactly the shape the hal's own safety note forbids
   (`dx12/mod.rs:1104-1108`), and its barriers are whole-resource (`ALL_SUBRESOURCES`), not per
   plane.
4. Therefore the least invasive **sound** shape is **C′**: keep today's two render passes into the
   pass's own `R8Unorm`/`Rg8Unorm` textures (`gpu.rs:6099-6100`) and copy each one into its plane
   of a D3D12 NV12 resource through the two plane wrappers with `COPY_DST`. That is the hal's
   explicitly sanctioned use of `with_plane_slice`, needs no raw D3D12 command list, no PSO, no
   second queue, and no new device feature.
5. Cost: **+2 copies/frame**, 3.11 MB read + 3.11 MB written at 1080p (6.22 MB moved) against the
   16.59 MB the BGRA-slot hand-off moves today — cheaper, but *additive* until the D3D11 hand-off is
   deleted, so it is a test-only spike now and a product decision gated on
   `docs/archive/wip/nv12/ANALYSIS.md` §6.3.

**The one API that decides it:** `wgpu::hal::dx12::Texture::with_plane_slice` — plus the fact that
its plane override reaches views and copies but **not** barriers.

---

## 1. What `with_plane_slice` actually does, and how the `wgpu` layer reaches it (Q1)

### 1.1 The hal type

```rust
// wgpu-hal-30.0.2/src/dx12/mod.rs:1063-1077
pub struct Texture {
    resource: Direct3D12::ID3D12Resource,
    format: wgt::TextureFormat,
    dimension: wgt::TextureDimension,
    size: wgt::Extent3d,
    mip_level_count: u32,
    sample_count: u32,
    allocation: suballocation::Allocation,
    /// Pins `PlaneSlice` for every view and copy derived from this texture,
    /// overriding the default aspect-based derivation. …
    plane_slice_override: Option<u32>,
}
```

`with_plane_slice` is four lines (`:1109-1118`): a `debug_assert!` that the declared format is
single-plane (`:1110-1115`, so **do not** declare `NV12`), then `plane_slice_override =
Some(plane_slice)`. The override is read in exactly three places:

| consumer | file:line | gets the plane right? |
|---|---|---|
| `ViewDescriptor::plane_slice()` — RTV/SRV/UAV descriptors | `dx12/view.rs:15-33`, `:46-51`; SRV `:115`, `:135`; UAV `:201`, `:210`; RTV `D3D12_TEX2D_RTV { PlaneSlice }` `:258-263`, `D3D12_TEX2D_ARRAY_RTV { PlaneSlice }` `:274-281` | **yes** |
| `Texture::calc_subresource_for_copy()` — `CopyTextureRegion` / buffer copies | `dx12/mod.rs:1150-1164`; call sites `dx12/command.rs:656`, `:663` (tex→tex), `:732` (buf→tex), `:769` (tex→buf) | **yes** |
| `transition_textures()` — every resource barrier | `dx12/command.rs:507-604` | **no — override never consulted** |

That third row is the whole story. In `transition_textures` the planes come from the *declared
format* and the barrier *range*, not from the wrapper:

```rust
// dx12/command.rs:526 — the "full resource" case
Subresource: Direct3D12::D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
...
// :537-543 — a full-range barrier on a 1-mip, 1-layer texture takes that case
if barrier.range.is_full_resource(barrier.texture.format, tex_mip_level_count, tex_array_layer_count) {
    self.temp.barriers.push(raw);
} else {
    // :553-567 — otherwise planes come from format.planes(), and R8Unorm has none
    // :569-579 — subresource = calc_subresource(mip, layer, plane)
}
```

`is_full_resource` (`wgpu-types-30.0.2/src/texture.rs:984-1007`) is true for `aspect: All` on a
single-plane format, so **every render-pass attachment or full-texture copy on a `R8Unorm` wrapper of
an NV12 resource emits `ALL_SUBRESOURCES`, i.e. it transitions both planes.** The `PlaneSlice` field
exists on the *views* and on the *copy*, so descriptors and copies are correct — barriers are
resource-wide.

### 1.2 Is it reachable from `wgpu`?

Yes, without patching anything. `wgpu::Device::create_texture_from_hal` exists
(`wgpu-30.0.2/src/api/device.rs:307-364`):

```rust
pub unsafe fn create_texture_from_hal<A: hal::Api>(
    &self,
    hal_texture: A::Texture,       // = wgpu::hal::dx12::Texture here
    desc: &TextureDescriptor<'_>,
    initial_state: wgt::TextureUses,
) -> Texture
```

and the hal constructor is `wgpu::hal::dx12::Device::texture_from_raw`
(`dx12/device.rs:465-486`):

```rust
pub unsafe fn texture_from_raw(
    resource: Direct3D12::ID3D12Resource,   // takes ownership of one COM reference
    format: wgt::TextureFormat,
    dimension: wgt::TextureDimension,
    size: wgt::Extent3d,
    mip_level_count: u32,
    sample_count: u32,
) -> super::Texture
```

So `texture_from_raw(...).with_plane_slice(1)` compiles, and this repository already uses the
pattern (minus the plane) in two places:

* shared preview canvas: `crates/ferrous-render/src/shared.rs:451-469` (`texture_from_raw` +
  `create_texture_from_hal`, `initial_state = UNINITIALIZED`);
* D1-B encoder slot: `crates/ferrous-render/src/gpu.rs:1372-1392` (`initial_state = COLOR_TARGET`
  or `COPY_DST`);
* shared capture import: `gpu.rs:3481-3504` (`initial_state = RESOURCE`).

### 1.3 What it requires (and what it does not check)

The `unsafe` contract (`wgpu-30.0.2/src/api/device.rs:331-338`, `wgpu-core-30.0.2/src/device/global.rs:345-351`):

* the hal texture must have been created from *this* device;
* it must respect `desc` — wgpu-core does **not** cross-check the hal texture against the
  descriptor (`wgpu-core/src/device/resource.rs:1245-1275` only calls `describe_format_features`,
  registers the raw texture and inserts the tracker at `initial_state`);
* it must be initialised, and `initial_state` must match the driver-side state at the moment of wrap;
* **ownership**: `create_texture_from_hal` moves the `hal::Texture` (one COM reference) into wgpu.
  The caller keeps its own `ID3D12Resource` clone for lifetime (`shared.rs:349-350`, `:452`, `:483`) —
  that is why `SharedCanvas` has a `_resource` field.

`desc.format` must be a format the device supports: `R8Unorm` / `Rg8Unorm` always are, and both are
renderable (the existing pass already renders into `Rg8Unorm`, `gpu.rs:6209`). `NV12` itself would
need `Features::TEXTURE_FORMAT_NV12` (`wgpu-types-30.0.2/src/texture/format.rs:867`) — irrelevant for
the wrapper route, because the wrappers declare plane formats.

---

## 2. Option A — raw NV12 resource, two wrappers, two render passes (Q2)

*Is it accepted?* Yes. Two `create_texture_from_hal` calls with two clones of the same
`ID3D12Resource` produce two independent `wgpu::Texture`s. The type system has no aliasing notion:
`wgpu-core` stores each as its own `Box<dyn DynTexture>`, the resource is COM-refcounted, and
`add_raw_texture` is only a counter (`dx12/device.rs:617-619`). Nothing detects that both wrappers
address one allocation.

*What must the states be?* With `Y = R8Unorm (w×h)` and `UV = Rg8Unorm (w/2×h/2)`, plane 0's
subresource index is `0` and plane 1's is `1` (`calc_subresource`: `mip + (layer + plane*layers)*mips`,
`dx12/mod.rs:1146-1148`). The barriers, however, are `ALL_SUBRESOURCES`, so what the two wrappers
actually do in one encoder is:

| step | wrapper tracker says | barrier emitted | real resource state |
|---|---|---|---|
| create | — | — | COMMON |
| Y pass begin | `UNINITIALIZED`→`COLOR_TARGET` | `COMMON → RENDER_TARGET`, ALL subresources (`command.rs:526`) | RENDER_TARGET (both planes) |
| UV pass begin | `UNINITIALIZED`→`COLOR_TARGET` | `COMMON → RENDER_TARGET`, ALL subresources — **state-before is now a lie** | RENDER_TARGET |
| hand-off | tracked `COLOR_TARGET` | *nothing transitions it back* | RENDER_TARGET |

Two independent problems:

1. the UV wrapper's first barrier has a stale `StateBefore` — the D3D12 debug layer reports a state
   mismatch (and this repo's debug builds turn the D3D12 debug layer on for every wgpu instance,
   `gpu.rs:2717-2726`);
2. the resource ends every frame in `RENDER_TARGET`, and wgpu has no path to transition it back to
   `COMMON` — nothing in the tree does a "prepare this for a foreign reader" transition, and there is
   no raw command-list hook to do it ourselves on wgpu's queue.

The ladder can be made *self-consistent* by telling wgpu the truth about the ladder instead of the
truth about creation: pass `initial_state = COLOR_TARGET` for the UV wrapper (its transition then
becomes a no-op) and record the Y pass before the UV pass unconditionally. Then frame 1 emits exactly
one real barrier and later frames emit none. That is a working hack, and it is why A is *reachable* —
but it is bookkeeping that no test currently protects, and it leaves the texture in a state a foreign
consumer must not see.

*And it contradicts the API.* The hal's own note (`dx12/mod.rs:1089-1108`) is explicit:

> wgpu's state tracker treats these wrappers as independent textures … do not submit work touching
> both wrappers in the same submission unless every access goes through `COPY_SRC` / `COPY_DST` on
> the wrapper that owns that plane's subresource …

A render pass is not `COPY_SRC`/`COPY_DST`. **Option A is the smallest in lines and the one the
vendor hook was not written for.**

---

## 3. Option B — keep the BGRA canvas, convert with a raw D3D12 pass (Q3)

What it costs, counting only what the tree does not already have:

| piece | why | ~lines |
|---|---|---|
| NV12 resource | as in §2, but created raw anyway | 45 |
| PSO + root signature + descriptor heap | no wgpu objects may be reused for a foreign PSO | 120 |
| pixel shader in DXBC/DXIL | our WGSL (`gpu.rs:5953-6069`) is not consumable by D3D12; FXC/DXC is a build-system dependency (`docs/QT-CI.md`, `package-qt.ps1` payload) | 60 + build |
| command allocator/list + `ExecuteCommandLists` | must run on the same queue to stay ordered | 60 |
| barriers for the **canvas**, which wgpu owns | we would transition a `wgpu::Texture` behind its tracker's back | 15, and the hazard is not line-counted |
| fence sync | see below | 30 |

Sync is the easy part, because wgpu exposes its own queue:

* `queue.as_hal::<wgpu::hal::api::Dx12>()` → `hal::dx12::Queue`;
* `Queue::as_raw() -> &ID3D12CommandQueue` (`dx12/mod.rs:816-818`) — execute our list there and it is
  ordered against wgpu's own submissions by submission order;
* `add_wait_fence(fence, value)` / `add_signal_fence(fence, value)`
  (`dx12/mod.rs:820-844`) stage `Queue::Wait`/`Signal` around wgpu's next `queue.submit` — the same
  hooks `shared.rs:313-326` and `gpu.rs:1636-1642` already use;
* alternatively `hal.raw_device().CreateFence` + `SetEventOnCompletion` for a CPU wait (only in a
  test, never on the render thread).

The blocker is not code, it is state ownership: the pass must *read* the BGRA canvas, which wgpu
believes is in some state, and a foreign command list cannot transition it safely. The only clean
escape is reading a texture wgpu does not track, which means a copy — i.e. the raw pass buys nothing
over C′ except a new shader.

**GPU budget:** a second full-canvas conversion pass on top of the existing one is
`docs/GPU-BUDGET.md:87-99` ("needs proof") at best and `:110` ("any always-on per-frame full-window
pass") at worst. Not recommended.

---

## 4. Option C — separate plane resources and a merge copy (Q4)

**Does D3D12 allow a single-copy plane merge?** No single copy, but **per-plane copies are the
documented mechanism**, not a workaround: each plane of a 4:2:0 resource is its own subresource
(`D3D12CalcSubresource(mip, layer, plane, mips, arrays)`, MS "Subresources"), and
`D3D12_TEXTURE_COPY_LOCATION.SubresourceIndex` selects it. The compatibility rule for
`CopyTextureRegion` is "identical or from the same type group", and `GetCopyableFootprints` reports the
NV12 plane footprints as `R8_TYPELESS` / `R8G8_TYPELESS`, i.e. the same group as `R8_UNORM` /
`R8G8_UNORM`. So `R8_UNORM → NV12 plane 0` and `R8G8_UNORM → NV12 plane 1` are legal copies; there is
no single `CopyResource` that writes both planes at once.

Two implementations:

* **C-raw:** our own D3D12 command list with two `CopyTextureRegion` calls, on wgpu's raw queue
  (§3's sync). Cost: the allocator/list/fence code (~90 lines) and the same queue-tracking
  awkwardness, for two copies wgpu could have recorded itself.
* **C′ (recommended):** do the merge *through wgpu*, into two wrappers of the NV12 resource with
  `COPY_DST`. `copy_texture_to_texture` resolves the destination subresource through
  `calc_subresource_for_copy` (`dx12/command.rs:663`), which honours the override
  (`dx12/mod.rs:1150-1164`), so plane 1 lands in subresource 1 — no raw D3D12 at all. This is
  precisely the "every access goes through `COPY_DST` on the wrapper that owns that plane" subset
  the hal's safety note blesses (`dx12/mod.rs:1104-1107`).

WGSL-visible limits that kill the tempting shortcuts (all verified in wgpu-core 30.0.2):

* the copy validator allows a planar **source** plane (`R8Unorm`/`Rg8Unorm` destination:
  `transfer.rs:1391-1414`) but **not** a planar destination: the destination aspect must equal the
  whole format's aspects (`transfer.rs:1481-1483`), so
  `copy_texture_to_texture(R8Unorm → NV12, aspect: Plane0)` is rejected with `CopyDstMissingAspects`;
* and a `TextureFormat::NV12` texture is **sampling-only** in 30.0.2 — its allowed usages are
  `TEXTURE_BINDING` alone (`format.rs:930`, `:1005`, with the comment at `:1003-1004` "only support
  sampling nv12 and p010 … until we implement transfer plane data"), so it has no `COPY_SRC` either.
  Neither reads nor writes go through the native format; only the plane wrappers work.
* the one-texture tricks (wrap once as `NV12`, write it with an aspect) are impossible: `NV12` is
  not renderable (`wgpu-types/src/texture/format.rs:1005`, `:749`) and `with_plane_slice`'s
  `debug_assert!` rejects a planar format anyway (`dx12/mod.rs:1110-1115`).

**Cost of C′ at 1080p:** Y 2,073,600 B + UV 1,036,800 B = 3.11 MB per plane set; two copies move
6.22 MB (3.11 read from the pass textures + 3.11 written). At 4K canvas → 1080p encoder it is still
6.22 MB, versus the 33.2 MB canvas-sized BGRA copy today.

---

## 5. Ranking

| | shape | new GPU work/frame | new code | API contract | debug-layer risk | verdict |
|---|---|---|---|---|---|---|
| **A** | render Y/UV straight into the two plane wrappers | 0 copies (saves 6.2 MB) | ~90 (resource + 2 wrappers + 2-line pass retarget) | violates `dx12/mod.rs:1104-1108` | high: duplicate `ALL_SUBRESOURCES` barriers, stale `StateBefore` | reachable, smallest, **do not ship**; keep as the optimisation to revisit only if upstream gives per-plane barriers |
| **C′** | render into the pass's own planes, copy each into a wrapper | +2 copies, 6.22 MB moved | ~120 (resource + wrappers) + ~25 (pass `encode_into`) | **is** the sanctioned subset | low: one barrier ladder, provable | **least invasive that is sound; the spike** |
| **C-raw** | same, merge with our own `CopyTextureRegion` | same as C′ | +90 (cmd list/allocator/sync) | fine | low | only if C′'s format pair is rejected (fallback below) |
| **B** | raw D3D12 compute/render BGRA→NV12 | a *second* full-canvas pass | ~330 + a shader toolchain | fine for our resource, hazardous for wgpu's canvas | medium | rejected (GPU budget, cost) |
| **D** (existing) | keep D3D11 ring + video processor, move only the writer | removes the 16.59 MB copy | ~140 | n/a | n/a | still the production target of `ANALYSIS.md`; C′ is its missing piece |

**Fallback if D3D12 rejects `R8_UNORM → NV12 plane` copies** (the one unproven assumption): copy the
pass output texture → a `COPY_DST` buffer (the machinery already exists for the readback path,
`gpu.rs:6258-6287`) and then buffer → plane subresource with a `PLACED_FOOTPRINT` source, which is the
documented "upload texture data through buffers" path. Same code size, +2 copies again, no format-pair
question. The spike answers this in its first five minutes.

---

## 6. The exact minimal spike (C′)

### 6.1 What it proves

1. A `DXGI_FORMAT_NV12` `ID3D12Resource` created on the compositor's device can be wrapped **twice**
   by wgpu with `with_plane_slice`, written by two copies per frame, and read back with the pixels we
   expect — with the D3D12 debug layer silent.
2. The bytes are *identical* to today's `Nv12Pass` readback path for the same frame (`gpu.rs:6344`
   `nv12_matches_a_reference_conversion`, `:6258-6287` buffer copies).
3. (second, separate test) the resource registers and encodes with NVENC's D3D12 path.

### 6.2 Files and sizes

| file | change | ~lines |
|---|---|---|
| `crates/ferrous-render/src/nv12_target.rs` (new, `#![cfg(windows)]`) | `Nv12Target::new(device, size, share)`, `y_plane()/uv_plane()`, `handle()`, `drop` | 130 |
| `crates/ferrous-render/src/lib.rs` | `mod nv12_target;` (private for the spike) | 1 |
| `crates/ferrous-render/src/gpu.rs` — `impl Nv12Pass` (~`:6232`) | factor the two-pass loop out of `encode` into `render_planes()`, add `fn encode_into(&self, enc, dst: &Nv12Target)` (both stay private: the test is in the same file's `mod tests`) | 25 |
| `crates/ferrous-render/src/gpu.rs` — `mod tests` (~`:6344`) | `#[ignore = "needs a D3D12 compositor"] fn nv12_texture_planes_match_the_readback()`: builds its own `Nv12Pass::new(&g.device, &g.queue, &g.target, …)` and `Nv12Target`, so no product wiring and no accessor is needed | 150 |
| `crates/ferrous-nvenc/src/lib.rs` — `mod tests` | `#[ignore = "needs an NVIDIA GPU"] fn hardware_registers_a_d3d12_nv12_texture()` (raw `nvEncRegisterResource` + `nvEncMapInputResource` + one `nvEncEncodePicture` through the public `Session { api, enc }`, `lib.rs:589-593`) | 90 |

Total: ~400 lines, two ignored tests, **zero product-path change** (the counter/`record` wiring is
§6.7, deliberately not in the spike).

### 6.3 The resource and the two wrappers

```rust
// crates/ferrous-render/src/nv12_target.rs (new)
//! One D3D12 NV12 resource written by the compositor and read by an encoder.
//!
//! wgpu has no NV12 render target, and `wgpu::TextureFormat::NV12` is sampling-only in 30.0.2
//! (allowed usages = `TEXTURE_BINDING`, `wgpu-types/src/texture/format.rs:930`, `:1005`), so the
//! resource is wrapped as two single-plane textures with `with_plane_slice`
//! (`wgpu-hal-30.0.2/src/dx12/mod.rs:1109`). The plane override reaches views and `CopyTextureRegion`
//! subresources but **not** transition barriers, which are whole-resource (`dx12/command.rs:526`);
//! the wrapper states below are ordered so that the only real barrier is the first
//! `COMMON -> COPY_DEST`.

use anyhow::{Context, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

pub struct Nv12Target {
    /// wgpu owns a clone per wrapper; this keeps the allocation alive for the ring/encoder.
    _resource: ID3D12Resource,
    y: wgpu::Texture,                  // plane 0, R8Unorm  (w,   h)
    uv: wgpu::Texture,                 // plane 1, Rg8Unorm (w/2, h/2)
    handle: Option<usize>,             // NT handle, only when an encoder is on another device
    size: (u32, u32),
}

impl Nv12Target {
    pub fn new(device: &wgpu::Device, (w, h): (u32, u32), share: bool) -> Result<Self> {
        anyhow::ensure!(w > 1 && h > 1 && w % 2 == 0 && h % 2 == 0, "NV12 needs even sides");
        let hal = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }
            .context("the compositor is not on D3D12")?;
        let raw = hal.raw_device();

        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: u64::from(w),
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            // RENDER_TARGET keeps an in-place render open; SIMULTANEOUS_ACCESS makes COMMON the
            // steady state so the encoder reads it without a barrier — the same contract the
            // shared preview ring relies on (`shared.rs:26-29`, `gpu.rs:4898-4901`).
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
        };
        let mut resource: Option<ID3D12Resource> = None;
        unsafe {
            raw.CreateCommittedResource(
                &heap, D3D12_HEAP_FLAG_SHARED, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut resource,
            )
        }
        .context("CreateCommittedResource(NV12)")?;
        let resource = resource.context("CreateCommittedResource returned nothing")?;

        let handle = if share {
            let child: ID3D12DeviceChild = resource.cast()?;
            let raw_handle =
                unsafe { raw.CreateSharedHandle(&child, None, GENERIC_ALL.0, PCWSTR::null()) }?;
            Some(raw_handle.0 as usize)
        } else {
            None
        };

        let y = wrap(device, &resource, wgpu::TextureFormat::R8Unorm, (w, h), 0,
                     wgpu::TextureUses::UNINITIALIZED);
        let uv = wrap(device, &resource, wgpu::TextureFormat::Rg8Unorm, (w / 2, h / 2), 1,
                      wgpu::TextureUses::COPY_DST);
        Ok(Self { _resource: resource, y, uv, handle, size: (w, h) })
    }

    pub fn y_plane(&self) -> &wgpu::Texture { &self.y }
    pub fn uv_plane(&self) -> &wgpu::Texture { &self.uv }
    pub fn size(&self) -> (u32, u32) { self.size }
    pub fn handle(&self) -> Option<usize> { self.handle }
}

/// A single plane of `resource`, described as if it were a texture of that plane's format.
fn wrap(device: &wgpu::Device, resource: &ID3D12Resource, format: wgpu::TextureFormat,
        (w, h): (u32, u32), plane: u32, initial: wgpu::TextureUses) -> wgpu::Texture {
    let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
    let desc = wgpu::TextureDescriptor {
        label: Some("nv12 plane"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::COPY_DST,   // + RENDER_ATTACHMENT to try option A
        view_formats: &[],
    };
    // SAFETY: same device, the size/format/mip/sample count describe this plane exactly, and the
    // COM reference is kept alive by `Nv12Target`.
    let hal = unsafe {
        wgpu::hal::dx12::Device::texture_from_raw(
            resource.clone(), format, wgpu::TextureDimension::D2, size, 1, 1,
        )
    }
    .with_plane_slice(plane);
    unsafe { device.create_texture_from_hal::<wgpu::hal::api::Dx12>(hal, &desc, initial) }
}

impl Drop for Nv12Target {
    fn drop(&mut self) {
        if let Some(h) = self.handle {
            // SAFETY: created by `CreateSharedHandle` above; the resource's own refcount keeps the
            // texture alive while GPU work and the encoder still use it.
            unsafe { let _ = CloseHandle(HANDLE(h as *mut _)); }
        }
    }
}
```

Two notes that the spike must confirm rather than assume:

* **`COPY_DST` as the UV wrapper's `initial_state`** is only true from the moment plane 0's copy is
  recorded. Create the UV wrapper lazily on the first frame, or accept one debug-layer state-mismatch
  message on frame 1. The invariant that keeps every later frame silent is: **plane 0's copy is
  recorded before plane 1's, in the same encoder** (plane 0's first barrier is the one real
  `COMMON → COPY_DEST`, and it is `ALL_SUBRESOURCES`).
* the resource then lives in `COPY_DEST` and, because of `ALLOW_SIMULTANEOUS_ACCESS`, decays to
  `COMMON` when the submission completes (`shared.rs:26-29`; the same trick
  `gpu.rs:4898-4914` uses to put the shared canvas tracker back after a copy). `COMMON` is what a
  foreign reader (NVENC, D3D11) wants. There is no `GetState` to ask, so confirm it with the debug
  layer and with the readback in §6.5.

### 6.4 The writing side

Add to `impl Nv12Pass` (factoring the loop out of `encode`, `gpu.rs:6240-6257`, so both paths share
the pipelines):

```rust
/// Renders Y and UV into this pass's own plane textures. Same pipelines as `encode`.
fn render_planes(&self, enc: &mut wgpu::CommandEncoder) {    for (pipe, view) in [(&self.y_pipe, &self.y_view), (&self.uv_pipe, &self.uv_view)] {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("nv12"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view, depth_slice: None, resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                        store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// Writes the two planes into `dst`'s two wrappers of one NV12 resource. No read-back.
fn encode_into(&self, enc: &mut wgpu::CommandEncoder, dst: &Nv12Target) {
    let (w, h) = self.dst;
    self.render_planes(enc);
    // plane 0 first: its first barrier is the whole-resource COMMON -> COPY_DEST transition.
    for (tex, plane, pw, ph) in [
        (&self.y_tex, dst.y_plane(), w, h),
        (&self.uv_tex, dst.uv_plane(), w / 2, h / 2),
    ] {
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: tex, mip_level: 0,
                origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: plane, mip_level: 0,
                origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
        );
    }
}
```

`aspect: All` + the wrapper's override is what makes the destination subresource 1 for the UV copy
(`dx12/mod.rs:1150-1164`); do **not** pass `Plane1` here — the wrapper already owns the plane and
`TextureAspect::Plane0/Plane1` would have to fight `wgpu-core`'s destination-aspect check.

### 6.5 Validation

Dump **the resource**, not the wrapper chain, so the check is independent of the copy path:

1. `device.poll(Wait)` after the submit.
2. `resource.ReadFromSubresource(dst, row_pitch, slice_pitch, 0, None)` and `…, 1, …` for plane 1
   (five arguments: destination, row pitch, slice pitch, subresource, source box). CPU reads are
   legal because the resource is simultaneously-access and therefore in `COMMON`. (If the driver
   disagrees, fall back to a *fresh* read wrapper — `initial_state = UNINITIALIZED`, one plane per
   submission, `copy_texture_to_buffer` with `aspect: All`, exactly `gpu.rs:6264-6284`.)
3. Compare with `gpu().compose_into(&[layer], vec![], true).nv12` (`gpu.rs:6344-6380`), which is the
   same shader writing the same textures through the existing buffer copies: **assert byte equality**
   for 24 moving frames plus the four patches below. Equality, not SSIM — this is the same arithmetic.

Pixel bars (BT.709 limited, shader `gpu.rs:6043-6055`, `:6060-6064`):

| source BGRA | Y | Cb | Cr |
|---|---|---|---|
| 0,0,0 | 16 | 128 | 128 |
| 255,255,255 | 235 | 128 | 128 |
| 255,0,0 | 63 | 102 | 240 |
| 0,255,0 | 173 | 42 | 26 |
| 0,0,255 | 32 | 240 | 118 |

Assert `|Δ| ≤ 1` per plane at the patch centre, plus a 75 % SMPTE bar pattern compared patch by
patch against the reference frame (`ANALYSIS.md` §4's bar). Then:

* **geometry**: plane 1 is exactly `(w/2, h/2)` and its last row/column holds the bottom-right
  colour (the off-by-one that silently crops chroma);
* **siting**: a 2×2 checkerboard, chroma edge centroid within 0.25 sample of the luma edge;
* **no debug-layer messages** on a debug-build run — wgpu turns the D3D12 debug layer on for every
  instance in debug builds (`gpu.rs:2717-2726`), so a duplicate/stale barrier fails the run by
  itself, and `--test-threads=1` avoids the layer's known parallel-creation abort.

### 6.6 The NVENC half

Separate ignored test in `ferrous-nvenc` (`Api::open` is already public and documented for a
`ID3D12Device*`, `lib.rs:569-586`; `Session`'s fields are `pub`, `lib.rs:589-593`):

```rust
// coarse shape — no production change, one session, one packet
let session = unsafe { api.open(d3d12_device.as_raw()) }?;   // D3D12 device = the compositor's
let mut r: NV_ENC_REGISTER_RESOURCE = zeroed();
r.version = struct_ver(5);
r.resourceType = DIRECTX;
r.width = w; r.height = h;
r.resourceToRegister = resource.as_raw();                   // ID3D12Resource*
r.bufferFormat = NV12;
r.bufferUsage = NV_ENC_INPUT_IMAGE;
// optional and race-free: r.pInputFencePoint = &fence_point { pFence, value, bWait: 1, bSignal: 0 }
nvEncRegisterResource(session.enc, &mut r)?;
let mut m: NV_ENC_MAP_INPUT_RESOURCE = zeroed(); m.version = struct_ver(4);
m.registeredResource = r.registeredResource;
nvEncMapInputResource(session.enc, &mut m)?;                // then one EncodePicture
```

Bar: `NV_ENC_SUCCESS` from both calls, one `NV_ENC_SUCCESS` encode, one packet whose decoded Y at a
known patch matches §6.5. Keep it a *single* session on the compositor's device — that is what makes
this test legal; putting two sessions there is the measured `NV_ENC_ERR_INVALID_DEVICE` case
(`fabric.rs:23-28`), and is out of scope for the spike.

The production shape is the other way round: create the resource with `D3D12_HEAP_FLAG_SHARED` (as
here), `CreateSharedHandle`, and let every session open it on its **own D3D11 device** exactly as
`create_slots`/`mapped_input` do today (`fabric.rs:939-945`, `encoder.rs:1057-1079`). That change is
*only the writer* and it also retires `ANALYSIS.md` risk 8 (D3D12 rendering into a D3D11-created NV12
texture) by inverting who creates the surface.

### 6.7 Wiring, if the spike passes

Only then: `GpuCompositor::ensure_nv12` gains an `nv12_target: Option<Nv12Target>` next to `nv12`
(`gpu.rs:4664-4720`), the nv12 branch in `record` prefers `encode_into` (`gpu.rs:4942-4949`), the
fence is staged on the same submit as every other encoder signal (`gpu.rs:1636-1642`), and the
pipeline counters gain `nv12_plane_copies` (`gpu.rs:94`, printed at `:318`) so
`tools/pipeline-budget.ps1` can see the two extra copies. Until the BGRA slot copy
(`gpu.rs:1615-1631`) is deleted in the same series, this is **net +6.22 MB/frame** — a regression —
so it stays behind a test / `FERROUS_ENCODER_NV12_TEXTURE=1` and off by default.

---

## 7. wgpu 0.2x limits that matter (Q6)

| limit | evidence | consequence |
|---|---|---|
| `create_texture_from_hal` is `unsafe`, takes ownership of the hal texture, and is never cross-checked against `desc` | `wgpu-30.0.2/src/api/device.rs:331-364`; `wgpu-core/src/device/resource.rs:1245-1275` | a wrong size/format is silent; the caller must keep the resource alive (`shared.rs:349-350`) |
| `with_plane_slice` is safe but shifts hazard tracking onto the caller | `dx12/mod.rs:1089-1108` | only `COPY_SRC`/`COPY_DST` per plane in one submission; renders through two wrappers are outside the contract |
| **transition barriers ignore the plane override** | `dx12/command.rs:507-579`; `is_full_resource` `wgpu-types/src/texture.rs:984-1007` | barriers are `ALL_SUBRESOURCES`; the two planes can never be in different states, so option A's end state cannot be reasoned about per plane |
| a full-range barrier on the wrapper is `ALL_SUBRESOURCES` even for the copy path | `command.rs:526`, `:537-543` | the `initial_state` ladder in §6.3 is mandatory, not cosmetic |
| `NV12` exists as a format but is **sampling-only** (allowed usages = `TEXTURE_BINDING`), not renderable, and copies **into** a plane are rejected | `wgpu-types/src/texture/format.rs:930`, `:1003-1006`, `:867`; `wgpu-core/src/command/transfer.rs:1481-1483` | the "one native NV12 texture + aspect writes/readbacks" shortcut does not exist; plane wrappers or raw D3D12 only |
| `wgpu::hal::dx12::Texture` is only reachable with the `dx12` backend compiled in | `wgpu` feature set (Windows default) | the spike module is `#[cfg(windows)]`, like `shared.rs` |

What is **not** a limitation: the type system has no objection to two textures over one resource, and
the plane override is honoured for every view kind we need (RTV, SRV, UAV) and for
`CopyTextureRegion`'s subresource index.

---

## 8. Risks and what would change the answer

1. **`R8_UNORM → NV12 plane` copy rejection.** The one unproven OS-level assumption (§4). Fallback in
   §5; the spike's first assert decides it.
2. **ALL_SUBRESOURCES barriers vs simultaneous access.** Because the resource is
   `ALLOW_SIMULTANEOUS_ACCESS`, `COMMON` is always a legal state and decay is automatic; if the debug
   layer nevertheless objects to the first `COMMON → COPY_DEST`, create the resource *in*
   `COPY_DEST` and pass `initial_state = COPY_DST` for both wrappers (no barriers at all, ever).
3. **Formats the NVENC driver accepts.** It is registered as `NV_ENC_BUFFER_FORMAT_NV12` against an
   `ID3D12Resource`; the driver also wants pitch/`chromaOffset` defaults, and §6.6's test is what
   proves the field values rather than the struct being bound.
4. **Two sessions on the compositor's device** stays forbidden (`fabric.rs:23-28`); the production
   hand-off must be the NT handle to per-session D3D11 devices, or a per-session D3D12 duplicate.
5. **The extra 6.22 MB/frame** is a regression until the D3D11 conversion leaves. The product gate is
   unchanged: `docs/archive/wip/nv12/ANALYSIS.md` §6.1 Stage 0 (is the hand-off ≥ 0.5 ms?) and §6.3's A/B.

---

## 9. What this document does not decide

* Whether the compositor *should* write NV12 at all (that is `ANALYSIS.md`'s cost model; this is only
  the mechanical "how").
* P010/HDR: the same two-wrapper shape works (plane 0 `R16Unorm`, plane 1 `Rg16Unorm`), but the
  colour decisions belong to `ANALYSIS.md` §6.2 risk 4.
* Whether the encoder should move to D3D12 at all — C′ deliberately keeps the D3D11 NVENC path
  working through the NT handle, so this route does not force `NV_ENC_ERR_INVALID_DEVICE` questions.

---

## Sources

* `crates/ferrous-render/src/gpu.rs` — `Nv12Pass` `:5880-6288` (`:6099-6100` plane formats,
  `:6208-6209` pipelines, `:6232-6257` two passes, `:6258-6287` buffer copies), `ensure_nv12`
  `:4664-4720`, `record`'s nv12 branch `:4942-4949`, `feed_encoders` `:1587-1649` (`:1638-1642`
  fence), slot wrapping `:1372-1392`, shared-canvas restore `:4898-4914`, `nv12_passes` `:94`,
  `:318`, `:4947`, test `nv12_matches_a_reference_conversion` `:6344`.
* `crates/ferrous-render/src/shared.rs` — `:26-29` simultaneous-access contract, `:313-326`
  staged fences, `:342-486` `SharedCanvas` (resource → `texture_from_raw` → `create_texture_from_hal`),
  `:488-496` drop.
* `crates/ferrous-nvenc/src/fabric.rs` — `:23-28` one device per session, `:413-448` BGRA slots +
  D3D12 open, `:778-849` converter (video processor blit), `:911-952` NV12 slots + NT handles.
* `crates/ferrous-nvenc/src/encoder.rs` — `:462-475` session open (DIRECTX), `:637-653` register,
  `:1057-1079` mapped input.
* `crates/ferrous-nvenc/src/sys.rs` — `:9348-9356` `NV_ENC_INPUT_RESOURCE_D3D12`, `:9370-9386`
  `NV_ENC_REGISTER_RESOURCE` with `pInputFencePoint`/`chromaOffset`.
* `wgpu-hal-30.0.2/src/dx12/mod.rs` — `:1063-1123` `Texture` + `with_plane_slice`, `:1145-1164`
  subresource maths, `:805-844` `Queue::as_raw`/`add_wait_fence`/`add_signal_fence`.
* `wgpu-hal-30.0.2/src/dx12/view.rs` — plane in SRV/UAV/RTV descriptors.
* `wgpu-hal-30.0.2/src/dx12/command.rs` — `:507-604` transitions (no plane override), `:640-816`
  copies (override honoured).
* `wgpu-hal-30.0.2/src/dx12/device.rs` — `:465-486` `texture_from_raw`, `:617-619`
  `add_raw_texture`.
* `wgpu-30.0.2/src/api/device.rs` — `:307-364` `create_texture_from_hal`.
* `wgpu-core-30.0.2/src/device/resource.rs:1245-1275`, `src/command/transfer.rs:1379-1539`
  (planar split source-only), `:1254-1369` (`copy_texture_to_buffer`).
* `wgpu-types-30.0.2/src/texture/format.rs:487-488`, `:532-538`, `:867`; `src/texture.rs:984-1007`.
* `docs/archive/wip/nv12/ANALYSIS.md` — the plane-slice claim (§0, §2.3), risk 7 (aliasing) and risk 8
  (D3D11-created NV12 texture), §6.1 Stage 1, §6.3 measurement.
* `docs/archive/PIPELINE-REBUILD-BRIEF.md:159-180` (D1 A/B/C), `:527-535` (P3-4).
* `docs/GPU-BUDGET.md:87-99`, `:101-113`.
