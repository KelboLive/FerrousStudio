# Texture-first frame — Stage 1 implementation plan

> **Ported from `main` (`6dbc145`), 2026-12-09.** Not implemented: there is no canvas ring and no
> `FrameId` here, and `VideoFrame::identity()` is still the BGRA `Arc` pointer, exactly as §2 assumes
> it is not. Treat every line number as an anchor into `perf/gpu-budget` at `15d7601`; the compositor
> has grown from ~5.6k to ~18k lines since, so the anchors need re-reading. The "ring" this plan
> adds is a program canvas ring, which is not the shared preview ring in
> `crates/ferrous-render/src/shared.rs` (`HUNT-SHARED-RING.md` covers that one). If Stage 1 is
> picked up, re-anchor its pass accounting on `AUDIT-GPU-PASSES.md` §1 and its VRAM on
> `AUDIT-VRAM.md`.

**Status:** implementation plan, not implemented.
**Parent design:** [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) §2.2, §2.3, §2.4, §5 "Stage 1".
**Branch:** `perf/gpu-budget`. Line numbers are anchors into that tree, not contracts.

**Stage 1 in one sentence:** a `VideoFrame` can carry a GPU texture the compositor owns, every
composition draws into a canvas ring slot instead of the single `target`, auxiliary compositions get
their own slot, and nothing outside `ferrous-render`/`ferrous-core` reads the texture yet.

**Non-goals (hard):** no `Renderer::view()`, no consumer stops asking for BGRA or NV12, no preview /
projector / multiview / vcam / encoder / Link / transition / nested-scene change, no NV12 pool, no
memo semantics change. Every byte that leaves the compositor today leaves it byte-identically
(§7).

---

## 1. Why stage 1 exists, concretely

Two facts in the current code make a texture-valued frame impossible to add safely:

1. `GpuCompositor::record` (`gpu.rs:2527`) draws into the one `self.target` (`gpu.rs:1095`) and
   copies that texture into a read-back slot. A frame that named that texture would be overwritten
   by the next composition — including the next auxiliary composition. One canvas is a correctness
   bug the moment a picture outlives one call.
2. `compose_auxiliary` (`gpu.rs:1976`) records into the *same* `self.target`, and
   `compose_auxiliary_preview` (`gpu.rs:2000`) does the same directly (`view = self.target_view`).
   They only get away with it because both read back synchronously before returning.

So stage 1 is: **add the payload, add the ring, fix the auxiliary target, fix shared identity** —
and leave every consumer on the existing read-backs. The read-backs are what make the stage
shippable: the new payload is dead weight until stage 2 proves it survives.

---

## 2. Data model (`crates/ferrous-core/src/frame.rs`)

`ferrous-core` must not depend on wgpu (`crates/ferrous-core/Cargo.toml` has no GPU dependency), so
the trait and its vocabulary are defined in core and *implemented* in `ferrous-render`.

### 2.1 New types

```rust
// frame.rs — new, above VideoFrame.

/// What colour layout a compositor-owned texture holds.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureFormat {
    /// The canvas format: `wgpu::TextureFormat::Bgra8Unorm`, straight (non-premultiplied) alpha,
    /// the same values the BGRA read-back has.
    Bgra8,
}

/// Which compositor/device made a texture. Opaque; two compositors never share an id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureHostId(pub u64);

/// The identity of one published picture. Zero-sized: the allocation's address is the identity,
/// so two pictures that reuse a canvas slot are still two identities for as long as both live.
#[derive(Default)]
pub struct TexId(());

/// The identity token a picture is compared by (the memo, `Renderer::preview_inputs`, and every
/// "has this picture changed?" test).
#[derive(Clone)]
pub enum FrameId {
    /// CPU pixels: the buffer pointer is the picture, exactly as today.
    Bytes(Arc<Vec<u8>>),
    /// A compositor-owned texture: a token minted when the picture was published.
    Texture(Arc<TexId>),
    /// An imported shared texture: `(ring slot, publish sequence)`. `seq` must advance on every
    /// publish; `(id, seq)` is unique for the session.
    Shared { id: u64, seq: u64 },
}

impl FrameId {
    pub fn same(&self, other: &Self) -> bool { self == other }
    pub fn as_bytes(&self) -> Option<&Arc<Vec<u8>>> { /* Bytes(_) */ }
}

impl PartialEq for FrameId { /* Arc::ptr_eq for Bytes/Texture; field equality for Shared */ }
impl Eq for FrameId {}
// Debug: kind + (shared id/seq), never the pixel buffer contents.

/// A picture that lives in a GPU texture the compositor owns.
///
/// Implemented in `ferrous-render`. The handle *is* the ownership: while any frame (or memo entry)
/// holds the `Arc`, the canvas slot it came from cannot be reused. Nothing in core can read the
/// pixels; only the owning compositor can (stage 2 adds `Renderer::view`).
pub trait TextureFrame: Send + Sync {
    /// Stable while the picture lives, and different for every publish even when the same canvas
    /// slot is used again.
    fn id(&self) -> FrameId;
    fn size(&self) -> (u32, u32);
    fn format(&self) -> TextureFormat;
    /// Which compositor can read this back. Cross-compositor read-back is never attempted.
    fn host(&self) -> TextureHostId;
}
```

`TexId` is public only because `ferrous-render` must mint one per publish
(`Arc::new(TexId::default())`). Document on `TexId`: *mint one per published picture; never reuse a
token for a different picture.*

### 2.2 `VideoFrame`

One additive field, last, so the diff in every struct literal is one line:

