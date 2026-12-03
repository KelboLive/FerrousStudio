# qt-wgpu-share-spike

Standalone Rust spike for the missing production link between `ferrous-render`
(wgpu / D3D12) and the Qt shared-texture preview (`qt-texture-spike`, D3D11).

It proves that **wgpu can render into an app-allocated, NT-shareable D3D12
texture**, and that a second D3D11 device can open that texture, read it back,
and see the exact pixels. This is the engine-side half of the
`QSGSimpleTextureNode` path.

Everything in this directory is self-contained and untracked. No file in
`app/`, `crates/`, `ui-qt/`, `docs/`, `dist/`, `release/`, the workspace
`Cargo.toml`, or another spike was modified, and nothing was committed.

## Result at a glance

| Check | Result |
|---|---|
| wgpu renders into an app-created D3D12 texture | **PASS** |
| `CreateSharedHandle` NT handle opened by D3D11 `OpenSharedResource1` | **PASS** |
| BGRA8 640x360 pattern, pixel-exact readback | **PASS**, 90/90 frames, 0 mismatched bytes |
| RGBA8 640x360 pattern, pixel-exact readback | **PASS**, 10/10 frames |
| RGBA16F 640x360 pattern, pixel-exact readback | **PASS**, 30/30 frames |
| 1920x1080 BGRA8 pattern, pixel-exact readback | **PASS**, 10/10 frames |
| D3D12 debug layer errors/warnings | **0 / 0** |
| `D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS` + implicit COMMON→RT promotion | **PASS** |
| No `ALLOW_SIMULTANEOUS_ACCESS` and no first barrier | **FAILS validation** (D3D12 message 538; pixels still correct) |
| wgpu `copy_texture_to_buffer` after the GPU idles (compositor readback path) | **PASS**, 0 validation errors |
| CPU submit cost (500 frames, 640x360 and 1920x1080) | ~0.06–0.07 ms/frame |

Environment: NVIDIA RTX 4070 Ti SUPER, driver 621.01, Windows 11, Rust 1.100.0,
wgpu 30.0.2, windows 0.62.2. wgpu backend: DX12, discrete GPU.

## Why the app has to allocate the texture

wgpu's DX12 backend creates its own resources with `D3D12_HEAP_FLAG_NONE`, so
they have no NT shared handle and `ID3D12Resource::CreateSharedHandle` cannot be
used on them. The only supported direction today in `ferrous-render` is the
opposite one: `GpuCompositor::open_shared` (`gpu.rs:1180`) opens a handle made by
capture and wraps it with `create_texture_from_hal` for sampling.

For preview, the resource must start life as an **app-owned** D3D12 resource:

1. Create it on **wgpu's own `ID3D12Device`** (a D3D12 resource created on a
   different device cannot be used by wgpu's command lists, even on the same
   adapter).
2. Export an NT handle with `ID3D12Device::CreateSharedHandle`.
3. Wrap the same resource for wgpu with
   `hal::dx12::Device::texture_from_raw` + `Device::create_texture_from_hal`.
4. Open the handle from a D3D11 device on the same adapter.

## Exact flags and resource states

```cpp
// Heap
D3D12_HEAP_FLAGS heap_flags = D3D12_HEAP_FLAG_SHARED;

// Resource
D3D12_RESOURCE_FLAGS resource_flags =
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET |
    D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS;

// Creation
CreateCommittedResource(
    &heap, heap_flags, &desc,
    D3D12_RESOURCE_STATE_COMMON,   // initial state
    &clear, IID_ID3D12Resource, ...);

// Export
device->CreateSharedHandle(resource, nullptr, GENERIC_ALL, nullptr, &nt_handle);
```

**There is no `D3D12_HEAP_FLAG_ALLOW_SIMULTANEOUS_ACCESS`.** Simultaneous access
is a *resource* flag (`D3D12_RESOURCE_FLAGS`), not a heap flag. The heap only
has `D3D12_HEAP_FLAG_SHARED` (or `SHARED_CROSS_ADAPTER`). This spike confirms
that `D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS` is the flag that matters.

