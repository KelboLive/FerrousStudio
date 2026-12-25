# L10 — blit the video processor straight into the ring slot

**Status: applied (2026-12-08), as `AUDIT-LINK-FULL.md` 14.18**, by the lane that owns
`mfdec.rs` (it was already open for C8/L9, 14.17). The patch below is what landed, with two
differences the implementation needed: the counters are `gpu_path::GpuPathStatus::direct`/`copies`
(not `ReceiverStats`, which is another lane's file this round), and `publish` returns a typed
`PublishError` so "every slot is held" is not a device failure. Evidence, the reconciled shape and
what the pair still owes are in 14.18.

Audit entry: `docs/archive/wip/perf/AUDIT-LINK-FULL.md:728-746`; batch position: Phase 4, post-beta
(`:1146-1151`).

## 1. The site

`MfDecoder::publish_shared` converts NV12→BGRA with the video processor into a private texture, then
hands that texture to the ring, which copies it again:

| what | where |
|---|---|
| the persistent BGRA target, created once per decoder | `crates/ferrous-link/src/mfdec.rs:381-406` (`GpuOut::bgra`, one `out_view`) |
| `VideoProcessorBlt` into that target | `crates/ferrous-link/src/mfdec.rs:323-332` (`:329` is the blit) |
| `publish` → `acquire` + `CopyResource` into the slot | `crates/ferrous-link/src/mfdec.rs:333-335` → `crates/ferrous-link/src/gpu_ring.rs:226-239` (`:236` is the copy) |
| `publish_current` (publish a slot the caller already drew into, no copy) | `crates/ferrous-link/src/gpu_ring.rs:243-277` |
| slot free/held rule (only a slot whose `SlotGuard` strong count is 1) | `crates/ferrous-link/src/gpu_ring.rs:205-212` |
| 4 slots, BGRA8, `SHADER_RESOURCE \| RENDER_TARGET`, shared NT handle | `crates/ferrous-link/src/gpu_ring.rs:22`, `:135-176` |

For 1920×1080 that `CopyResource` is **8.29 MB per frame** (16.6 MB of VRAM traffic: 8.29 read +
8.29 write, ≈ 1.0 GB/s at 60 fps), against the audit's 0.02–0.05 ms of GPU time, plus one 8.29 MB
texture (`GpuOut::bgra`) resident for the life of the decoder.

`Ring::acquire` + `Ring::publish_current` already exist and are used by all three capture rings for
exactly this shape: `crates/ferrous-capture/src/dxgi.rs:973-974`,
`crates/ferrous-capture/src/wgc.rs:551-571`, `crates/ferrous-capture/src/mfmedia.rs:493-504`. The
decoder just never used them.

## 2. Why this lane cannot do it

`crates/ferrous-render` has no Link producer; it is only the consumer:

* `GpuCompositor::accepts_shared` / `open_shared` **opens** the ring texture on the compositor's
  D3D12 device with `Device::texture_from_raw` and binds it as a texture
  (`crates/ferrous-render/src/gpu.rs:5165-5186`, `:5189-5245`; drawn through `view_for`'s
  `SHARED_KEY` branch, `:5302-5308`). There is no copy on the consume side to remove.
* The three `copy_texture_to_texture` sites in `gpu.rs` are the canvas→encoder BGRA slot
  (`:2395`), the canvas→shared-**preview** ring slot (`:7177`) and `blit_canvas_to` for the same
  preview ring / encoder slot (`:7845`). None of them is the Link's VP output.
* The counters the audit names (`vp blits`, `canvas copies`, `slot copies`) belong to the compositor
  and the encoder (`gpu.rs:250-271`, printed at `:541-543` and `:6298`). `FERROUS_GPU_STATS` does not
  appear anywhere in `crates/ferrous-link`, so **today there is no counter that can show the Link
  copy at all** — step 1 of the request (prove it with the existing counters) is not reachable from
  `ferrous-render` either.

So the fix, its instrumentation and its pixel test all live in `mfdec.rs` + `gpu_ring.rs`.

## 3. The patch (not applied)

`gpu_ring.rs`: make the slot count public.

```rust
pub const SLOTS: usize = 4;
```

`mfdec.rs`, `GpuOut`: one output view per slot instead of one private BGRA texture.

```rust
struct GpuOut {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    venum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    /// One output view per ring slot: the blit writes the slot itself, so no copy follows (L10).
    out_views: Vec<ID3D11VideoProcessorOutputView>,
    ring: crate::gpu_ring::Ring,
    views: Vec<((usize, u32), ID3D11VideoProcessorInputView)>,
    /// Publications that blitted straight into the slot, and ones that had to copy.
    pub direct: u64,
    pub copies: u64,
}
```

Construction (replacing `:381-407`):

```rust
let ring = crate::gpu_ring::Ring::new(device, ctx, w, h)?;
let odesc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
    },
};
let mut out_views = Vec::with_capacity(crate::gpu_ring::SLOTS);
for i in 0..crate::gpu_ring::SLOTS {
    let mut v = None;
    vdev.CreateVideoProcessorOutputView(&ring.slot_texture(i), &venum, &odesc, Some(&mut v))?;
    out_views.push(v.ok_or_else(|| anyhow!("no output view"))?);
}
```

`publish_shared` (replacing `:288-336`), keeping the signature so the caller is untouched:

```rust
let Some(slot) = g.ring.acquire() else {
    // Same outcome as before (`publish` returned None here): the caller drops this picture.
    return Err(anyhow!("every shared texture is still in use"));
};
let stream = D3D11_VIDEO_PROCESSOR_STREAM {
    Enable: true.into(),
    pInputSurface: ManuallyDrop::new(Some(view)),
    ..Default::default()
};
let streams = [stream];
let r = g.vctx.VideoProcessorBlt(&g.vp, &g.out_views[slot], 0, &streams);
let [mut stream] = streams;
ManuallyDrop::drop(&mut stream.pInputSurface);
r?;
g.direct += 1;
Ok(g.ring.publish_current(slot, &self.ctx)?)
```

Notes:

* **Acquire before the blit.** Today the blit runs into `bgra` and only then does `publish` discover
  that no slot is free, so a doomed frame still pays a full blit. This order does not.
* **Fallback for the one driver risk.** If `CreateVideoProcessorOutputView` refuses a shared
  texture on some driver, keep the old `bgra` + `out_view` + `publish` path behind a
  `GpuOut::direct: bool` decided at construction, and count `copies`. That keeps today's behaviour
  (GPU frames stay on) instead of failing `GpuOut::new` and dropping a whole session to CPU, which is
  C8's failure mode. A one-line log when the fallback is taken is enough.
* No fence is added: `publish_current` already signals the ring's shared fence after the blit and
  flushes (`gpu_ring.rs:248-262`), and the compositor already waits on that value
  (`gpu.rs:5249-5291`).
* VRAM: −8.29 MB resident (`bgra`), +4 output views (no texture storage).

## 4. Lifetime

* **Who holds the slot.** `Ring::acquire` (`gpu_ring.rs:205-212`) only returns a slot whose
  `SlotGuard` has `Arc::strong_count == 1` — the ring's own reference. `publish_current` signals the
  fence and then clones that `Arc` into the `SharedFrame` (`:266-276`), so every consumer that holds
  the picture holds a reference to the slot texture and its NT handle.
* **What stops the producer rewriting a slot a consumer reads.** The strong count. While any
  `VideoFrame` (compositor cache, the receiver timeline's up to 32 pictures, a projector) holds the
  frame, the slot is not in the free set, so the VP never blits into it. That is the same invariant
  the capture rings rely on and it needs no new fence.
* **Ordering.** The blit is recorded on the decoder's immediate context by `VideoProcessorBlt`;
  `publish_current` then signals `fence_value += 1` on the same context and flushes. The consumer stages a wait on that value before its next submit, so it can
  never sample a half-written slot.
* **A consumer that arrives late.** Two cases, both safe. (a) It still holds an older frame: that
  slot stays pinned, and when it reads it, it reads the picture it was given. (b) It released and
  polls again: `latest_frame` hands it a newer picture; the old slot was only freed after the
  release, so nothing it can still name was rewritten. A consumer more than 4 pictures behind makes
  `acquire` return `None` and the picture is dropped whole — the audit's C8/L9 (b) behaviour,
  unchanged by this patch.

## 5. Counters (before → after)

Nothing in the existing `pipe/frame` line can see the Link, so the patch adds two counters to the
receiver's own stats and one line when `FERROUS_GPU_STATS=1`:

```
link gpu: vp blits 1.00/frame, slot copies 1.00/frame, direct 0.00/frame, ring 4x8.29 MB
```

Before: `slot copies 1.00`, `direct 0.00`. After: `slot copies 0.00`, `direct 1.00`. Acceptance:
`slot copies 0.00` at 60 fps for a 10-minute hardware-link run, `vp blits` unchanged at 1.00.

## 6. Tests

1. **Pixels identical, byte for byte** (`mfdec.rs`, `#[cfg(test)]`, skips with a printed note when
   `D3D11CreateDevice` finds no adapter — the tree's existing GPU-test convention):
   build a synthetic NV12 texture (a ramp in luma, two flat chroma planes), run it through both
   output paths on the same device (old: blit into `bgra` + `ring.publish`; new: blit into slot +
   `publish_current`), `CopyResource` each published BGRA texture into a staging texture, `Map`,
   and assert the two byte slices are equal. This is exact because both paths run the same
   `VideoProcessorBlt` with the same colour spaces and rects; only the destination differs.
2. **The slot is not reused while a consumer holds it**: publish once, keep the `VideoFrame` (and
   its `Arc`), fill that slot's texture with a known value, then call `publish_shared` four more
   times; assert the held slot's bytes still hold the known value and that the fifth publication
   returns the "every shared texture is still in use" error rather than overwriting. Also assert
   `ring.acquire()` never returns the held index while the frame lives.
3. **The copy is gone**: assert `GpuOut::direct` rises by one and `GpuOut::copies` stays 0 over N
   publications, plus the printed line above in the soak run.

Acceptance for the operator's run (unchanged from the audit): `pwsh -File tools/gpu-probe.ps1
-Launch` with a hardware Link and GPU frames on, before/after per-frame GPU time and frames/s;
`handoff_ms_p95` within 1 ms; no dropped frames; `slot copies 0.00`.