```rust
#[derive(Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: Arc<Vec<u8>>,             // unchanged
    pub nv12: Option<Arc<Vec<u8>>>,     // unchanged
    pub nv12_jfif: bool,                // unchanged
    pub gpu: Option<Arc<SharedFrame>>,  // unchanged
    pub src_nv12: Option<Arc<Vec<u8>>>, // unchanged

    /// The picture as a texture the GPU compositor owns (`GpuCompositor` output). Additive in
    /// stage 1: a frame may carry both `tex` and `data`/`nv12` (the read-backs below still run).
    /// Once every consumer reads it as a texture (stage 2), `data` is empty whenever
    /// `set_bgra(false)` was in force.
    pub tex: Option<Arc<dyn TextureFrame>>,
}
```

Interaction rules, exactly:

| Concern | Rule |
|---|---|
| `new`/`solid`/`from_gpu`/`from_nv12` | set `tex: None`. |
| `Clone` | `Option<Arc<dyn TextureFrame>>` clones to a pointer copy; a cloned frame holds the same slot. |
| `Arc` identity | The `Arc<dyn TextureFrame>` is the slot lease (§4). Cloning a frame must never produce a second *identity*: `identity()` returns the frame's own token, not a new one. |
| `pixels` (`data`) | Unchanged and still authoritative for every CPU consumer. A tex frame still fills `data` when `want_bgra` is on. |
| `nv12` | Unchanged; produced by the same read-back. |
| `gpu` | Mutually exclusive with `tex` in stage 1 (nothing sets both). Add a `debug_assert!` in `from_gpu` and where `tex` is set. |
| `src_nv12` | Mutually exclusive with `tex`. |
| `to_bgra()` | Unchanged code path. Document: *a texture-only frame has no pixels; this returns it unchanged. Read it back through its compositor (stage 2).* Today's `gpu` frames already behave this way. |
| `byte_len()` | Unchanged (`data.len()`), i.e. 0 for a texture-only frame. |
| `Debug` | Unchanged. |

### 2.3 `identity()` and `is_gpu_only()`

```rust
pub fn identity(&self) -> FrameId {
    if let Some(t) = &self.tex {
        return t.id();                                  // compositor-owned picture
    }
    if let Some(g) = &self.gpu {
        return FrameId::Shared { id: g.id, seq: g.seq }; // imported texture: (slot, publish)
    }
    if let Some(n) = &self.src_nv12 {
        return FrameId::Bytes(n.clone());
    }
    FrameId::Bytes(self.data.clone())
}

pub fn is_gpu_only(&self) -> bool {
    self.data.is_empty() && (self.tex.is_some() || self.gpu.is_some() || self.src_nv12.is_some())
}
```

`is_gpu_only` deliberately differs from the parent note ("`tex.is_some() || ...`") for stage 1: a
program frame carries its BGRA read-back too, and `is_gpu_only()` gates
`Renderer::accepts_gpu_frame` (`render/lib.rs:552`, used by the engine at `engine:4587, 4813` to
decide whether to fall back to a CPU frame). A frame with bytes can be drawn by the CPU compositor;
a texture with no bytes cannot. The `data.is_empty()` guard makes the answer "true" exactly when the
CPU cannot see the pixels, which is what every caller means. This is also already true for `gpu` /
`src_nv12` frames (their `data` is always empty). Add a unit test for all five cases.

`identity()` is only used by the memo plumbing in `ferrous-render` (three call sites, §8.3) and by
core's own tests. Nothing else in the tree calls it (verified: `grep -r "\.identity()" crates`).

### 2.4 The struct-literal fallout (mechanical, must not be skipped)

Adding a public field breaks every exhaustive `VideoFrame { .. }` literal. There are exactly five
places, three outside `ferrous-render`:

| File | Line | Change |
|---|---|---|
| `crates/ferrous-core/src/frame.rs` | 62, 83, 99 | the three struct literals in `new`, `from_gpu`, `from_nv12`; `tex: None` (`solid` goes through `new`) |
| `crates/ferrous-engine/src/lib.rs` | 3159 | idle program frame; `tex: None` |
| `crates/ferrous-render/src/gpu.rs` | 2050 | `compose_auxiliary_preview`'s size-carrier frame; `tex: None` |
| `crates/ferrous-render/src/gpu.rs` | 2826 | `collect`'s no-BGRA frame; **this one is replaced**, see §4.6 |
| `crates/ferrous-render/src/transitions.rs` | 98 | `frame_of`; `tex: None` with a comment: the CPU blend produces bytes, not a texture |

This corrects the parent doc's claim that "nothing outside `ferrous-render`/`ferrous-core`
changes": the engine and transitions files gain one line each. It is compile-only, no behaviour
change, and should be in the first commit so the tree is green before the ring lands.

---

## 3. What "the frame holds a texture" means for ownership

A `CanvasTexture` owns:

- the `Arc<TexId>` identity (minted at acquire, unique per publish);
- a clone of the ring slot's `wgpu::Texture` and its `TextureView` (wgpu is refcounted: the resource
  lives even if the compositor is dropped first);
- `Arc<()>` — the slot lease. **The ring holds one; every published frame holds a clone.** A slot is
  reusable only when `Arc::strong_count(&slot.lease) == 1`.
- its `TextureHostId`, its slot index and generation (for diagnostics and, in stage 2, for read-back
  routing).

It does **not** own the compositor, the ring, a submission or a read-back buffer. Consequences:

- **No use-after-free is possible by construction.** Dropping the compositor drops the ring, which
  drops the slot textures — but a live frame's `wgpu::Texture` clone keeps the GPU resource alive.
  The frame's `host` id then names a dead compositor; stage 2 must compare `host` before using it.
- **No `Drop` impl, no manual counting.** The lease is the same `Arc::strong_count(..) == 1` pattern
  as `FramePool::recycle` (`frame.rs:222`). It is thread-safe and cannot be miscounted.
- **A frame can outlive a `&mut GpuCompositor` borrow.** It is `Send + Sync`; only read-back is tied
  to the render thread (§10 in the parent doc), which stage 1 does not add.

---

## 4. The canvas ring (`crates/ferrous-render/src/gpu.rs`)

### 4.1 Shape