That resource flag does two things:

* It allows a second device/API to read the resource.
* It makes D3D12 implicitly promote the texture from `COMMON` to
  `RENDER_TARGET` on first GPU access, and **decay it back to `COMMON` when the
  GPU work finishes**. This is why the D3D11 side sees finished pixels without
  an explicit "back to COMMON" transition, and why the next wgpu frame needs no
  barrier.

wgpu's initial-state argument:

```rust
// Honest description of a freshly created COMMON resource. wgpu emits one
// legacy COMMON -> RENDER_TARGET barrier before the first render pass.
wgpu::TextureUses::UNINITIALIZED

// Or: tell wgpu it is already a render target and emit no barrier at all.
// First access then relies entirely on implicit promotion.
wgpu::TextureUses::COLOR_TARGET
```

Both pass validation on this driver. `UNINITIALIZED` is the recommended
default; it costs one barrier on the first frame and is robust on drivers that
validate the state transition. With either choice, later frames need no
barrier because wgpu's tracker believes the texture is already
`COLOR_TARGET`, while the simultaneous-access resource has decayed to `COMMON`
and is implicitly promoted again.

The failure mode is instructive. Running `--no-simultaneous --initial
color-target` (no resource flag, no first barrier) still produced the correct
pixels, but the D3D12 debug layer reported:

```text
D3D12_MESSAGE_ID(538): ID3D12CommandQueue1::ExecuteCommandLists:
Using ClearRenderTargetView ... Resource state (0x0: COMMON|PRESENT) ...
is invalid for use as a render target. Expected: RENDER_TARGET.
```

That is undefined behaviour even though this NVIDIA driver happened to render
it. The spike therefore keeps `ALLOW_SIMULTANEOUS_ACCESS` and
`TextureUses::UNINITIALIZED`. See
`evidence/bgra8_no_simultaneous_no_barrier.txt`.

## Synchronisation protocol

One shared D3D12 fence (`D3D12_FENCE_FLAG_SHARED`, exported with
`CreateSharedHandle`), monotonically increasing values:

```text
producer (wgpu/D3D12)                    consumer (D3D11 / Qt)
---------------------                    --------------------
stage_wait(free_value)  [before submit]
record + queue.submit
stage_signal(value)     [after submit, via wgpu-hal]
                                         Wait(fence, value)
                                         CopyResource(shared -> staging)
                                         Map(staging)  // blocks
                                         Unmap
                                         Signal(fence, free_value)
                                         Flush()
```

The important wgpu API is `wgpu-hal`'s DX12 queue extension, which stages the
fence operation around the **next** submit (the same mechanism
`ferrous-render` already uses for capture fences):

```rust
let hal = queue.as_hal::<wgpu::hal::api::Dx12>().unwrap();
hal.add_wait_fence(fence.clone(), free_value);   // before submit
hal.add_signal_fence(fence.clone(), value);      // after the command lists
queue.submit([command_buffer]);
```

On the D3D11 side:

```cpp
ID3D11Device5::OpenSharedFence(fence_handle, &fence11);
ID3D11DeviceContext4::Wait(fence11, value);
context->CopyResource(staging, shared);
context->Map(staging, 0, D3D11_MAP_READ, 0, &mapped);  // waits for the copy
context->Unmap(staging, 0);
context4->Signal(fence11, free_value);
context->Flush();   // D3D11 submits lazily; make the free signal visible
```

The spike reads every frame (`Readback`), so its per-frame cost includes the
test-only readback. In production Qt samples the texture as an SRV and does
not Map it.

## Pixel evidence

The shader draws a deterministic pattern: four solid quadrants (top-left red,
top-right green, bottom-left blue, bottom-right white), alpha 1.0, plus an
8-pixel-wide yellow bar at `x = (frame * 4) mod width`. The bar proves the
texture is rewritten each frame. There is no vertical flip: D3D row 0 is the
top row and Qt's `QSGSimpleTextureNode` uses top-left coordinates, the same
conclusion as `qt-texture-spike`.

