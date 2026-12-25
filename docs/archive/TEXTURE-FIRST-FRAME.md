# A texture-first program frame

> **Ported from `main` (`660da1a`), 2026-12-09.** Still a design: this tree's `VideoFrame`
> (`crates/ferrous-core/src/frame.rs`) has `data`/`nv12`/`gpu`/`src_nv12` and no texture payload, so
> §1's model and §5's staging are unchanged. Two of its goals were reached by other routes: §4's
> "one NV12 conversion, several encoders" is B1 (one ring per encoder group, every session reads it
> through NT handles), and the preview/multiview costs of §3.1/§3.4 are lower than described here
> (shared preview ring, GPU multiview sheet). The forced readbacks that remain - transitions,
> source projector, nested scenes, virtual camera, FFmpeg outputs - are the ones `AUDIT-CPU.md` and
> `AUDIT-GPU-PASSES.md` measure. Those two are authoritative for consumer costs today; this document
> stays authoritative for the frame representation itself.

**Status:** design proposal, not implemented. Companion to [OBS-RENDERING.md](OBS-RENDERING.md)
(§2, §4, §9, §10 P0-1) and [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md).

**Scope:** the change that makes the picture an OBS-style GPU texture with optional CPU and NV12
views, instead of a CPU BGRA `VideoFrame` that every consumer asks to be read back. It is the largest
single change in the OBS comparison and the one that unlocks several of the P0/P1 items in
OBS-RENDERING.md §10 (preview, vcam, projectors, multiview, transitions, nested scenes).

Line references are to the `perf/obs-render` tree at the time of writing; treat them as anchors, not
contracts.

**What this document is not:** a plan to remove FFmpeg subprocess outputs, change the Link wire
format, or replace the CPU compositor. All three stay (see §6).

---

## 1. The current model

### 1.1 `VideoFrame` today

`crates/ferrous-core/src/frame.rs` defines one struct with four mutually exclusive-ish payloads. The
struct is cloned everywhere; the payloads are `Arc`s, so a clone is a pointer copy.

| Field | Meaning | Invariant |
|---|---|---|
| `data: Arc<Vec<u8>>` | tightly packed BGRA8, `w*h*4` | empty (`len() == 0`) for GPU-only frames |
| `nv12: Option<Arc<Vec<u8>>>` | the same picture as BT.709 limited-range NV12, already converted by the GPU compositor | `nv12_jfif` says whether it is JFIF/BT.601 instead |
| `nv12_jfif: bool` | the NV12 above is JPEG's YCbCr | video encoders must not consume it |
| `gpu: Option<Arc<SharedFrame>>` | a shared D3D11 texture (WGC / Link GPU receive): `id`, `seq`, NT `handle`, adapter `luid`, a `guard` that keeps the ring slot alive, optional `SharedFence` | only the GPU compositor can draw it |
| `src_nv12: Option<Arc<Vec<u8>>>` | the picture exists *only* as NV12 planes (hardware decode) | GPU compositor uploads and converts it; `to_bgra()` converts on the CPU for everyone else |

`is_gpu_only()` is `gpu.is_some() || src_nv12.is_some()`. `identity()` is `src_nv12` or `data`; the
memo and the "has this frame changed?" checks (`same_buffer`) compare `Arc::ptr_eq` on it.
`FramePool` (`frame.rs:175`) recycles `Vec<u8>` buffers, capped at 6 frames / 64 MB.

The key structural fact: **a frame that only exists on the GPU cannot be a frame.** A GPU-only frame
carries no pixels, and every consumer that is not the GPU compositor has to ask for a new frame
(`to_bgra()`), which allocates and converts.

### 1.2 Who creates each variant

| Producer | Variant | Where |
|---|---|---|
| WGC shared-texture ring | `gpu` (BGRA, D3D11 NT handle) | `ferrous-capture/src/wgc.rs`, `ferrous-link/src/gpu_ring.rs:198` (same ring shape for Link capture) |
| Media Foundation webcam/capture card | `src_nv12` (hardware decode) or BGRA | `ferrous-capture/src/mfcam.rs:99-121`, `mfmedia.rs:397` |
| FFmpeg/`ffsource` decode | BGRA | `ferrous-capture/src/ffsource.rs:527` |
| Browser (PNG/WebP screencast) | BGRA | `ferrous-capture/src/browser.rs:99` |
| Image / colour / text / test pattern | BGRA | `ferrous-capture/src/basic.rs`, `text.rs` |
| Link receiver (hardware codec) | `src_nv12` | `ferrous-link/src/receiver.rs:572`, `native.rs:158` |
| Link receiver (GPU frames enabled) | `gpu` | `ferrous-link/src/receiver.rs`, `gpu_ring.rs` |
| GPU compositor output | BGRA, and optionally `nv12` | `ferrous-render/src/gpu.rs:2293` (`collect`), `2350-2387` |
| CPU compositor output | BGRA | `ferrous-render/src/lib.rs:900` |
| Transitions | BGRA (new buffer from `frame_into`) | `ferrous-render/src/transitions.rs:110` |
| Nested scene result | BGRA from a private `Compositor` | `ferrous-render/src/lib.rs:617-640` |

### 1.3 Who reads what, and every forced readback

"Readback" here means `copy_texture_to_buffer` + map + row copy in `GpuCompositor::record`/`collect`
(`gpu.rs:2096-2120`, `2293-2425`), or `VideoFrame::to_bgra()` on a `src_nv12` frame.