```rust
const CANVAS_SLOTS: usize = 4;          // default; env can lower it (2..=6) for measurement
const READBACK_SLOTS: usize = 2;        // today's two `Slot`s (BGRA/NV12/preview + submission)

/// Which composition is asking. The only difference is which slots are off limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CanvasRole { Program, Auxiliary }

/// The canvas a composition draws into. `Fallback` is `self.target`, the single canvas that exists
/// today; it is used when the flag is off or when every ring slot is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Canvas {
    Slot(usize),
    Fallback,
}

impl Canvas {
    fn slot(self) -> Option<usize>;
    /// Index into every pass' `Vec<BindGroup>`: ring slots in order, fallback last.
    fn bind(self, ring_len: usize) -> usize;
}

struct CanvasSlot {
    texture: wgpu::Texture,          // Bgra8Unorm, RENDER_ATTACHMENT | COPY_SRC | TEXTURE_BINDING
    view: wgpu::TextureView,
    /// Identity of the picture published from this slot (replaced on every acquire).
    id: Arc<TexId>,
    /// Pictures ever published from this slot (diagnostics and test correlation only).
    generation: u64,
    /// The ring's lease; published frames clone it.
    lease: Arc<()>,
    /// `self.frames` at the last acquire (LRU).
    last_used: u64,
}

struct CanvasRing {
    slots: Vec<CanvasSlot>,
    /// Compositions that found no free slot and had to use the fallback.
    fallbacks: u64,
    /// Pictures published.
    published: u64,
}
```

`Bgra8Unorm` and the usage flags are copied verbatim from today's `target` creation
(`gpu.rs:1325-1340`) so stage 2 can sample it and every read-back works unchanged.

### 4.2 Provisioning

`from_device` builds `CANVAS_SLOTS` textures eagerly (same size and flags as `target`), each with
`Arc::new(())` and `Arc::new(TexId::default())`. There is **no resize path**: the engine creates a
`Renderer` once per render loop (`engine:2608`, `2640` for the vertical canvas), so a canvas size
change is a new compositor. Say so in a comment; do not implement reallocation.

Memory, stated so nobody is surprised: 1920×1080 → 8.3 MB per slot, 33 MB for four plus 8 MB
fallback; 2560×1440 → 59 MB + 15 MB; 3840×2160 → 133 MB + 33 MB. Log one line at startup:
`canvas ring: 4 x 1920x1080 Bgra8Unorm (33 MB)`.

### 4.3 Acquire — the lifetime rule, in full

`GpuCompositor` keeps:

```rust
canvas: CanvasRing,
target: wgpu::Texture,                 // kept: the fallback canvas (and the flag-off canvas)
target_view: wgpu::TextureView,
/// Canvas of each read-back slot whose submission has not been collected yet.
in_flight_canvas: [Option<usize>; READBACK_SLOTS],
/// Canvas of the most recent program composition (for `convert_nv12_for`).
last_program_canvas: Option<usize>,
use_ring: bool,                        // FERROUS_TEXTURE_FRAMES, read once at construction
host_id: TextureHostId,
```

```rust
fn acquire_canvas(&mut self, role: CanvasRole) -> Canvas {
    if !self.use_ring { return Canvas::Fallback; }
    let mut best: Option<usize> = None;
    for (i, s) in self.canvas.slots.iter().enumerate() {
        if Arc::strong_count(&s.lease) != 1 { continue; }          // a frame holds this picture
        if self.in_flight_canvas.contains(&Some(i)) { continue; }  // recorded, not collected yet
        if role == CanvasRole::Auxiliary && self.last_program_canvas == Some(i) { continue; }
        if best.is_none_or(|b| s.last_used < self.canvas.slots[b].last_used) { best = Some(i); }
    }
    match best {
        Some(i) => {
            let s = &mut self.canvas.slots[i];
            s.generation += 1;
            s.last_used = self.frames;
            s.id = Arc::new(TexId::default());   // a new picture, even on a reused slot
            Canvas::Slot(i)
        }
        None => { self.canvas.fallbacks += 1; Canvas::Fallback }
    }
}
```

The four conditions and why each exists:

1. **`lease == 1`** — the only "does anybody still hold this picture" test. A frame, a memo entry or
   any clone keeps it > 1, so the slot cannot be recycled under a live picture.
2. **not in `in_flight_canvas`** — a just-recorded canvas has no frame yet (its frame is returned a
   call later by `compose_pipelined`), so its lease is 1 while the GPU still needs it. The array is
   set by `record`, cleared by `collect`/`drain`/`abandon` for that read-back slot.
3. **not `last_program_canvas` for an auxiliary composition** — this is the auxiliary fix: an
   auxiliary picture must never draw over the canvas the program just produced, whether or not the
   program frame is still held.
4. **LRU** — determinism. In steady state the same slot is picked each frame, which keeps the
   per-canvas bind groups warm and makes the frame-time evidence meaningful.

No blocking, no waiting, no growth. If all four slots are legitimately held (memo + in-flight +
aux), the composition still runs and simply publishes no texture (`Canvas::Fallback`). That is the
"never pin the ring forever" guarantee: **the ring can starve the texture, never the compositor.**
Count it (`fallbacks`) and surface it in `gpu_stats`.

### 4.4 Publish

In `collect` (before the frame is built), read and clear the slot:

```rust
let canvas = self.in_flight_canvas[readback].take();     // Option<usize>
...
if let Some(i) = canvas {
    frame.tex = Some(self.canvas.publish(i, self.host_id));  // Arc<CanvasTexture>
}
```

`publish` clones the texture/view/lease and the slot's current `Arc<TexId>` (already minted by
`acquire`), bumps `published`. `Canvas::Fallback` yields `tex: None`.

`abandon` (GPU stall) and `drain` (a discarded pipelined frame) clear `in_flight_canvas[readback]`
and publish nothing; the slot's generation advanced but no frame names it, so it is free — the
lease never left the ring.

### 4.5 Slot per composition — the table to implement from