BGRA8 readback (native byte order; red is `00 00 FF FF`):

```text
frame 0:  TL(160,90)=00 00 FF FF  TR(480,90)=00 FF 00 FF
          BL(160,270)=FF 00 00 FF BR(480,270)=FF FF FF FF
          bar x=0..8 at (4,90)=00 FF FF FF
frame 5:  same quadrants, bar x=20..28 at (24,90)=00 FF FF FF
frame 89: same quadrants, bar x=356..364 at (360,90)=00 FF FF FF
pixel verification: 90 / 90 frames clean (0 mismatched bytes total)
```

The verifier compares **every byte of every pixel** against the analytic
pattern, not just the samples. RGBA8 and RGBA16F produce the matching channel
order / half bits (`3C00` = 1.0, `0000` = 0.0):

```text
RGBA16F frame 0:
  TL = 3C00 0000 0000 3C00   TR = 0000 3C00 0000 3C00
  BL = 0000 0000 3C00 3C00   BR = 3C00 3C00 3C00 3C00
  bar = 3C00 3C00 0000 3C00
pixel verification: 30 / 30 frames clean
```

Evidence images are written as PPM next to the logs:
`evidence/readback_bgra8_frame000.ppm`, `..._frame005.ppm`, `..._frame089.ppm`,
plus the RGBA8/RGBA16F variants. Full logs are in `evidence/`.

## Validation evidence

With `wgpu::InstanceFlags::debugging()` (D3D12 debug layer) and an idle
`copy_texture_to_buffer` after the last frame:

```text
D3D12 debug layer: available
pixel verification: 90 / 90 frames clean (0 mismatched bytes total)
D3D12 validation: 0 errors, 0 warnings (0 messages during the run)
wgpu copy_texture_to_buffer after GPU idle: submitted
```

The `copy_texture_to_buffer` test matters for `ferrous-render`: the compositor
reads its canvas back with wgpu for the encoder/readback path. wgpu's tracker
still thinks the shared texture is `COLOR_TARGET`; the actual resource has
decayed to `COMMON`. The barrier wgpu emits (`COLOR_TARGET -> COPY_SOURCE`) is
accepted with 0 validation errors on the simultaneous-access resource. See
`evidence/bgra8_gpu_copy.txt`.

## Cost and the 3-buffer ring

500-frame runs, no validation, no readback (production submit path):

| Size | record+encode avg / p95 | `queue.submit` avg / p95 | total avg / p95 |
|---|---|---|---|
| 640x360 | 32.3 / 35.7 µs | 38.7 / 45.3 µs | **71.2 / 85.2 µs** |
| 1920x1080 | 28.9 / 29.9 µs | 31.8 / 34.0 µs | **60.9 / 62.2 µs** |

The CPU cost is essentially independent of texture size: command recording and
submission are constant; the GPU does the fill. (The `max` column in the logs
is 1.3–1.7 ms and is the first-frame pipeline/warm-up outlier; p95 is the
representative number.)

With validation on and the test-only D3D11 readback, 640x360 is ~0.5–0.7 ms
per frame (encode ~0.10–0.14 ms, submit ~0.12–0.14 ms, readback ~0.31–0.40 ms,
depending on the run). Readback at 1080p is ~1.7 ms, still far below a 16.6 ms
frame.