| Consumer | Needs | Readback today | Notes |
|---|---|---|---|
| **UI preview (window on compositor's device)** | a texture the window can sample | **none** | `PreviewPass` draws a preview-sized RGBA copy into a texture; `Renderer::window_preview()` hands egui that texture (`lib.rs:441`, `gpu.rs:2487`) |
| **UI preview (separate device)** | RGBA at ≤ preview width | preview-sized only | `set_preview_width` + `PreviewPass` + map (`gpu.rs:2145-2172`, `2339`) — *not* full BGRA |
| **UI preview (CPU compositor)** | RGBA at preview width | CPU canvas is already BGRA | `preview_rgba` on the preview worker (`engine:2011`) |
| **Virtual camera** | 1920×1080 NV12 bytes in named shared memory | **full BGRA (8 MB/frame at 1080p) + CPU BGRA→NV12** | `vcam_worker` (`engine:1837`) converts `frame.data`; the camera is a separate process reading `ferrous-vcam` shared memory (`ferrous-vcam/src/lib.rs`) |
| **Program/source projector** | RGBA at viewport size | **full canvas compose + BGRA→RGBA per pixel** every 33 ms | `engine:3107-3193`; only when `source_watch` is set, but then it composes the whole item at canvas size |
| **Multiview** | one 360-wide thumb per scene | **full canvas compose on the render thread + CPU downscale** every 100 ms | `engine:3072-3105` |
| **Transitions** | blended picture | **CPU full-frame blend of two BGRA frames**, and if an encoder is active a **re-compose of the blend** so the encoder sees it | `ferrous-render/src/transitions.rs`, `engine:2625-2745` |
| **Nested scenes** | child picture as a layer | **CPU compose into a BGRA canvas + re-upload as a layer texture** | `compose_nested` → `compose_transparent_at` (`lib.rs:617`, always `Compositor`) |
| **FFmpeg outputs (record/stream/replay/extras)** | bytes in a pipe | **full BGRA readback**, then CPU conversion; NV12 readback at canvas size when `gpu_nv12_applies` | `ferrous-output/src/lib.rs:693-773`; `needs_bgra()` at `935` |
| **In-process NVENC** | a GPU texture | **none for colour**, but one BGRA `copy_texture_to_texture` per encoder + a per-encoder D3D11 video-processor BGRA→NV12 pass | `gpu.rs:549-588` (`feed_encoders`), `ferrous-nvenc/src/encoder.rs:184-206` |
| **Link (Hardware, in-process encoder)** | encoder packets | none for frames | sender is fed compressed MPEG-TS (`sender.rs:957`; `push_frame` returns early when `external` is set) |
| **Link (Hardware via FFmpeg)** | NV12 bytes at link size | readback (or the GPU's `nv12` if the size matches) | `sender.rs:831-875` |
| **Link (JPEG)** | BGRA, or JFIF NV12 at link size | BGRA readback, **unless** the GPU made JFIF NV12 at exactly that size | `sender.rs:557-569` |
| **Link (Lossless)** | BGRA | readback | `sender.rs:670-711` |

The engine already computes a per-frame "what does the program picture have to come back as" decision
(`engine:2441-2537`): `outputs_nv12`, `outputs_bgra`, `links_nv12`, `jpeg_yuv_links`, `links_bgra`,
`set_nv12`, `set_nv12_jfif`, `set_preview_width`, `set_bgra`. That logic is the seed of the new view
policy: what is missing is not the policy, it is that the *frame* cannot express "use me on the GPU"
— only "I have bytes" or "I have an opaque capture handle".

### 1.4 Where the shape of the struct forces work

1. `GpuCompositor::record` decides readbacks from `self.want_bgra`/`want_nv12`, not from the frame.
   There is one canvas texture (`self.target`) and two readback slots (`slots`).
2. `compose_auxiliary` (multiview, projectors, studio, Link scenes) records into **the same
   `self.target`** as the program picture, only using the other readback slot. It gets away with it
   because everything is read back synchronously. A texture-valued program frame would be overwritten
   by the next auxiliary composition. This must be fixed before textures become frames.
3. The memo (`lib.rs:740`) stores `VideoFrame` clones. With BGRA that pins a byte buffer — cheap and
   bounded by `FramePool`. With textures it would pin a canvas texture; the pool accounting has to
   learn about that.
4. `compose_transparent_at` builds a brand-new CPU `Compositor` per call. Nested scenes cannot reach
   the GPU without a new path.

---

## 2. The proposed representation

### 2.1 One picture, several views

The end state is a frame whose *identity is a picture*, and whose pixels are a lazily materialised
view of it:

```rust
// ferrous-core/src/frame.rs (sketch, not final names)
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    /// The picture itself. Exactly one of these is the source of truth; the others are views.
    source: Picture,
}

enum Picture {
    /// CPU BGRA bytes (sources, CPU compositor, transitions still on the CPU).
    Bgra(Arc<Vec<u8>>),
    /// CPU NV12 planes only (hardware decode).
    Nv12 { planes: Arc<Vec<u8>>, jfif: bool },
    /// A texture someone else owns, imported through an NT handle (capture, Link receive).
    Shared(Arc<SharedFrame>),
    /// A texture the GPU compositor owns: the program picture, a nested result, a transition result.
    Owned(Arc<dyn TextureFrame>),
}

impl VideoFrame {
    pub fn identity(&self) -> FrameId;   // replaces `&Arc<Vec<u8>>` ptr identity
    pub fn bgra(&self) -> Option<&[u8]>; // Some only for Bgra
    pub fn nv12(&self) -> Option<Nv12View<'_>>;
    pub fn texture(&self) -> Option<&dyn TextureFrame>;
}
```

`TextureFrame` is an object-safe handle implemented by `ferrous-render` (core must not depend on wgpu):

```rust
pub trait TextureFrame: Send + Sync {
    fn id(&self) -> FrameId;          // stable while the texture lives, e.g. (pool slot, seq)
    /// The frame's identity token. Clone it into the memo so the slot can't be recycled
    /// while the memo still believes it holds this picture.
    fn retain(&self) -> Arc<dyn Any + Send + Sync>;
    fn size(&self) -> (u32, u32);
    fn format(&self) -> TextureFormat; // Bgra8 today; Nv12 plane pair later
    fn host(&self) -> TextureHostId;   // which compositor/device can read it back
}
```

`FrameId` is `Arc<IdentityToken>` where `IdentityToken` is a zero-sized token whose address is unique
for the lifetime of the picture. That preserves the memo's `Arc::ptr_eq` test exactly, without
exposing a pointer to a recycled canvas slot.

Views are **materialised by the owning compositor**, not by the frame:

```rust
pub enum View { Bgra, Nv12 { jfif: bool }, Rgba }  // Rgba for the UI/egui
impl Renderer {
    /// Blocks only until the GPU has finished the picture; no readback for a texture the
    /// compositor itself owns and has already submitted.
    pub fn view(&mut self, frame: &VideoFrame, want: View) -> Option<VideoFrame>;
}
```

Everything on the render thread calls `view()`; nothing else does. `VideoFrame::to_bgra()` stays for
the CPU compositor and for tests, and is documented as "CPU-only, never call on a texture frame".

### 2.2 Why additive first, enum later

~390 call sites touch `VideoFrame`, many through public fields (`transitions.rs:98`, `gpu.rs:2353`,
`engine:2585`). A big-bang enum rewrite is not shippable in one stage.

The migration therefore *adds* a texture payload to the existing struct first:

```rust
pub struct VideoFrame {
    pub width: u32, pub height: u32,
    pub data: Arc<Vec<u8>>,            // unchanged
    pub nv12: Option<Arc<Vec<u8>>>,    // unchanged
    pub nv12_jfif: bool,               // unchanged
    pub gpu: Option<Arc<SharedFrame>>, // unchanged (imported textures)
    pub src_nv12: Option<Arc<Vec<u8>>>,// unchanged
    pub tex: Option<Arc<dyn TextureFrame>>, // NEW: compositor-owned picture
}
```

`is_gpu_only()` becomes `tex.is_some() || gpu.is_some() || src_nv12.is_some()`. `identity()` becomes
`tex.map(id).or(src_nv12).or(data)` — implemented via an `Identity` enum so `Arc::ptr_eq`/equality
works for all cases. Existing CPU-only code paths keep compiling and behave exactly as today; the
`tex` field is invisible to them until they opt in.

The enum in §2.1 is the *end state*: once every consumer reads views, the public fields can be merged
into `Picture` and the constructors can be made private. That is a cleanup, not a migration step.

### 2.3 Ownership and lifetime

Three pools, all modelled on the ones already in the tree:

1. **Canvas ring** (new, `GpuCompositor`). 3–4 `Bgra8Unorm` textures at canvas size. A composition
   takes a free one (strong count of its handle == 1, or its last submission completed), draws into
   it, wraps it in a `VideoFrame`. A frame dropped by every consumer returns the slot. This mirrors
   `ferrous-link/src/gpu_ring.rs` and `FramePool`.
   *Why a ring and not one texture:* (a) pipelined readback keeps a frame in flight; (b) auxiliary
   compositions (multiview/projector/studio/Link scene) must not overwrite the program texture;
   (c) the memo legitimately pins the last static picture. Three is the minimum; four gives slack.
   The exact count is a stage-1 measurement, not a guess to lock in now.
2. **NV12 pool per output geometry** (new). Keyed by `(width, height, jfif)`, ring of 3–5. This is
   the "one conversion for all encoders" pool (§4). Its plane textures are the ones encoders read.
3. **`FramePool`** stays for the CPU compositor and for readback buffers; the byte cap already
   handles 4K.

The compositor must know when a slot is safe to reuse. Two conditions:
`Arc::strong_count(handle) == 1` (no frame holds it) **and** the queue submission that wrote it has
completed (`device.poll` on the stored `SubmissionIndex`, the same mechanism as `Slot::sub`,
`gpu.rs:2458`). The second is required because dropping the last `Arc` does not imply the GPU has
finished; today `collect` waits, so this is new only once a picture can skip readback.

A `TextureFrame` therefore owns: the `wgpu::Texture`, the `Arc` identity token, and the tail of state
needed to read it back (its slot index + generation). It does **not** own the compositor. A frame
cannot outlive its compositor; the engine's renderer lives for the session, and `Drop` of the
compositor drops the ring, which drops textures even if frames linger (wgpu is refcounted).

### 2.4 Cross-device import (WGC D3D11 → compositor D3D12)

The existing path is already the right one and is reused unchanged for BGRA:

- producer: D3D11 texture with `MISC_SHARED | MISC_SHARED_NTHANDLE`, `CreateSharedHandle`;
- consumer: `ID3D12Device::OpenSharedHandle`, `wgpu::hal::dx12::Device::texture_from_raw`
  (`gpu.rs:1296-1352`), plus the shared fence wait (`gpu.rs:1357-1398`);
- guard: the producer's ring slot stays alive while any frame holds it.

Two generalisations are needed:

1. **Format.** `SharedFrame` grows a `format: SharedFormat { Bgra8, Nv12 }` and (for NV12) a stride.
   WGC is BGRA today; a decoded-media producer may want to share NV12 planes later. Open the matching
   wgpu format; for NV12 either two plane textures at the source or a copy into a plane pair (see
   §4.4).
2. **Identity.** `accepts_shared` keys by `shared.id`; the ring id is per-slot, `seq` distinguishes
   contents. Today `identity()` for a GPU-only frame is its empty `data` `Arc`, created once by
   `from_gpu` (`frame.rs:82-92`). Clones share it, so it is stable for one published picture and
   different for the next — which happens to work, but it encodes nothing about the texture's
   `(id, seq)`: a producer that clones a frame and republishes the same `SharedFrame` after
   rewriting the ring slot would make two different pictures share one identity. Make shared frames
   carry an identity token created at publish time from `(id, seq)`, and do the same for canvas
   ring slots in `FrameId`. This is a latent bug worth checking in stage 1.

Same-adapter is required (LUIDS compared, `gpu.rs:1309`). Cross-adapter capture is not added: the
engine already falls back to the CPU frame when `accepts_gpu_frame` says no (`engine:3843`, `4031`).

### 2.5 Readback-on-demand policy

The engine already decides, per frame, which pixel formats the program must produce. The new policy
keeps that decision but attaches it to *views*:

```rust
struct ViewRequest {
    bgra: bool,                 // a CPU consumer will look at pixels this frame
    nv12: bool,                 // a video encoder/FFmpeg output wants canvas-size NV12
    nv12_jfif: bool,            // a JPEG Link wants JFIF YCbCr at canvas size
    preview: Option<u32>,       // draw the preview copy at this width
}
```

Rules:

- The **texture is always produced**. It is the frame.
- `bgra` requests a readback into the frame's `data` (same buffers, same `FramePool`) **only** when a
  CPU consumer exists this frame. When false, `data` stays empty — exactly today's
  `set_bgra(false)` behaviour, which already works.
- `nv12` requests the compositor's NV12 conversion for the canvas geometry; it is also exposed as a
  `VideoFrame.nv12` view for FFmpeg outputs and vcam.
- `preview` draws the preview copy, but only the preview-sized buffer is read back, and only when the
  compositor is not on the window's device.
- **Never read back per consumer.** One readback per view kind per frame, cached on the frame
  (`nv12`/`data` fields are the cache). This is already true; the design must not regress it.

The policy is computed once per canvas (program and vertical) in the render loop, from the consumers
that exist (`engine:2441-2537`, `2756-2775`). That code becomes `ViewRequest` construction and should
stay boring.

### 2.6 How a CPU-only source still uploads once

No change: `GpuCompositor::texture_for` keys a `CachedTexture` by `Arc::as_ptr(frame.data)`, stores
the `Arc` inside the cache entry (so the address cannot be reused while cached), and uploads only on
a miss (`gpu.rs:1417-1528`). A static image/text uses the same buffer every tick → one upload for the
session. A moving webcam allocates a new buffer per frame → one upload per frame, which is correct.

The test pattern is already cached by a `PatternKey` (size + sweep position), so it does not
re-upload every frame (`basic.rs:46-147`, test `the_pattern_frame_is_reused_until_its_key_changes`).
That audit item is closed; this design does not need to touch it.

When such a source is a layer, the composition result is a *canvas texture*, so the source's bytes
are uploaded once and then never touched again by preview/vcam/encoders/transitions. That is the
whole point.

---

## 3. Consumer by consumer

Legend: **zero-copy** = no CPU touching the picture; **bytes** = a CPU copy is unavoidable in this
design.

### 3.1 Preview

Today: two paths. On the compositor's device, `PreviewPass` draws a preview-sized RGBA copy of the
canvas into a texture the window samples — already zero-copy. On a separate device it reads that
preview-sized buffer back (a quarter of the bytes or less) and uploads it through egui.

With textures: unchanged in behaviour, but it must draw from `frame.texture()` instead of from
`self.target`, so a memoised static frame's texture can be re-blitted without recomposing. The
preview must *not* force BGRA. **Zero-copy** when the window shares the device; otherwise only a small
readback. This is already largely done; the texture frame makes it work for a program frame that has
no bytes at all.

Also fix: `preview_inputs`/`preview_drawn` state is per-compositor; with textures, multiple previews
(program, vertical, studio) each need to know which texture they last drew, which is the same
`Inputs`-style comparison keyed on `FrameId`.

### 3.2 Virtual camera

Today: the engine sends the program `VideoFrame` to `vcam_worker` at 30 fps; the worker converts BGRA
to 1920×1080 NV12 on the CPU and writes it into named shared memory (`engine:1837-1881`). The program
BGRA readback is requested only near the camera's deadline (`vcam_wants_bgra`, `engine:1897`), which
is already good.

With textures: **bytes are still required**, because `ferrous-vcam-source` is a Media Foundation
source that runs in the Frame Server service and reads NV12 from a shared-memory region. Making that
GPU-resident means teaching the source DXGI/MF GPU samples and sharing an NT handle with a service —
a separate project, explicitly out of scope here.

The win is the *size and cost of the bytes*:

- if the program is 1920×1080, reuse the compositor's canvas-size NV12 view: 3.1 MB instead of 8.3 MB
  and **no CPU colour conversion** (the compositor already has the conversion for encoders);
- otherwise one GPU conversion at 1920×1080 (a geometry the compositor's NV12 pool can hold) and a
  readback of that; still one quarter of the BGRA traffic and no CPU conversion.

The "same buffer → republish the same NV12" logic (`same_buffer`, `engine:1885`) must key on the
NV12 view's identity, not `frame.data`.

### 3.3 Program projector / source projector

Today: only while `source_watch` is set, the engine composes the single item at canvas size into a
BGRA canvas, then converts BGRA→RGBA row by row on the render thread every 33 ms
(`engine:3107-3193`). This is the worst offender per unit of visible area: a full canvas compose plus
a full CPU conversion to show one source in a window.

With textures: the projector is a viewport blit, exactly OBS's display path. Compose the item into a
viewport-sized texture (or, for a static item, reuse its source texture directly) and publish it to
the window as a texture. **Zero-copy** on the window device; otherwise read back at viewport size
(tens of KB), never at canvas size. Requires the window to sample a compositor texture (already
proven by `window_preview`) and to re-register when the texture generation changes.

### 3.4 Multiview

Today: every 100 ms, one scene is composed at full canvas and `preview_rgba(&f, 360)` downscales it on
the **render thread** (`engine:3072-3105`).

With textures: compose each scene directly at ~360 px wide (a bounded nested composition already
exists, `plan_nested`), read back only that thumbnail, or publish a texture per cell. The compose cost
drops by the area ratio (1080p → 360p is ~9×) and the CPU downscale disappears. **Smallest readback,
or zero-copy**, depending on the UI path.

This is a good early win because it is independent of the encoder work.

### 3.5 Transitions

Today: two full BGRA frames are blended on the CPU into a scratch buffer (`transitions.rs:110-126`),
and if a GPU encoder is active the engine recomposes the blend so the encoder sees it
(`engine:2737-2745`). During a transition the program BGRA readback is forced
(`engine:2535: transition.is_some()`), because the CPU needs both pictures.

With textures: a two-texture shader pass. `Fade`, `FadeToColor`, `Slide`, `Swipe`/wipe (with the luma
map as a texture or a buffer) write into a third canvas texture which is the frame — encoders consume
it directly, no recompose, no upload. `Stinger` and `Matte` are compositions/mixes in their own right
and should **stay on the CPU in the first GPU transition stage**; they can either keep forcing a
readback or be converted in a later stage. Do not pretend all transition kinds are the same amount of
work: the wipe's luma map and matte's per-pixel mix are the hard ones.

Quality gate: the GPU blend must be compared against the CPU blend with PSNR/SSIM, not byte equality
(GPU lerp in f32 vs `lerp_u8`'s Q8 round will differ by ±1). Existing precedent: the NV12 shader vs
CPU converter test tolerates a max difference of 3 (`ferrous-output/src/convert.rs:362-405`).

### 3.6 Nested scenes

Today: `compose_nested` (depth > 0) always goes through `compose_transparent_at`, which builds a CPU
`Compositor` (`lib.rs:617-640`). Single-item and bounded cases avoid some of the cost
(`plan_nested`), but the child is still BGRA and the parent re-uploads it as a layer.

With textures: render the child into a private texture at the bounded size, and let the parent sample
it as an ordinary layer. The design note at `lib.rs:609-616` already sketches exactly this and lists
the blockers: a private-texture frame variant, drawing that texture as a layer, and lifetime in the
memo under pipelined/auxiliary composition. All three are addressed by §2; the remaining hard part is
**alpha semantics**: the GPU canvas uses `SrcAlpha`/`OneMinusSrcAlpha` and an additive alpha channel
(`gpu.rs:205-234`), while the CPU compositor's transparent canvas uses its own convention. Get this
wrong and nested PiP edges darken. This is the highest-risk item and should be last.

### 3.7 FFmpeg subprocess outputs (process boundary)

**Bytes are unavoidable.** FFmpeg reads a pipe. The only questions are how many bytes and how much
CPU work before the write.

Improvements in this design, in order of value:

1. **One conversion per output geometry, shared by all outputs with that geometry** (§4). Today each
   `Output` owns a `Converter` and converts independently (`output/lib.rs:665-672`, `693-773`), even
   when three outputs are 1080p60.
2. **Prefer the compositor's NV12 view** whenever the output geometry equals the canvas geometry
   (`Converter::ready_made`, `convert.rs:129-137`) — 1.5 bytes/px instead of 4, and no CPU
   conversion. This already exists; texture frames make it the common case because the program no
   longer needs BGRA for anything else.
3. **Never read back BGRA for an output that only needs NV12.** Already expressible with
   `needs_bgra()` (`output/lib.rs:935`); audit the remaining callers of `push_frame` to ensure they
   pass a frame that actually has `nv12` when `needs_bgra()` is false.
4. A different output size still needs a scale+convert. That can move to the GPU (§4) and then be
   read back as NV12 at the output size: 1.5 bytes/px instead of 4 plus a CPU scaler. This is
   OBS-RENDERING.md §10 P1-10 and is natural once the NV12 pool is keyed by geometry.

What does **not** change: the pipe, the `es_mux`/`PacketSink` path, `MAX_OWED_FRAMES`, the output
thread. The process boundary is the reason in-process NVENC exists; the design must not blur that.

### 3.8 In-process NVENC

Today: the compositor copies the BGRA canvas into each encoder's own shared slot
(`feed_encoders`, `gpu.rs:549-588`), then the encoder thread's D3D11 video processor converts
BGRA→NV12 at the *encoder's* output size, per encoder (`nvenc/encoder.rs:184-206`, `809-846`).
Colour conversion and scaling are repeated for every encoder; the copy is not.

With textures: replace the per-encoder conversion with the shared NV12 pool (§4) and keep exactly one
per-encoder copy into its registered NV12 surface. `Config.input` must stop being required to equal
the canvas size (`gpu.rs:383-386`) and become the output geometry. Encoders with the same geometry
share the conversion; encoders with different geometries each get their own conversion, not their own
colour pass per frame per encoder. The copy remains because NVENC registers the surface it encodes
from and a registered resource belongs to one session — OBS has the same per-encoder GPU copy
(OBS-RENDERING.md §4.5).

### 3.9 Link

No wire-format change (see §6).

- **Hardware Link with the in-process encoder:** already zero-copy on the frame side; the encoder
  output is compressed bytes. It inherits the §3.8 improvement but needs no frame change.
- **Hardware Link through FFmpeg:** needs NV12 bytes at the Link size; read back from the shared NV12
  pool (1.5 bytes/px) instead of BGRA + CPU convert (`sender.rs:831-875`).
- **JPEG Link:** the fast path is JFIF NV12 at exactly the Link size, which the GPU can make
  (`set_nv12_jfif`, `sender.rs:557-569`). Keep it; when the size differs, the honest options are a
  GPU JFIF conversion at the Link size (new geometry) or BGRA. Do not claim zero-copy for arbitrary
  Link sizes.
- **Lossless Link:** CPU encoder, so BGRA bytes are required. It forces a readback, and that is fine
  — it is a genuinely CPU consumer.
- **Link GPU receive (frames kept on the GPU):** already a `gpu` frame; unchanged except the identity
  fix (§2.4) and the `((id, seq))` token.
- **Link capture ring** (`gpu_ring.rs`): unchanged for BGRA. If NV12 capture is ever exposed, §2.4's
  format field is the hook.

### 3.10 Summary table

| Consumer | After the change | Bytes? |
|---|---|---|
| Preview, window device | samples program texture | no |
| Preview, other device | preview-sized RGBA | small |
| Virtual camera | NV12 view readback at 1080p | 3.1 MB @30 fps |
| Projector | viewport blit / small RGBA | none/small |
| Multiview | 360-wide compose + small RGBA | small |
| Transition (Fade/Slide/Wipe) | GPU two-texture pass | no |
| Transition (Stinger/Matte, stage 4) | still CPU | yes |
| Nested scene | child texture sampled by parent | no |
| FFmpeg output, size == canvas | shared NV12 readback | 1.5 B/px |
| FFmpeg output, other size | GPU scale+convert, NV12 readback | 1.5 B/px |
| In-process NVENC | shared NV12 + one copy/encoder | no |
| Link Hardware (in-process) | packets | no |
| Link JPEG at size | GPU JFIF NV12 readback | 1.5 B/px |
| Link JPEG other size | BGRA or new JFIF geometry | depends |
| Link Lossless | BGRA readback | 4 B/px |

---

## 4. One NV12 conversion, several encoders

### 4.1 Key and pool

```
Nv12Key { canvas: (u32,u32), output: (u32,u32), jfif: bool }
Nv12Slot { id: u64, seq: u64, y: wgpu::Texture, uv: wgpu::Texture,
           submission: Option<SubmissionIndex>, identity: Arc<Token> }
Nv12Pool: HashMap<Nv12Key, Vec<Nv12Slot>>, plus a byte budget
```

Per program frame, after the composite pass has been submitted:

1. Collect the distinct `Nv12Key`s from all consumers that want NV12 this frame (FFmpeg outputs at
   canvas size, vcam at 1080p, each NVENC output geometry, Link outputs). This is a set, not a list:
   two 1080p outputs share one entry.
2. For each key, acquire a slot whose `identity` strong count is 1 **and** whose conversion
   submission has completed. If none is free, skip the frame for that key (encoders repeat the last
   picture; FFmpeg outputs repeat or drop). Never block the compositor.
3. Run the existing two-pass conversion (`Nv12Pass`, `gpu.rs:2712-2950`) from the canvas texture into
   the slot's Y and UV textures, with the output size as the render target size (this also performs
   the scale). One pass for Y, one for UV. BT.709 limited, or JFIF when the key says so.
4. Publish an `Nv12View { Arc<slot>, key, seq }` to each consumer. The consumer clones the `Arc`;
   the slot is free only when every clone is gone and the submit is done.

Note the existing `Nv12Pass` writes into two plane textures, not one NV12 texture, because wgpu cannot
create or render into an NV12 texture. That limitation drives §4.4.

### 4.2 Lifetime and back-pressure

- Slot reuse requires the GPU to have finished the conversion *and* the encoder to have finished
  reading. The former is a `SubmissionIndex` poll; the latter is the `Arc` count. Both are cheap.
- The pool is per compositor (program and vertical have separate ones), keyed by geometry, with a
  small ring per key (3 is enough: one being written, one being read, one spare — the same reasoning
  as `SLOTS` in `nvenc/encoder.rs:36` and `gpu_ring.rs:21`).
- Cap total NV12 memory (bytes = 1.5 × w × h × slots × keys). At 4K with two geometries that is
  ~75 MB; trim keys unused for N frames, exactly like `shared.retain` (`gpu.rs:1792`).
- If a slot is never free, the consumer's frame is dropped and counted (Link already counts
  `frames_skipped`; output already counts `frames_skipped`). This preserves the "compositor never
  waits for an encoder" property.

### 4.3 FFmpeg and vcam as consumers of the pool

`Output` stops owning a `Converter` when it can consume the shared view: `push_frame` carries a frame
whose `nv12` view is already at the output geometry, and `needs_bgra()` becomes false. The
`Converter` stays for sizes the pool does not produce and as the reference implementation in tests.
vcam likewise reads the `nv12` view instead of converting.

`ready_made` (`convert.rs:129`) generalises from "NV12 at the frame's size" to "NV12 at *my* output
size", i.e. the view carries its geometry. That is a small, testable change and can land before the
pool exists (stage 2), with the pool filling it in stage 3.

### 4.4 The wgpu limitation and the per-encoder copy

OBS converts into one shared NV12 texture and every encoder copies from it. Ferrous cannot create an
NV12 texture through wgpu and cannot render into its planes, so the shared conversion is a **Y/UV
plane pair**. Each in-process NVENC encoder still needs a single NV12 surface (NVENC registers it),
so each encoder pays:

- today: one BGRA `copy_texture_to_texture` + a full video-processor colour convert + scale;
- after: a copy of the two planes into its registered NV12 surface (D3D11
  `CopySubresourceRegion` into the plane subresources, or a VP blit configured with matching input
  and output colour space if the runtime refuses the copy), then encode.

The colour conversion and scaling happen once, not N times. This must be spiked in stage 3: the
plane-copy path is a D3D11 detail and is the one place where "OBS does it in one texture" does not
translate directly. If the plane copy proves unreliable, the fallback is to keep the VP but feed it
the shared NV12 (same colour space in and out), which still removes the per-encoder *colour* pass but
not the per-encoder scale/copy. Be explicit in the stage 3 write-up about which of the two shipped.

### 4.5 Parity and quality

- The shader conversion must stay equal to the CPU `Converter` within the existing tolerance
  (`convert.rs` test: max channel difference ≤ 3). Any new geometry uses the same shader, so one test
  per geometry class is enough.
- Switching NVENC from the D3D11 VP to the shader changes the encoder's input values by a few LSBs.
  That is acceptable if decoded output at the same bitrate has SSIM/PSNR within noise of the old path
  (measure, do not assume), and if colour bars show no hue shift (VP is
  `RGB_FULL_G22_NONE_P709 → YCBCR_STUDIO_G22_LEFT_P709`, `encoder.rs:205-206`; the shader must be the
  same matrix and range).
- Encoder fan-out must be verified with an actual N-encoder run, not by counting code paths.

---

## 5. Staged migration

Each stage is shippable on its own, keeps the CPU compositor working, and has a kill switch
(`FERROUS_TEXTURE_FRAMES=0` at first, then a normal setting) until the stage has survived a release.

### Stage 1 — the frame can hold a texture (no consumer changes)

**Change:** add `tex` + `TextureFrame` + `FrameId` to core; add a canvas ring to `GpuCompositor`;
`compose_*` returns a texture-backed frame *and* the same BGRA/NV12 readbacks as today (the readbacks
are still driven by `set_bgra`/`set_nv12`). Make `compose_auxiliary` use its own canvas texture.
Fix shared-frame identity (§2.4). Nothing outside `ferrous-render`/`ferrous-core` changes.

**Evidence to ship:**
- Every existing render/engine/output/link e2e test passes with the flag on and off.
- `cargo test -p ferrous-render` including the GPU-vs-CPU parity tests; the existing
  `compose_auxiliary` and pipelined tests now also assert that the program texture is unchanged after
  an auxiliary composition.
- A new test: compose A, request auxiliary B, assert A's texture still decodes to A (read back both
  and compare with PSNR ≥ 45).
- GPU resource counters (`gpu_stats`, `gpu.rs:2000`) flat over 10 000 frames: canvas ring not leaking,
  no `wgpu` validation errors.
- `render_bench` light/heavy: frame time within noise of the branch point (this stage should be
  neutral; a regression means the ring or the extra target binds are wrong).

**Size:** L, mostly in `gpu.rs`. **Risk:** medium; no visible behaviour change, but it touches the
hottest code.

### Stage 2 — preview, multiview and projector stop forcing BGRA

**Change:** `Renderer::view()`; the preview draws from `frame.texture()`; multiview composes at
thumbnail size and publishes a small texture/RGBA; the source projector becomes a viewport blit.
`ViewRequest` replaces the ad-hoc `set_bgra`/`set_preview_width` calls. The virtual camera starts
consuming the NV12 view when the program is 1080p (still bytes, still @30 fps).

**Evidence:**
- `preview_cadence` example (`crates/ferrous-engine/examples/preview_cadence.rs`) at 1440p60 and
  4K60: preview stays at the cap; `gpu_wait_ms` and `last_readback_bytes` drop.
- `FERROUS_PERF_LOG` stages: preview/projector/multiview readback bytes per frame reported and
  reduced.
- Visual: PSNR/SSIM of the preview against a CPU `preview_rgba` of the same composed frame ≥ 40 dB /
  0.995 (different downscale filters are allowed, so it is not byte equality).
- vcam: NV12 written by the camera source decodes to the program within the same PSNR bound; existing
  `vcam_e2e`.
- Memo still works: a static scene with the preview on publishes no new preview (assert the
  `PreviewFrame.serial` does not advance).

**Size:** M/L. **Risk:** medium; visible output paths change.

### Stage 3 — shared NV12 conversion and encoder fan-out

**Change:** `Nv12Pool` keyed by geometry; FFmpeg outputs and vcam consume views; NVENC takes NV12 at
its output geometry and drops the per-encoder colour pass; `Config.input` semantics change; Link
hardware-via-FFmpeg consumes views. Includes the D3D11 plane-copy spike (§4.4).

**Evidence:**
- A new bench/test with 2 and 3 in-process encoders at 1440p and mixed 1080p/720p outputs: GPU pass
  counts and `perf_yuv_ms` scale with *geometries*, not encoders.
- Decoded output vs the previous build at the same CQP: SSIM/PSNR within noise; colour bars have no
  hue shift; frame counts match (`record_e2e`).
- `Converter` parity test per geometry (≤ 3 LSB).
- Encoder slot starvation test: a deliberately slow encoder must not stall the compositor (frames
  dropped/repeated, `stalls` stays 0).
- Memory: NV12 pool bounded after resizing 4K→1080p→720p.

**Size:** L. **Risk:** high; three crates, a D3D11 detail, and encoder quality must be measured.

### Stage 4 — GPU transitions (Fade/FadeToColor/Slide/Wipe)

**Change:** two-texture pass into a canvas texture; the engine stops forcing BGRA during a transition
for these kinds; the encoder recompose path is deleted for them. Stinger/Matte keep the CPU path and
keep forcing readback.

**Evidence:**
- Frame-by-frame PSNR/SSIM against the CPU blend over a full 1 s transition at 5 progress points;
  ≥ 45 dB / 0.998 for Fade, and the wipe luma map must produce the same reveal order (a binary mask
  comparison, not just PSNR).
- Recording during a transition with an encoder active: decoded frames match the preview (no
  one-frame offset, no double blend) — the existing `record_e2e` transition test extended.
- `render_bench` with a transition running: the CPU blend and the recompose are gone from the stage
  timings.

**Size:** M/L. **Risk:** medium.

### Stage 5 — nested scenes and remaining projectors

**Change:** `compose_nested` renders the child into a private texture at the bounded size; the parent
samples it; memo entries can hold textures; the projector path reuses it. Alpha/premultiply is fixed
and tested.

**Evidence:**
- The nested-scene measurement (`measure_nested_quality_and_speed`, `lib.rs:2044`) extended to the GPU
  path: PSNR ≥ 50 dB / SSIM ≥ 0.995 for single-item cases, and no alpha darkening at soft edges
  (sample the edge pixels and compare with the CPU reference).
- A recursion/cycle test, a depth-4 test, and a memory test (nested textures return to the pool after
  the parent frame is dropped).
- `render_bench` heavy with two nested PiP scenes: frame time and GPU passes drop; preview PSNR holds.

**Size:** L. **Risk:** high; alpha and memo lifetime.

### Stage 6 (optional) — window sharing for preview/projector

If the window and compositor run on different devices, share the preview/projector texture through an
NT handle instead of a readback. Only worth doing after stage 2 shows the remaining readback cost is
material. **Size:** M. **Risk:** medium (cross-device D3D12 sharing, lifetime).

---

## 6. Risks, and what to explicitly not change

### Do not change

1. **Link v4 wire format.** `docs/LINK_PROTOCOL_V4.md` defines the messages; this design only changes
   how the sender obtains pixels (GPU view vs CPU copy). JPEG/Lossless/Hardware framing, the PAKE
   handshake, `REPEAT`, and the keyframe-join path stay byte-identical. A change here would break
   every deployed receiver for no benefit to this work.
2. **The CPU compositor.** `ferrous_render::Compositor` stays the reference implementation and the
   fallback for `RendererMode::Cpu`, for non-DX12/software adapters, and for `to_bgra()` of a
   `src_nv12` frame. Every GPU path needs a CPU counterpart to compare against; do not delete one
   after the GPU version "looks right".
3. **Memo semantics.** "Same inputs → same picture, and a static scene costs nothing" is a Ferrous
   advantage over OBS (OBS-RENDERING.md §7). A texture-backed memo must still (a) return the same
   picture for the same `FrameId`s/transforms/filters, (b) not compose, (c) not force a readback when
   nothing on the CPU needs one. If a texture slot cannot be pinned, fall back to keeping the frame's
   bytes rather than dropping memoisation.
4. **Pipelined readback semantics** (one frame late) and the auxiliary slot discipline
   (`set_pipelined`, `set_auxiliary`). The ring must preserve "an auxiliary compose never drains the
   program's in-flight frame".
5. **Idle/preview gating** (`main_idle`, `preview_is_due`, `vertical_needed`, `vcam_wants_bgra`).
   They are already better than OBS's always-render loop. Do not let a texture path quietly start
   composing every tick.
6. **`nv12_jfif` semantics** and the rule that video encoders must not consume JFIF YCbCr.
7. **Output/link back-pressure** (`MAX_OWED_FRAMES`, bounded queues, drop-not-block). A texture pool
   must drop frames, never wait.
8. **Settings and OBS import.** New fields may be added (e.g. a texture-frames toggle), existing ones
   must keep their meaning.

### Risks, honestly

- **Single canvas texture is a correctness bug waiting to happen.** `compose_auxiliary` writes into
  the program target today. Stage 1 must introduce the ring before any consumer relies on a texture
  surviving a compose.
- **Memo + pool interaction.** A memoised static scene pins a canvas slot for as long as it is the
  program. That is correct but means the ring must be sized for "memo slot + compose slot +
  auxiliary slot". Under-sizing shows up as a stall or a wrong picture, not a clean error. Test the
  static-scene case explicitly.
- **Identity bugs.** The memo compares identities with `Arc::ptr_eq`. A canvas slot's pointer is
  reused across frames; using the pointer as identity would make every frame look like the last one
  and silently freeze the picture. `FrameId` must be an `Arc` token whose lifetime is the picture,
  and shared frames must include `seq`.
- **Alpha/premultiply** (nested scenes, transitions): the GPU canvas uses straight alpha blending and
  an additive alpha channel; the CPU transparent canvas has its own convention. Getting this wrong is
  a visual bug that PSNR on an opaque scene will not catch. Test on soft edges and transparent PiP.
- **Colour-space drift** on the NVENC path: VP vs shader conversion. Measure decoded output, not the
  pass.
- **wgpu cannot render into NV12**; the "one NV12 texture" of OBS becomes a Y/UV pair and a
  per-encoder plane copy. If the plane copy is unreliable, fall back to a VP with matching colour
  spaces and say so.
- **Memory.** A 4K canvas ring is 33 MB per texture, plus NV12 pools. The existing 64 MB `FramePool`
  cap is not enough as a mental model; add explicit byte budgets and trim-on-resize tests.
- **Readback from the wrong thread.** `device.poll` + map must stay on the render thread (or a
  dedicated readback thread with the same queue). A `TextureFrame` method that reads back from
  arbitrary threads would deadlock or stall the compositor. Keep views on `Renderer`.
- **Scope creep.** This design will not make FFmpeg output zero-copy, will not make the virtual camera
  zero-copy, and will not make Lossless Link zero-copy. Those are process/format boundaries. Claiming
  otherwise in release notes would be wrong.

---

## 7. File-by-file work list

Sizes are rough engineering effort, not line counts. Dependencies are stage numbers from §5.

| File | Work | Size | Depends on |
|---|---|---|---|
| `crates/ferrous-core/src/frame.rs` | `TextureFrame` trait, `FrameId`, additive `tex` field, `is_gpu_only`/`identity`, shared-frame format + seq identity, docs | L | — |
| `crates/ferrous-core/src/lib.rs` | re-exports | S | core/frame |
| `crates/ferrous-render/src/gpu.rs` | canvas ring + slot lifetime, `target` per composition, `compose_*` returning textures, `view()`/readback cache, NV12 pool per geometry, plane fan-out, encoder `Config` geometry, GPU transition passes (new module or here), GPU nested target | L (split into two or three PRs) | core, 1–5 |
| `crates/ferrous-render/src/lib.rs` | `Renderer::view`, `ViewRequest` plumbing, memo holding textures, `compose_transparent`/`compose_nested` GPU path, preview from `frame.texture()` | L | gpu |
| `crates/ferrous-render/src/transitions.rs` | keep CPU kernels as the reference; add GPU entry points or a sibling module; shared `Scratch` semantics for textures | M | gpu |
| `crates/ferrous-render/src/filters.rs` | accept a texture source for GPU filter passes (today it takes CPU frames for `apply_cpu`) | S/M | gpu |
| `crates/ferrous-nvenc/src/encoder.rs` | `Config.input` = output geometry; NV12 input path; drop/limit the VP colour pass; plane copy into the registered surface; keep 3 slots + fences | M | core, 3 |
| `crates/ferrous-render/src/gpu.rs` (encoder attach) | `slot_resources` become NV12; `feed_encoders` copies the shared NV12 view instead of `self.target` | S/M | nvenc, 3 |
| `crates/ferrous-engine/src/lib.rs` | `ViewRequest` from consumers, preview/projector/multiview wiring, vcam uses NV12 view, transitions use GPU path, remove `to_bgra()` fallbacks where a view exists, keep gating | L | render, 2–5 |
| `crates/ferrous-output/src/lib.rs` | accept geometry-tagged NV12 views, `needs_bgra` audit, drop per-output conversion when a view matches | M | core, 3 |
| `crates/ferrous-output/src/convert.rs` | `ready_made` for arbitrary output geometry; stays the CPU reference | S | 2 |
| `crates/ferrous-vcam/src/lib.rs` | producer takes a `VideoFrame`/NV12 view; no format change | S | 2 |
| `crates/ferrous-vcam-source/src/*` | **unchanged** (document the byte boundary) | — | — |
| `crates/ferrous-link/src/sender.rs` | consume NV12 views for Hardware/JPEG at matching sizes; keep wire format | S/M | 3 |
| `crates/ferrous-link/src/receiver.rs` | identity fix for GPU/NV12 frames; `latest_frame` no longer the only way to get pixels | S | 1 |
| `crates/ferrous-link/src/gpu_ring.rs` | format-tagged shared frames if NV12 capture is ever exposed; otherwise unchanged | S | 1 |
| `crates/ferrous-capture/src/wgc.rs` | emit format-tagged shared frames; no behaviour change today | S | 1 |
| `crates/ferrous-capture/src/lib.rs` | `latest_gpu_frame` docs/semantics for the new frame type | S | 1 |
| `app/src/app.rs` | projector/preview texture registration and lifetime (generation changes), multiview texture path | M | 2 |
| `crates/ferrous-engine/tests/record_e2e.rs` | transition + multi-output parity, frame counts, no double blend | M | 3, 4 |
| `crates/ferrous-engine/examples/render_bench.rs` | 2–3 encoder geometries, nested PiP, projector/multiview cases | S/M | 2–5 |
| `crates/ferrous-render/src/lib.rs` (tests) | canvas-ring survival, memo-with-texture, alpha edges, nested PSNR, transition PSNR | M | 1–5 |
| `crates/ferrous-output/src/convert.rs` (tests) | per-geometry NV12 parity | S | 3 |
| `docs/archive/OBS-RENDERING.md`, `docs/archive/PERFORMANCE-AUDIT.md`, `CHANGELOG.md` | mark P0-1 progress and record measured results | S | each stage |

### Suggested PR sequence

1. **PR 1 (stage 1):** core frame type + canvas ring + auxiliary-target fix + identity fix. No
   consumer change. L.
2. **PR 2 (stage 2a):** `Renderer::view` + preview from texture. M.
3. **PR 3 (stage 2b):** multiview at thumbnail size + projector viewport blit + vcam NV12 view. M/L.
4. **PR 4 (stage 3a):** NV12 pool + FFmpeg/Link/vcam consumers. M/L.
5. **PR 5 (stage 3b):** NVENC geometry + plane copy spike + parity/quality. M.
6. **PR 6 (stage 4):** GPU transitions for the four blend kinds. M/L.
7. **PR 7 (stage 5):** nested textures + memo lifetime + alpha. L.

Each PR must carry its own PSNR/SSIM + timing numbers in the description, in the same form as the
nested-scene change (`docs/archive/PERFORMANCE-AUDIT.md` and the `measure_nested_quality_and_speed` comment).
A stage that cannot show neutral-or-better quality and a measurable timing win should not merge.