| Entry point | Role | Read-back slot | Canvas |
|---|---|---|---|
| `compose_into` | Program | 0 (after `discard_pending`) | `acquire(Program)` |
| `compose_pipelined`, steady state | Program | `1 - pending` | `acquire(Program)` |
| `compose_pipelined`, prime | Program | 0 then 1 | two **separate** `acquire(Program)` calls (C0, C1); record the same layers into each, collect 0 |
| `compose_auxiliary` | Auxiliary | `pending.map_or(0, \|p\| 1 - p)` (unchanged) | `acquire(Auxiliary)` |
| `compose_auxiliary_preview` | Auxiliary | none (own encoder, own preview pass) | `acquire(Auxiliary)`, released at return (`tex: None`) |
| `compose_transparent_at` (nested scene) | **no slot** | — | never reaches `GpuCompositor`: always the CPU `Compositor` (`render/lib.rs:847-870`). Its frames have `tex: None` until stage 5. |

The prime path must acquire two canvases. Today it records twice into the same `target` and copies
into two slots; with one canvas the two frames would share a lease and identity semantics for a
picture that never existed twice. Two acquires cost one extra draw on the first frame only.

`compose_auxiliary` keeps `1 - pending` for the read-back slot: using the program's slot would
`collect` (and therefore wait for, and drain) the program frame. The ring fixes the *canvas*; the
read-back-slot discipline is orthogonal and must not change.

### 4.6 Read-back slots vs ring — the only coupling

```rust
fn record(&mut self, groups: &[(wgpu::BindGroup, usize)], readback: usize,
          canvas: Canvas, want_nv12: bool)
```

- `record` sets `in_flight_canvas[readback] = canvas.slot()` just before `submit`. That is the only
  state the two mechanisms share.
- `collect(readback)` takes it and attaches the texture to the returned frame.
- Everything else in a `Slot` (BGRA buffer, NV12 pending, preview buffer, timestamps, submission)
  is per read-back slot and unchanged. The ring is per *canvas*; a read-back slot is per *submission
  pair*. Two simultaneous program pictures therefore occupy two read-back slots and two canvases,
  which is exactly today's pipelining plus the picture surviving.
- Pipeline latency, `pending`, `discard_pending`, `stalls` and `GPU_WAIT_LIMIT` semantics are
  untouched.

### 4.7 The auxiliary target fix, exactly

Three places draw into `self.target`/`self.target_view` today and must take the composition's
`Canvas` instead:

| Place | Today | Stage 1 |
|---|---|---|
| `record` composite pass (`gpu.rs:2529`) | `self.target_view.clone()` | `let view = self.canvas_view(canvas)` |
| `record` BGRA copy (`gpu.rs:2568`) | `texture: &self.target` | `texture: &canvas_tex` (clone the handle first, see §4.8) |
| `record` preview (`gpu.rs:2602, 2618`) | `PreviewPass::new(&self.device, &self.target, ..)` | `PreviewPass::new(&self.device, &self.canvas_textures(), ..)`, then `encode(.., canvas)` |
| `compose_auxiliary_preview` composite (`gpu.rs:2010`) | `self.target_view` | the auxiliary canvas' view |
| `compose_auxiliary_preview` preview (`gpu.rs:2041`) | `AuxPreviewPass::new(&self.device, &self.target, ..)` | `AuxPreviewPass::new(&self.device, &self.canvas_textures(), ..)`, then `encode(.., canvas)` |
| `feed_encoders` (`gpu.rs:702`) | `texture: &self.target` | `texture: canvas_tex` (the program's canvas; aux never feeds encoders) |
| `nv12_*` (`gpu.rs:2424`, `4252`) | `Nv12Pass::new(device, target, ..)` | `Nv12Pass::new(device, &canvases, ..)` + per-canvas bind groups |

Both `compose_auxiliary` and `compose_auxiliary_preview` acquire with `CanvasRole::Auxiliary`, which
by §4.3 can never return the program's canvas. After stage 1 the invariant is literal:

> **An auxiliary composition never draws into, reads from, or copies from any canvas a program frame
> names or a program submission is still filling.**

`compose_auxiliary_preview` still leaves `pending`, `in_flight_canvas` of the program slot, the memo
and the program preview texture untouched; its canvas is used inside the call and released at return
(nothing holds it because the returned frame has `tex: None`).

`feed_encoders` copies the canvas of the composition being recorded. `encode_pts` is consumed by the
first `record` after `set_encode_pts`, exactly as today, and the engine only sets it for the program
composition (`engine:3113` region), so an auxiliary record still cannot feed an encoder.

### 4.8 Per-canvas bind groups (the easy-to-get-wrong part)

`Nv12Pass`, `Nv12Pass::new_scaled`, `PreviewPass` and `AuxPreviewPass` all bake a bind group that
references the canvas at construction time (`gpu.rs:4217`, `3383`, `3664`, and the scaled pass'
`h_bind`). A stale bind group silently converts/previews the **wrong picture** — a bug that a
single-canvas test cannot see.

Change each to hold one bind group per canvas, in `Canvas::bind()` order (ring slots, then the
fallback):

```rust
struct PreviewPass { w: u32, h: u32, tex: wgpu::Texture, view: wgpu::TextureView,
                     pipe: wgpu::RenderPipeline, binds: Vec<wgpu::BindGroup> }
impl PreviewPass {
    fn new(device: &wgpu::Device, canvases: &[&wgpu::Texture], w: u32, h: u32) -> Self;
    fn draw(&self, enc: &mut wgpu::CommandEncoder, canvas: Canvas);
    fn encode(&self, enc: &mut wgpu::CommandEncoder, buf: &wgpu::Buffer, row: u32, canvas: Canvas);
}
```

Same for `AuxPreviewPass { binds }`, `DirectNv12 { y_pipe, uv_pipe, binds }` and the scaled pass'
`h_bind` → `h_binds`. The passes are created lazily per size / geometry as today, so the extra
bind groups are one-time per (size, geometry) and bounded by `canvas slots + 1`.

Borrow-checker recipe (do it this way, it is the only shape that compiles):

```rust
// helpers on GpuCompositor
fn canvas_textures(&self) -> Vec<&wgpu::Texture>;   // ring in order, then &self.target
fn canvas_view(&self, c: Canvas) -> wgpu::TextureView;   // cloned handle
fn canvas_texture(&self, c: Canvas) -> wgpu::Texture;    // cloned handle
```

In `record`, clone the canvas texture handle once at the top and use that clone for the BGRA copy and
`feed_encoders`; that avoids holding `&self.canvas` across the `&mut self.encoders` borrow.

`Nv12Slot::new` needs `canvases` while `self.nv12_pool` is borrowed mutably. Keep the existing
shape (build `made` in a block, then assign):

```rust
if self.nv12_pool.entries[i].slots[slot].is_none() {
    let made = { let canvases = self.canvas_textures(); Nv12Slot::new(&self.device, &canvases, key) };
    self.nv12_pool.entries[i].slots[slot] = Some(made);
}
```

`convert_nv12_for` keeps its meaning ("the picture just composed") but must convert from
`last_program_canvas` (the canvas the last *submitted* program composition used), not from
`self.target`. `nv12_convert_now(key, canvas)` and `nv12_begin(readback, canvas)` thread it through;
`Nv12Pass::encode(enc, y, uv, canvas)` selects the bind group. This preserves the property that the
existing multi-geometry tests assert (a conversion after `compose_into` uses that composition).

### 4.9 Counters and the log line

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanvasStats {
    pub slots: usize,       // allocated ring textures
    pub pinned: usize,      // lease count > 1
    pub in_flight: usize,   // readback slots with an uncollected submission
    pub published: u64,
    pub fallbacks: u64,
}
pub fn canvas_stats(&self) -> CanvasStats;
```

Add it to the existing `FERROUS_GPU_STATS` line (`gpu.rs:2337`):
`canvas {slots} (pinned {pinned}, in flight {in_flight}, published {published}, fallbacks {fallbacks})`.

---

## 5. Locating a picture's canvas (tests and diagnostics)

Add `#[cfg(test)] fn canvas_slot(&self, frame: &VideoFrame) -> Option<usize>`: match
`frame.tex.as_ref().map(|t| t.id())` against each slot's `id` (a `FrameId::Texture` token compare).
Production code never needs the slot: the texture handle is the only thing stage 2 reads. This keeps
the slot index out of any identity (`FrameId` is the token, never the index — see risk R3).

---

## 6. Shared-frame identity

`SharedFrame` already has `id` (ring slot) and `seq` (publishes into it); the producer increments
`seq` on every publish (`ferrous-link/src/gpu_ring.rs:235`, and the WGC ring does the same). Stage 1
uses that as the identity and adds **no field**, so no producer changes:

- `identity()` returns `FrameId::Shared { id, seq }`.
- Document on `SharedFrame::seq`: *must advance on every publish; `(id, seq)` is the picture's
  identity. Two pictures must never share it.*
- `GpuCompositor::accepts_shared` keeps keying its open texture by `shared.id` (the imported
  resource is per slot, not per publish), and that is correct: the cached view points at the same
  D3D11 texture the producer keeps rewriting.
- This replaces today's accidental identity (a fresh empty `data` `Arc` per `from_gpu`, stable across
  clones). Clone semantics are preserved: two clones of one frame have the same `(id, seq)`; two
  publishes of one slot are two different pictures.

Effect on the engine: none observable. `same_buffer` (`engine:2301`) compares `frame.data`, which is
still a per-publish empty `Arc` for shared frames, so it keeps seeing "new picture" as before.

---

## 7. What must stay exactly as today

1. **Every `set_bgra`/`set_nv12` read-back.** `record` still copies the composed canvas into the
   read-back buffer, still runs the preview pass, the NV12 conversion, the timestamps and
   `feed_encoders`, and `collect` still waits, unmaps and builds `data`/`nv12`/`nv12_jfif`
   identically. Only the *source texture* changes (ring slot instead of `target`), and the draw
   commands are the same, so the bytes are byte-identical (test §8.2).
2. **Every consumer.** Output, Link, vcam, preview, projectors, multiview, transitions, nested
   scenes, encoders: no code outside core/render changes except the two `tex: None` literals. PR
   check: `grep -rn "\.tex" crates app --include=*.rs` must return only `frame.rs`, `gpu.rs` (set),
   `render/lib.rs` (memo cap) and tests.
3. **The CPU compositor.** `ferrous_render::Compositor` untouched; it never produces or consumes
   `tex`; `compose_transparent_at` keeps building one per call.
4. **Memo semantics.** Same inputs → same picture, static scene costs nothing. The memo still keys
   on `(FrameId, w, h, transform, filters)` and still stores the output frame. One new rule (§8.3)
   bounds how many entries may keep the texture; it can only *drop* a handle, never the
   memoisation, and never the bytes.
5. **Read-back slot discipline** (`pending`, `1 - pending`, `discard_pending`) and pipelining
   latency.
6. **Gating** (`main_idle`, `preview_is_due`, `vertical_needed`, `vcam_wants_bgra`): nothing here
   composes on a tick it did not compose on before. `acquire_canvas` is only called from a compose.
7. **`nv12_jfif` semantics** and the rule that video encoders must not consume JFIF YCbCr.
8. **Link v4 wire format**, `MAX_OWED_FRAMES`, drop-not-block.

---

## 8. The memo

### 8.1 `Inputs` becomes `FrameId`-keyed (`render/lib.rs:98-131`, `1004-1015`)