**A 3-buffer ring is advisable.** A single texture serialises the producer and
Qt's render thread: the producer cannot render frame N+1 until Qt has finished
sampling frame N, and a slow/missed Qt frame stalls the engine. The measured
cost of an extra buffer is tiny (0.9 MB at 640x360, 8.3 MB at 1080p), and a
3-deep ring absorbs one late frame plus jitter while keeping latency low. Use
one shared fence and keep a `last_free_value` per buffer (or values
`generation * 3 + slot`); stage `add_wait_fence(last_free[slot])` before
reusing a slot, and have Qt signal the same fence after it has submitted its
sampling commands (the `qt-texture-spike` finding applies: release from
`afterFrameEnd`, not `afterRendering`, otherwise the producer can overwrite the
texture before Qt's GPU commands sample it).

## The API `ferrous-render` should adopt

`src/shared.rs` is the production candidate. The essential API:

```rust
pub struct SharedCanvas {
    pub texture: wgpu::Texture,          // clone into GpuCompositor::target
    pub view: wgpu::TextureView,
    pub size: (u32, u32),
    pub format: Format,                  // Bgra8, Rgba8, Rgba16F
    pub handle: HANDLE,                  // NT texture handle (keep open)
    pub luid: LUID,                      // consumer must use this adapter
    pub fence: ID3D12Fence,              // shared producer fence
    pub fence_handle: HANDLE,            // NT fence handle
    pub resource: ID3D12Resource,        // wgpu wrapper does not own it
}

impl SharedCanvas {
    pub fn new(
        device: &wgpu::Device,
        size: (u32, u32),
        format: Format,
        simultaneous: bool,              // true in production
        initial_state: InitialState,     // Uninitialized
    ) -> anyhow::Result<Self>;

    /// Stage a signal after the next queue.submit.
    pub fn stage_signal(&self, queue: &wgpu::Queue, value: u64) -> anyhow::Result<()>;

    /// Stage a wait before the next queue.submit (buffer reuse).
    pub fn stage_wait(&self, queue: &wgpu::Queue, value: u64) -> anyhow::Result<()>;
}
```

Concrete integration in `crates/ferrous-render/src/gpu.rs`:

```rust
// Before (gpu.rs:996):
let target = device.create_texture(&wgpu::TextureDescriptor {
    label: Some("canvas"),
    /* ... RENDER_ATTACHMENT | COPY_SRC | TEXTURE_BINDING, Bgra8Unorm ... */
});

// After:
let canvas = SharedCanvas::new(
    &device,
    (width, height),
    Format::Bgra8,
    true,
    InitialState::Uninitialized,
)?;
let target = canvas.texture.clone();
let target_view = canvas.view.clone();
// Keep `canvas` in GpuCompositor (or in a new SharedPreview) so the
// resource, handles and fence stay alive.
```

Everything else in `GpuCompositor` keeps working: the render pass uses the same
view, and `copy_texture_to_buffer` / `Nv12Pass` / `PreviewPass` use
`&self.target`. The texture already has `COPY_SRC` in its usage.

Published object for the Qt bridge (suggested, mirrors `ferrous_core::SharedFrame`):

```rust
pub struct SharedPreview {
    pub generation: u64,      // changes on resize/format switch
    pub width: u32,
    pub height: u32,
    pub format: PreviewFormat, // Bgra8 | Rgba16F (Qt already imports both)
    pub handle: usize,         // NT texture handle
    pub fence_handle: usize,   // NT fence handle
    pub luid: i64,             // consumer checks its adapter
    pub signal_value: u64,     // wait for this before sampling
    pub free_value: u64,       // signal this when sampling has been submitted
}
```

Ring shape: `Vec<SharedCanvas>` of 3; each canvas has its own fence (or one
fence with per-slot monotonic values). The engine publishes the slot it just
submitted; Qt waits, imports/samples, signals `free_value` from `afterFrameEnd`;
the engine's next render into that slot stages a wait.

## Remaining steps to integrate with Qt

The Qt side is already proven in `../qt-texture-spike/` for a D3D11 producer
with a keyed mutex. The changes for the wgpu producer are:

1. **Publish the NT handles + LUID + fence value to Qt.** The existing spike
   passes a handle; add `fence_handle`, `luid`, `signal_value`, `free_value`,
   and a generation counter. Keep the engine's handles open for the lifetime of
   the slot.
2. **Qt opens the handle with `OpenSharedResource1` as today.** Replace the
   keyed-mutex acquire/release with `ID3D11DeviceContext4::Wait`/`Signal` on the
   shared fence. `QRhiTexture::createFrom({native, 0})` with `BGRA8` (and
   `RGBA16F`) is unchanged.
3. **Release from `afterFrameEnd`.** The spike already found that
   `afterRendering` is too early: it fires before submission and lets the
   producer overwrite a texture Qt is about to sample.
4. **Drive the render loop** with `window()->update()` at the producer cadence,
   as the spike does; otherwise Qt Quick can idle at ~3 fps.
5. **Check adapter LUIDs.** wgpu and Qt must be on the same GPU. If they differ,
   `OpenSharedResource1` fails; fall back to device selection by LUID or to
   D3D11On12 (see below). Log both LUIDs.
6. **Resize/format switch**: create a new `SharedCanvas` and publish a new
   generation. Revive the spike's retired-list strategy: an old resource must
   outlive Qt's in-flight frame.
7. **Test the 3-buffer ring** under a slow consumer (e.g. force Qt to miss a
   frame) and verify the producer never blocks on `Map`/Wait and never writes a
   slot Qt is sampling.

## If the approach had failed

It did not fail here. Two fallbacks remain relevant if a target machine
misbehaves:

* **D3D11On12**: create the D3D11 device on wgpu's D3D12 device and wrap the
  D3D12 resource as a D3D11 resource (`ID3D11On12Device::CreateWrappedResource`).
  This avoids `OpenSharedResource1`/LUID constraints but adds a copy or a
  wrapped-resource lifetime; it is the usual fallback when the producer and
  consumer must stay on one device.
* **Qt D3D12 RHI**: switch the Qt window to `QSG_RHI_BACKEND=d3d12` and share
  D3D12→D3D12 directly. That removes D3D11 from the path but changes the Qt
  spike's evidence and the `QRhiTexture::createFrom` format handling.

The failure observed here was not the shared texture itself but the missing
first state transition: without `ALLOW_SIMULTANEOUS_ACCESS` and without a
barrier, D3D12 validation error 538 appears. That is fixed by either the
resource flag (recommended) or an explicit `COMMON -> RENDER_TARGET` transition
(the `UNINITIALIZED` initial state does exactly that).

## Build and run

```powershell
cd "D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-wgpu-share-spike"
cargo run --release
```

Default: BGRA8 640x360, 90 frames, D3D11 readback + pixel verification, D3D12
validation on. Exit code 0 means every frame matched and the debug layer had no
errors.

Useful runs:

```powershell
# RGBA16F (Qt already imports this format)
cargo run --release -- --format rgba16f --frames 30

# RGBA8
cargo run --release -- --format rgba8 --frames 10

# 1080p
cargo run --release -- --size 1920x1080 --frames 10

# Production submit cost (no D3D11 device, no validation)
cargo run --release -- --frames 500 --no-readback --no-validation
cargo run --release -- --frames 500 --size 1920x1080 --no-readback --no-validation

# Exercise the compositor readback transition after the GPU idles
cargo run --release -- --frames 3 --gpu-copy

# Reproduce the advisory failure: no simultaneous-access resource flag,
# no first barrier. Prints D3D12 validation error 538.
cargo run --release -- --frames 3 --no-simultaneous --initial color-target
```

`--initial color-target` skips the first barrier and relies on implicit
promotion (PASS, 0 validation errors with the resource flag).
`--initial uninitialized` is the default.

The PPM evidence is written to `--out` (default `.`) and can be viewed in any
image viewer or converted with ImageMagick.

## Files

| File | Purpose |
|---|---|
| `src/shared.rs` | `SharedCanvas`: create/export/wrap the shared texture, stage fence ops |
| `src/readback.rs` | Second D3D11 device, `OpenSharedResource1`, staging copy, Map |
| `src/debug.rs` | Drain `ID3D12InfoQueue` messages for validation evidence |
| `src/main.rs` | CLI, wgpu adapter/device, pattern shader, verifier, timings |
| `evidence/` | Captured logs and PPM frames for every configuration |
| `Cargo.toml` | Standalone crate (`[workspace]` so it does not join the repo) |

## Process hygiene

Only `qt-wgpu-share-spike/` was created. It is a standalone crate with its own
`Cargo.lock` and `target/`; the workspace `Cargo.toml` and every existing crate,
app, doc, dist, release directory and other spike are untouched. Nothing was
committed. No spike process is left running.