```rust
type Inputs = Vec<(FrameId, u32, u32, Transform, Vec<filters::GpuFilter>)>;

fn inputs_of(layers: &[Layer<'_>]) -> Inputs {
    layers.iter().map(|l| (l.frame.identity(), l.frame.width, l.frame.height,
                           l.transform, l.filters.to_vec())).collect()
}

fn same_inputs(inputs: &Inputs, layers: &[Layer<'_>]) -> bool {
    inputs.len() == layers.len()
        && inputs.iter().zip(layers).all(|((d, w, h, t, f), l)| {
            *d == l.frame.identity() && *w == l.frame.width && *h == l.frame.height
                && *t == l.transform && f.as_slice() == l.filters
        })
}
```

Same in `Memo::matches`. `FrameId: PartialEq` carries the `Arc::ptr_eq` semantics for CPU buffers
exactly as today, so a static image source still memoises.

### 8.2 The pinning rule

The memo holds `VideoFrame` clones, so a texture-backed memo entry pins its canvas slot. Unbounded,
that starves the ring on scene switches (`Memo` keeps up to 8 entries, `MEMO_ENTRIES`, and
`put_inputs` only replaces entries with the *same* layout). Bound it:

```rust
/// Entries that may keep a compositor texture: the program picture and the previous one.
/// More than this and the canvas ring starves on scene switches; an entry that loses its
/// texture keeps its bytes and its memoisation, it just needs a compose to get a texture again.
const MEMO_TEXTURE_ENTRIES: usize = 2;
```

In `put_inputs`, make the new entry the newest (`self.tick += 1; let used = self.tick;` instead of
`used: self.tick`), then run the trim **on both exit paths** — after the "same layout" replacement
(`*e = entry;`) and after the push — e.g. factor the insert into a helper that ends with
`self.trim_textures()`:

```rust
let mut with_tex: Vec<usize> = self.entries.iter().enumerate()
    .filter(|(_, e)| e.output.tex.is_some()).map(|(i, _)| i).collect();
if with_tex.len() > MEMO_TEXTURE_ENTRIES {
    with_tex.sort_by_key(|&i| (self.entries[i].used, i));   // oldest first
    for &i in &with_tex[..with_tex.len() - MEMO_TEXTURE_ENTRIES] {
        self.entries[i].output.tex = None;                   // releases the slot lease
    }
}
```

The just-inserted entry is the newest and can never be stripped. A stripped entry still returns the
right *picture* (bytes) and still memoises; only the texture handle is gone. In stage 1 this is
unobservable; in stage 2 it is the documented fallback in the parent doc §6 ("if a texture slot
cannot be pinned, fall back to keeping the frame's bytes rather than dropping memoisation").

---

## 9. Tests and evidence

All GPU tests use the existing `gpu(w, h)` helper and early-return when no adapter
(`gpu.rs:4454`); wgpu panics on validation errors by default, so a validation failure is a test
failure. Run the suite with `RUST_LOG=wgpu_core=warn` and `WGPU_VALIDATION=1` too.

### 9.1 Flag on/off parity (must be byte-identical)

`ring_off_and_on_agree_on_every_readback` — 60 frames of a moving scene, all three read-backs:
- BGRA `frame.data` equal;
- `nv12` equal (both direct and `set_nv12_size` scaled);
- `take_preview()` bytes equal;
- `last_gpu_ms` present in both, and per-frame wall time within noise.

Flag: `#[cfg(test)] fn set_canvas_ring(&mut self, on: bool)` (the env is read into `use_ring` at
construction; tests flip the field so one process can compare both). Flip it only between
compositions, never mid-submission.

### 9.2 Auxiliary does not disturb the program (the headline test)

`auxiliary_compose_keeps_the_program_texture_intact`:
1. compose A (`detailed(64,48)` style, distinct content), keep `fA`; read back
   `fA.tex`'s texture → `a1`.
2. `compose_auxiliary` B (a solid colour, distinct).
3. read `fA.tex` again → `a2`; assert `a1 == a2` (exact: same texture, same content) and
   `psnr(a1, fA.data) == inf`.
4. assert the ids still compare equal, and that B's id differs from A's.
5. repeat inside the pipelined path: `compose_pipelined` A, `compose_auxiliary` B, then
   `compose_pipelined` A again; assert `!current` (no re-prime) and that the returned frame's
   texture still decodes to A. Extend `an_auxiliary_compose_leaves_the_pipelined_frame_alone`
   (`gpu.rs:5456`) rather than duplicating it.

Helper (test-only): `fn read_canvas(g: &GpuCompositor, frame: &VideoFrame) -> Vec<u8>` —
`copy_texture_to_buffer` with `padded_row`, `device.poll(Wait)`, map, unpad. Assert
`frame.tex.host() == g.host_id` first.

`auxiliary_compose_uses_its_own_canvas`: `g.canvas_slot(&a) != g.canvas_slot(&b)`.

`auxiliary_preview_does_not_touch_the_program_texture`: extend
`auxiliary_preview_leaves_the_program_preview_alone` (`gpu.rs:4823`) with the same read-back of the
program frame's texture.

### 9.3 Ring lifetime and the memo

- `a_held_frame_pins_its_canvas`: compose, keep the frame, compose again → different slot; drop the
  first → its slot is reused (acquire order is LRU/deterministic).
- `memoised_static_scene_holds_one_canvas`: through `Renderer`, 300 pipelined compositions of one
  static layer → `canvas_stats().pinned <= 1`, `fallbacks == 0`, and `last_was_memoized()` true for
  all but the first.
- `memo_does_not_hoard_textures`: compose 5 distinct scenes through `Renderer`; assert at most
  `MEMO_TEXTURE_ENTRIES` memo entries have `output.tex.is_some()` and every one still has bytes.
- `starved_ring_still_composes`: hold all four frames, compose again → `fallbacks == 1`, frame still
  correct, `tex.is_none()`.
- `canvas_slot_is_not_an_identity`: compose A into slot S, drop it, compose B; assert
  `a.identity() != b.identity()` even though `canvas_slot` is the same.

### 9.4 Resource counters flat over 10 000 frames

`canvas_ring_is_flat_over_10k_frames` (`#[ignore]`, run manually and attach the log):
- 320×180, `compose_into` + `set_nv12(true)` + `set_preview_width(Some(64))`, 10 000 frames;
- assert `canvas_stats().slots == CANVAS_SLOTS` on frame 100 and frame 10 000;
- assert `cache.len()`, `spare.len()`, `spare_yuv.len()`, `shared.len()`, `layer_binds.len()` and
  `canvas.published` do not grow beyond their frame-100 values (allow a small constant);
- assert `fallbacks == 0` for a single static scene.

Plus a 1 000-frame version in the normal suite so CI catches a leak without the 10k runtime.

### 9.5 Identity unit tests (core)

- `frame_id_distinguishes_shared_publishes`: `(7,1)` ≠ `(7,2)`; `(7,2)` == `(7,2)`.
- `frame_id_is_the_buffer_for_cpu_frames`: two `VideoFrame::new`s differ; a clone is equal.
- `is_gpu_only_needs_empty_pixels`: bytes-only false; tex+bytes false; tex-only true; src_nv12
  true; shared true.
- Core defines a tiny `struct TestTex` implementing `TextureFrame` for these.

### 9.6 No validation errors, frame time within noise

- `cargo test -p ferrous-render -- --nocapture` with `WGPU_VALIDATION=1`, `RUST_BACKTRACE=1`.
- `cargo test -p ferrous-core -p ferrous-render -p ferrous-engine` (the engine/record e2e suite is
  the real consumer regression, even though no consumer changed).
- Benchmarks before/after at the branch point, both flag states:
  `bench_auxiliary_preview_1440p`, `bench_scaled_nv12_against_bgra_readback_1440p`,
  `bench_multi_geometry_nv12_1440p`, and `render_bench` light/heavy.
  Pass criterion: median within ±2 %, p95 within ±5 %. A larger regression means an accidental
  per-frame texture/bind-group creation or a lost cache — not the ring itself (it is pointer work).

Numbers go in the PR description and, once accepted, into `PERFORMANCE-AUDIT.md` / `BENCHMARKS.md`.

---

## 10. File-by-file work list

| # | File | Work | Est. diff | Depends on |
|---|---|---|---|---|
| 1 | `crates/ferrous-core/src/frame.rs` | `TexId`, `FrameId`, `TextureFormat`, `TextureHostId`, `TextureFrame`; `VideoFrame.tex`; `identity()`; `is_gpu_only()`; constructors; doc for `to_bgra`; core unit tests | +120 / −15 | — |
| 2 | `crates/ferrous-core/src/lib.rs` | re-export `FrameId, TextureFormat, TextureHostId, TextureFrame` | +1 / −1 | 1 |
| 3 | `crates/ferrous-engine/src/lib.rs` | `tex: None` at 3159 | +1 | 1 |
| 4 | `crates/ferrous-render/src/transitions.rs` | `tex: None` in `frame_of`; comment why | +2 | 1 |
| 5 | `crates/ferrous-render/src/lib.rs` | `Inputs` → `FrameId`; `inputs_of`, `same_inputs`, `Memo::matches`; `MEMO_TEXTURE_ENTRIES` trimming in `put_inputs`; doc on `compose_transparent_at` | +55 / −20 | 1 |
| 6 | `crates/ferrous-render/src/gpu.rs` (a) | `CanvasRing`/`CanvasSlot`/`Canvas`/`CanvasRole`/`CanvasTexture`; `host_id`; `use_ring` + env; fields `canvas`, `in_flight_canvas`, `last_program_canvas`; `acquire_canvas`, `publish`, `canvas_textures/view/texture`, `canvas_stats`; ring construction in `from_device`; `record`/`collect`/`drain`/`abandon` plumbing; `compose_*` slot choices; stats line | +240 / −35 | 1, 2 |
| 7 | `crates/ferrous-render/src/gpu.rs` (b) | per-canvas bind groups: `PreviewPass`, `AuxPreviewPass`, `Nv12Pass::{new,new_scaled,encode}`, `DirectNv12`/scaled `h_binds`, `Nv12Slot::new`, `nv12_begin`, `nv12_convert_now`, `convert_nv12_for`, `feed_encoders` | +180 / −60 | 6 |
| 8 | `crates/ferrous-render/src/gpu.rs` (c) | tests: §9.1–9.5 GPU ones; `read_canvas`, `set_canvas_ring`, `canvas_slot` helpers | +250 | 6, 7 |
| 9 | `docs/archive/TEXTURE-FIRST-STAGE1.md` | this plan | new | — |

Suggested commit order (each green, each reviewable on its own):

1. **#1–#4** — the payload. Compiles, no behaviour change. `tex` is always `None`.
2. **#5** — `FrameId` plumbing + memo cap. Behaviour-neutral (no frame has `tex` yet); the parity
   tests prove the memo still hits.
3. **#6** — ring, `record`/`collect`, slot choice; `use_ring` **default off** at this point
   (`FERROUS_TEXTURE_FRAMES=0` semantics as the default in this commit only). Existing tests pass
   unchanged because the fallback canvas is `self.target`.
4. **#7** — bind-group parameterisation, still flag-off default; add §9.1 parity test and run it
   with the flag on explicitly.
5. **#8 + flip the default on** — auxiliary tests, counters, 10k run, benches. Merge only with the
   numbers.

### Rollback / kill switch

- `FERROUS_TEXTURE_FRAMES=0` (or `false`/`off`) read once in `from_device` → `use_ring = false`:
  no ring allocation, every composition uses `self.target`, `identity()` never returns
  `FrameId::Texture`, the memo cap never fires. That is byte-for-byte today's behaviour, verified by
  §9.1. Ship it documented in `HARDWARE.md`/release notes as the escape hatch.
- `FERROUS_CANVAS_SLOTS=2..=6` adjusts the ring (measurement + memory knob), clamped.
- Code rollback: the additive field and `FrameId` are harmless on their own; reverting only
  `gpu.rs` (commits 3–5) restores today's compositor with the new field unused. Reverting
  `render/lib.rs` alone is also safe (the memo then keys on data/`FrameId` but never pins a
  texture, because no frame has one).

---

## 11. Risks — the exact points where a mistake is a wrong picture or a use-after-free

**R1 — Auxiliary reuses the program canvas (wrong picture).**
If `acquire(Auxiliary)` does not exclude `last_program_canvas`, the next auxiliary compose draws
over the picture the program frame names. In stage 1 only the §9.2 test sees it (no consumer reads
`tex`), which is exactly why the test must exist before stage 2. Guards: the role check in §4.3, the
`auxiliary_compose_keeps_the_program_texture_intact` test, and the existing pipelined test.

**R2 — Slot recycled under a live frame (use-after-free / picture mutation).**
If a slot is acquired while any frame still holds it, that frame's picture silently becomes whatever
is drawn next; there is no crash, just a wrong picture at a random later time. Guards: the lease is
held by `CanvasTexture` for its whole life; acquire requires `strong_count == 1`; never key
anything on `generation`; never `mem::forget` a `CanvasTexture`; never clone the `wgpu::Texture` out
of it into something longer-lived than the frame (the lease, not the texture refcount, is the
correctness signal).

**R3 — Identity from a slot index or pointer (frozen picture).**
`FrameId::Texture` must be a fresh token per publish. If anyone "optimises" it to `slot` or
`Arc::as_ptr(&slot.texture)`, two consecutive pictures from one slot compare equal and the memo
freezes the picture (the parent doc's "silently freeze" risk). Guard: `acquire` mints a new token;
the test `canvas_slot_is_not_an_identity`.

**R4 — Stale per-canvas bind group (wrong picture in NV12/preview/encoder).**
The worst kind: the composite is right, the *read-back* silently comes from another canvas (one
frame stale, or another scene's picture). It survives every single-canvas test. Guards: binds are
indexed by `Canvas::bind()`; `record` and `collect` both know the canvas; §9.1 parity with a *moving*
scene (a static scene would hide it) and a two-distinct-canvases NV12 test.

**R5 — Auxiliary uses the program's read-back slot (drained pipeline).**
If `compose_auxiliary` stops using `1 - pending`, `collect` waits for and clears the program's
in-flight submission: the next program call re-primes and returns the *current* picture (`current ==
true`), costing an extra compose per auxiliary call and breaking the pipelining contract. Guard: the
slot expression stays as today; `an_auxiliary_compose_leaves_the_pipelined_frame_alone` asserts
`!current`.

**R6 — Prime path reuses one canvas for both records.**
Harmless-looking, but the two frames of the first pipelined call then name one canvas with two
tokens: the memo can hold two "pictures" that are one texture, and a later overwrite changes both.
Guard: two `acquire(Program)` calls in the prime branch; test that `f0.tex` and the pending frame
differ in id.

**R7 — `in_flight_canvas` not cleared (permanent starvation).**
If `collect`/`drain`/`abandon` forgets to clear the entry, that canvas is never acquired again; with
four slots and two read-back slots, two stuck entries halve the ring and `fallbacks` climbs. Guard:
clear in exactly three places (successful collect, drain, abandon); `starved_ring_still_composes`
and the 10k counter test (`fallbacks == 0`) catch it.

**R8 — The memo pins the ring (starvation, then a degraded stage 2).**
Without `MEMO_TEXTURE_ENTRIES`, switching scenes fills the memo with 8 texture-backed entries; the
ring starves and every program frame after that has no texture. Guard: the cap in §8.2, plus
`memo_does_not_hoard_textures`.

**R9 — `convert_nv12_for` converts the wrong canvas.**
It must use `last_program_canvas`, and an auxiliary compose must not touch it. If it fell back to
`self.target` (i.e. whatever the fallback last held) the encoder would get an older picture with no
CPU-visible symptom other than a one-frame desync. Guard: `last_program_canvas` is only written by
program `record`; the multi-geometry tests compare the GPU NV12 against a CPU conversion of the
*same* `frame.data`, which fails if the canvases disagree.

**R10 — Dropping the compositor first.**
`CanvasTexture` holds `wgpu::Texture` clones, so the GPU resource outlives the compositor; safe.
But `host()` then names a dead compositor: stage 2 must check `host` before calling into a
compositor, and must never keep a raw pointer to one. Note this on the trait.

**R11 — Memory.**
Four 4K canvases are 133 MB and are allocated eagerly. If that is unacceptable on an 8 GB machine,
lower `FERROUS_CANVAS_SLOTS`; do not silently shrink the ring to 2 (it would make the auxiliary fix
impossible under memo pinning). Measured peak memory is part of the evidence.

**R12 — Scope creep.**
`texture_for` still uploads `frame.data` for any layer that happens to carry a `tex` (a program frame
fed back as a layer). That is deliberate in stage 1 and correct (the bytes are the same picture).
Do not "optimise" it here: binding a compositor-owned texture as a layer needs the alias/lifetime
work in stage 5.

---

## 12. Definition of done

- `VideoFrame.tex` exists, is set by every `compose*` that produces a picture, and is `None` when
  the ring is off or starved.
- `identity()` distinguishes two publishes of one canvas slot and of one shared ring slot.
- No composition — program or auxiliary — ever writes into a canvas a live frame names, and an
  auxiliary composition cannot touch the program's canvas or read-back slot.
- Every read-back byte is identical with the flag on and off (§9.1).
- `gpu_stats` shows a flat canvas ring over 10 000 frames and zero fallbacks for a static scene.
- `render_bench` light/heavy and the auxiliary/NV12 benches are within noise, with numbers attached
  to the PR.
- `FERROUS_TEXTURE_FRAMES=0` is documented and provably restores today's behaviour.
