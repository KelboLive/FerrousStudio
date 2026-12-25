# ANALYSIS — the per-frame copies from the program canvas to the NVENC submit

**Status:** read-only analysis of `ui/modern-shell` (2026-12-05). No `cargo`, `cmake`, `git` or
`ferrous_qt.exe` was run, and nothing was built. Every line reference below is from the tree as it
is now; every number is either arithmetic (bandwidth) or an inference from the per-engine rows that
already exist in this repo, and each inference says which measurement would confirm it.

**Question this answers:** the owner wants low 3D while recording/streaming with the preview pane
visible. Measured for one engine pid: `3D 13.0 % / VideoEncode 11.8 %`, `compose 1920x1080`,
`compose passes 1.00`, `layer draws 0.66`, `canvas copies 2.00`, `slot copies 1.00 (1 groups, 1
consumers, 1 conversions)`, `vp blits 1.00`, `encode submits 1.00`, `nv12 passes 0.00`,
`readbacks 0.00 (bgra 0.00)`, `GPU per pass: main canvas 0.02 ms`.

---

## 0. Verdict in one paragraph

Two full 1920×1080 BGRA8 surfaces are written every frame: **one into the encoder group's BGRA
slot** (the NVENC input, `gpu.rs:1612-1629`) and **one into the shared preview ring slot** (the
pane's picture, `gpu.rs:4861-4868`). The compose that produces the pixels is 0.02 ms; the two
transfers account for the rest of the 3D time. They serve two different consumers (the video
processor and the Qt pane), so they cannot be merged as copies — but the pane does not need a
*second* program-sized surface at all: it can read the encoder's slot, or be fed a pane-sized
picture at 30 fps. **The redundant copy in the common case is the second one: the full-frame write
of the program canvas into the 1080p program ring slot, once per composed frame, purely so a preview
pane of ~0.4 Mpx can sample it.**

---

## 1. One recorded frame, hop by hop (file:line, src → dst, format, size, engine)

State: one 1920×1080 program canvas, one in-process NVENC record (one conversion group, one session,
one consumer), preview pane visible on the engine shared path, damage tiling on, no BGRA/NV12
read-back, no filters.

Order within a frame — `record()` (`gpu.rs:4756`) builds one command encoder, submits once
(`gpu.rs:5021`), then hands the picture to the D3D11 conversion thread, which hands it to NVENC.

| # | counter | operation | source → destination | format / size | traffic | queue / engine | code |
|---|---|---|---|---|---|---|---|
| 0 | `compose passes 1.00` | composite render pass (clear + one quad per layer, or the B3 tiles) | layers → persistent canvas `self.target`, **or** the ring slot when the frame is a full compose with the ring live | BGRA8 1920×1080 (8.29 MB) | 8.29 MB write | wgpu's one D3D12 **DIRECT** queue → Task Manager `3D` | `gpu.rs:4756-4845`; target `gpu.rs:2898-2915` |
| 1 | `canvas copies` **+1**, `slot copies 1.00` | `copy_texture_to_texture` (a `CopyTextureRegion`/`CopyResource`-class op) | persistent canvas `self.target` → conversion group's BGRA slot `g.slots[p.slot]` | BGRA8 1920×1080 → BGRA8 1920×1080 | 8.29 read + 8.29 write | same **DIRECT** queue → `3D`; destination is a **D3D11-created** shared texture opened on the D3D12 device | `gpu.rs:1612-1629`; slot created `ferrous-nvenc/src/fabric.rs:415-448`, wrapped `gpu.rs:1339-1390` |
| 2 | `canvas copies` **+1** | `blit_canvas_to`: a render pass with one full-screen quad (`PrefixPass`) | persistent canvas `self.target` → program ring slot (`SharedCanvasRing`, `D3D12_HEAP_FLAG_SHARED`, `ALLOW_SIMULTANEOUS_ACCESS`) | BGRA8 1920×1080 → BGRA8 1920×1080 | 8.29 read + 8.29 write | same **DIRECT** queue → `3D` | `gpu.rs:4856-4869`, `gpu.rs:5220-5254`; ring `ferrous-render/src/shared.rs:354-447` |
| 2′ | *(not counted)* | same-frame alternative to #2 on a full compose: the ring slot **is** the compose target, then `copy_texture_to_texture` slot → canvas plus an empty-load "shared canvas restore" pass | ring slot → persistent canvas | BGRA8 both | 8.29 + 8.29 | same queue → `3D` | `gpu.rs:4801-4804`, `gpu.rs:4875-4911` |
| 3 | `vp blits 1.00` | `VideoProcessorBlt` (BGRA sRGB full → NV12 BT.709 limited, scaling to the output size) | BGRA slot → NV12 ring slot | BGRA8 1920×1080 → **NV12** 1920×1080 (3.11 MB) | 8.29 read + 3.11 write | the group's **own D3D11 device**, thread `gpu-convert` (`fabric.rs:399-403`, `:542-545`); `engtype_VideoProcessing` when the driver reports it, else folded into `3D` | `fabric.rs:778-832` (blit `:817`), slots `fabric.rs:894-934` |
| 4 | `encode submits 1.00` | `nvEncEncodePicture` reads the NV12 slot | NV12 slot → bitstream → muxer queue | NV12 1920×1080 | 3.11 read | NVENC on the session's own D3D11 device → `VideoEncode` (11.8 %) | `ferrous-nvenc/src/session.rs`, `ferrous-nvenc/src/encoder.rs` |

Sync between the hops, all per frame:

* the ring write and #1 are in the **same** wgpu submit;
* after the submit, `feed_encoders` stages the group's `ready` fence signal on that queue
  (`gpu.rs:1634-1640`);
* the converter thread blocks on it with `ID3D11DeviceContext4::Wait` (`fabric.rs:783-785`), does the
  one `VideoProcessorBlt`, then signals `resolved`/`free` and `Flush`es (`fabric.rs:822-829`);
* the NVENC worker waits for `resolved` before encoding; the BGRA slot is free for the render thread
  at `free` (`fabric.rs:826-827`);
* the ring slot is published with its own fence (`gpu.rs:5036-5040` → `engine lib.rs:3772-3795`) for
  the Qt device to lease.

So the frame is: **one 3D compose, two 1080p BGRA transfers on the 3D queue, one BGRA→NV12 video
processor blit, one NVENC submit** — serialised across three devices/queues by shared fences.

Which counter is which (they are easy to confuse, see `docs/archive/wip/stall/AUDIT.md:841-845`):

* `canvas copies` counts **both** #1 and #2 (`gpu.rs:1628` and `gpu.rs:4867`);
* `slot copies` counts **only** #1 (`gpu.rs:1629`, `PipelineCounters::encoder_slot_copies`,
  `gpu.rs:156-160`).

`canvas copies 2.00` + `slot copies 1.00` therefore pins the frame exactly: **1 encoder-slot copy +
1 preview-ring write, every frame**, and no second group (`1 groups, 1 consumers`).

`nv12 passes 0.00` proves the wgpu Y/UV shader conversion (`gpu.rs:4659-4714`, `:4937-4944`) is not
in this path — it belongs to the FFmpeg/CPU output; the GPU encoder converts with the video
processor instead. `readbacks 0.00 (bgra 0.00)` proves nothing reads the canvas back on the CPU.

---

## 2. What each copy is for, and whether the two can be one

### 2.1 Copy #1 (canvas → encoder BGRA slot) — the encoder's input

Why it exists: the video processor can only read a **D3D11** BGRA texture (`fabric.rs:415-448`:
`DXGI_FORMAT_B8G8R8A8_UNORM`, `BIND_SHADER_RESOURCE | BIND_RENDER_TARGET`, NT-shared), and wgpu's
canvas is a **D3D12** texture. The compositor copies canvas → slot once per conversion group per
frame (`feed_encoders`, `gpu.rs:1585-1647`). This *is* P0-2's "one canvas copy": one per group, no
matter how many sessions/outputs read it (`REBUILD-PROGRESS.md:47`, brief `:292-302`, done in
`a2eab59`).

It has a direct-compose variant, D1-B: draw the composite pass straight into the slot's view
(`gpu.rs:4726-4749`, `:4791-4797`) so the copy disappears (`encoder_direct_composes`). It is a
prototype behind `FERROUS_ENCODER_SLOT_SHARED` (`gpu.rs:752-758`) because it needs a render-target
usage on the slot wrapper (`gpu.rs:1354-1369`) and refuses several consumer shapes. See §3.

### 2.2 Copy #2 (canvas → program ring slot) — the preview's picture

Why it exists: the Qt window is a **different D3D11 device**, so the only way to show the program
picture in a pane is a shareable surface. The engine keeps a 3-slot ring of
`D3D12_HEAP_FLAG_SHARED` + `ALLOW_SIMULTANEOUS_ACCESS` BGRA8 textures at the **canvas size**
(`shared.rs:354-447`, ring size `shared.rs:272`, size taken from `self.width/height` in
`gpu.rs:957-963`). Each frame it writes one slot, publishes it with a per-consumer fence
(`shared.rs:655-709`), the shell leases it per Qt frame.

Two shapes, both one full-frame transfer:

* **tile/damage frame** (what `layer draws 0.66` + `canvas copies 2.00` indicates): the persistent
  canvas is the compose target (so B3 can keep tiles), and `blit_canvas_to` copies it into the slot
  (`gpu.rs:4856-4869`).
* **full-compose frame**: the ring slot *is* the compose target (`gpu.rs:4801-4804`), and the
  picture is copied back into the persistent canvas so the next frame can tile and so #1 has a
  source (`gpu.rs:4875-4911`, not counted).

Either way the preview costs exactly one 1080p surface write per composed frame.

### 2.3 Can the two be one?

**Not as copies.** They write two different allocations with two different protocols:

| | #1 destination | #2 destination |
|---|---|---|
| created by | D3D11 (`fabric.rs:435`) | D3D12 (`shared.rs:408-415`) |
| read by | `VideoProcessorBlt` (`fabric.rs:817`) | Qt's D3D11 device (imported texture) |
| sync | the group's `ready`/`free` fences | per-slot, per-consumer fences (`shared.rs:290-332`) |
| size | canvas (`key.input`) | canvas |

There is no single copy that lands in both. **They become one only if a consumer moves:** if the
pane samples the **encoder group's BGRA slot** (it already holds the exact program picture, on the
same adapter, in a D3D11 NT-shared texture — the Qt device is D3D11), then there is one surface, one
write, two readers, and copy #2 disappears entirely (§5, R3). That is the structural answer to
P0-2's "one canvas copy": the remaining second copy is not an encoder copy at all, it is the
preview's transport, which the P0-2 accounting never covered (`GPU-BUDGET.md:70` still lists it as
"P0-2 one canvas copy"; the brief's P0-2 is about stream+record and is done).

The other direction also works: with the pane fed elsewhere, `begin_slot_compose` becomes eligible
and #1 disappears instead (§3, §5 R4). Both copies cannot survive that trade — but they cannot both
be removed without the pane reading the encoder slot.

---

## 3. Is there a path that composes straight into the NV12 slot?

**No.** Today the only "direct" path is D1-B, and it composes into the **BGRA** slot, not NV12:

* `begin_slot_compose` (`gpu.rs:4726-4749`) picks a group slot and returns `(group, pending)`;
  `record` uses `self.encoders[group].slot_views[pending.slot]` as the composite target
  (`gpu.rs:4791-4797`), and `feed_encoders` then only stages the fence (`gpu.rs:1630-1633`).
* The NV12 ring slots are `DXGI_FORMAT_NV12` D3D11 textures (`fabric.rs:894-934`), written only by
  `VideoProcessorBlt` (`fabric.rs:817`). Nothing composes into them: the compositor's pipelines and
  canvas are BGRA8-only (`gpu.rs:2325-2330`, `gpu.rs:2908`, `shared.rs:278-284`), and D3D12/wgpu has
  no render-target path for NV12.
* The wgpu Y/UV NV12 pass exists but writes **read-back buffers**, for the FFmpeg output path
  (`gpu.rs:4659-4714`, `:4937-4944`, `:5070-5077`), not the NVENC ring.

So the best case on the NVENC path is: **compose into the BGRA slot, let the video processor convert**
(D1-B). Its cost is one BGRA→NV12 video processor blit — which is already there.

**What blocks D1-B today** (every condition, `gpu.rs:4730-4739` + `:4040-4051`):

1. `FERROUS_ENCODER_SLOT_SHARED` is off by default (`gpu.rs:756-758`, `:3016`).
2. `self.shared_live.is_some()` — **the preview ring**. This is the one condition that blocks it in
   the owner's configuration: with the pane visible, the Program ring is live every frame
   (`engine lib.rs:4605-4609`) and D1-B refuses.
3. `self.want_bgra` — a virtual camera near its send deadline, a CPU encoder, a scene transition or
   studio mode (`engine lib.rs:4356-4362`).
4. `want_nv12` — the FFmpeg/CPU encoder path (`engine lib.rs:4340-4350`).
5. `self.preview_size().is_some()` — the CPU preview read-back.
6. `self.encoders.len() != 1` — stream + record with different target profiles (the P2-1 split).
7. the group must have consumers and slot views (`gpu.rs:4741-4743`).

And one latent bug worth fixing with it: the tile-plan pre-clear at `gpu.rs:4040-4051` does **not**
check `shared_live`, so with the flag on and the preview ring live the frame loses B3 tiling *and*
still takes the copy path (D1-B then refuses at `:4731`). Enabling D1-B for real means adding the
`shared_live` term to both places, or moving the ring off the program path first.

---

## 4. If the preview consumed a dedicated pane-sized Preview ring

### 4.1 How the program ring is published for the pane today

1. `shared_on = program_ring_due && program_ring_wanted && ring exists && supported`
   (`engine lib.rs:4605-4608`); `program_ring_wanted` is `shared_wanted && ring_write_due(...)`
   (`:4432-4433`), i.e. "a window held it recently, or a keep-alive tick".
2. `compositor.set_shared_preview_live(shared_on)` (`:4609`) → `gpu.rs:1009-1011` →
   `self.shared_live = Some(CanvasTarget::Program)`.
3. `record` consumes it: `shared_slot = begin_shared_frame(Program)` (`gpu.rs:4776-4780`,
   `:1103-1124`), then either composes into the ring slot or blits into it (`:4801-4804`,
   `:4856-4869`), and `publish`es (`:5036-5040`) into `shared_last[Program]` (`:1037-1040`).
4. `engine lib.rs:4775-4777` copies that into `shared.shared_preview[Program]`
   (`publish_shared_preview`, `:3772-3795`).
5. The shell acquires via the FFI (`ferrous-engine/src/lib.rs:2228-2251`,
   `ferrous-ffi/src/preview.rs:433-470`) and releases per Qt frame.

The Preview target already exists and is structurally different, but **is used only by studio mode**:

* `CanvasTarget::Preview` — "studio mode's preview scene: composed on its own tick, never on the
  program's path" (`gpu.rs:24-29`);
* `compose_side` (`gpu.rs:5102-5133`) + `record_side` (`gpu.rs:5139-5209`): a full compose **directly
  into the ring slot** (own submit, own fences, no read-back, no effect on the program's counters);
* `preview_target_due` (`engine lib.rs:3797-3805`): `ring_ready && due && (held || !published)` — the
  "a target nobody holds must not compose" guard the Program target does **not** have;
* published at `engine lib.rs:5067-5095` (studio scene only), consumed through the same
  `publish_shared_preview` + FFI path with target `"preview"`.

### 4.2 What would disappear

If the pane leased the **Preview** target, fed by a pane-sized side render at 30 fps, and the shell
stopped requesting the Program ring for the pane:

| copy | today | after | why |
|---|---|---|---|
| #2 program-ring write | 1 per composed frame | **0** | `shared_on` false → `shared_slot = None` → no `blit_canvas_to`, no slot-as-compose-target, no copy-back (`gpu.rs:4776-4804`, `:4856-4911`) |
| #1 canvas → encoder slot | 1 per frame | **0** (with D1-B on) | `begin_slot_compose`'s `self.shared_live.is_some()` term (`gpu.rs:4731`) stops firing → the composite pass draws into the group's slot (`:4791-4797`), `feed_encoders` only signals (`:1630-1633`) |
| pane picture | 1080p blit @60 | pane-sized compose @30 | `compose_side`/`record_side` write the preview slot directly — the write *is* the compose, no canvas read |

Net: **both 1080p program transfers leave the frame**; one small shared write remains (the pane's own
slot, e.g. 814×482 ≈ 0.39 Mpx at 30 fps ≈ 9.5 % of today's ring traffic), plus the video-processor
blit and the encode, which are unchanged.

Three things block it today, all real:

1. **Ring size.** `enable_shared_target_for` allocates at `(self.width, self.height)`
   (`gpu.rs:957-963`) and the engine passes only format+consumers (`engine lib.rs:4547-4550`);
   `cfg.width/height` from the ABI (`crates/ferrous-ffi/include/ferrous.h:300-320`,
   `ferrous-ffi/src/preview.rs:56-68`) are documented as "hints" and ignored.
2. **The blit cannot scale.** `blit_canvas_to` uses `PrefixPass`, whose fragment shader is
   `textureLoad(tex, vec2<i32>(pos.xy))` — a *destination-texel* load (`gpu.rs:2271-2286`). Drawn into
   a smaller slot it would show the top-left crop, not a scaled picture. So a pane-sized ring must be
   fed either by a new sampled-quad pipeline (sampler + uv) or by a *compose* (`record_side` draws
   layer quads in normalized space and therefore scales to any target size for free).
3. **Studio mode owns the Preview target** (`engine lib.rs:5060-5095`), and the shell only speaks the
   Program target (`enginebridge.h:351-354`; `enginepreviewsource.cpp:253-254` passes `(0,0)`). The
   FFI does export the per-target calls (`ferrous_preview_shared_enable_target`,
   `ferrous_preview_shared_acquire_target`, `ferrous-ffi/src/preview.rs:291`, `:456`), so this is a
   bridge + shell change, not an ABI one.

A cheaper intermediate exists: keep the pane on the Program ring but ask for it **pane-sized and at
30 fps**. 30 fps needs no engine change at all — see §6, the diff.

---

## 5. Cost per copy, and the ranked removals

### 5.1 The two models (state which one you believe, and how to settle it)

**Bandwidth model** (what DRAM allows; the arithmetic already in `docs/archive/wip/stall/AUDIT.md:380-411`):

| copy | traffic | at 672 GB/s (peak) | at 300 GB/s (pessimistic effective) |
|---|---|---|---|
| 1080p BGRA8 transfer (read+write) | 16.59 MB | 24.7 µs | 55 µs |
| NV12 slot write | 3.11 MB | 4.6 µs | 10 µs |
| compose pass (measured) | 2.07 Mpx | 20 µs | 20 µs |

Plus fixed submit cost: a `CopyTextureRegion` on the direct queue ≈ 5–15 µs of queue time, a
full-screen render-pass blit ≈ one more compose pass (≈ 20 µs). On this model **both transfers plus
the blit are ≈ 0.06–0.11 ms/frame, i.e. 0.4–0.7 % of a 60 Hz frame** — they cannot be 2 ms.

**Calibration model** (what the per-engine rows in this repo already measured):

* `docs/archive/wip/present/AUDIT.md:15` — idle, **pane up**, no recording: **3D 6.1 %**, with
  `compose passes 1.00`, `GPU per pass: main canvas 0.02 ms`, **`canvas copies 1.00`**
  (only the ring write), `readbacks 0.00`.
  6.1 % × 16.67 ms = **1.02 ms of 3D per frame.** Subtract the compose (0.02 ms) and the shell's
  presents (the same doc's own model, `:200-206`: 0.085 ms × ~2.2 presents/frame ≈ 0.19 ms) and
  **~0.8 ms/frame is left for one 1080p ring slot write + its fence + the `ts resolves/reads 1.00`
  instrumentation.**
* The encode row: 13.0 % = **2.17 ms/frame**, with the same compose, the same ring write, plus
  `slot copies 1.00`. That leaves **~1.1 ms/frame for the encoder-slot copy** (+ anything the video
  processor's blit contributes to the 3D counter).

Two transfers × ~1 ms = **~2 ms/frame = 12 pp** — which is exactly the owner's observation ("the
~2 ms/frame must be the copies"). But it also means **each 1080p shared-surface hand-off costs
30–40× its bandwidth floor**, so the cost is **per transaction** (cross-device shared-resource
hand-off, implicit `COMMON↔RENDER_TARGET` promote/decay on an `ALLOW_SIMULTANEOUS_ACCESS`
allocation, `ID3D11DeviceContext4::Wait` on the D3D12 fence, `Flush`), **not per byte**.

**Which is right, in two runs** (each 60 s, same scene, counters in the same window):

| run | state | what it settles |
|---|---|---|
| A | 1080p60 NVENC record, pane visible, **`FERROUS_PERF_LOG` unset, Stats docks closed** (timestamps off, `gpu_timestamps_from_env`, `engine lib.rs:3807-3813`) | the production 3D % without the `ts resolves/reads` instrumentation that is part of the 13.0 % |
| B | same, **ring withdrawn** (`previewSharedDisable`, or a config with no preview) | the ring's true cost = A − B. If ~5 pp → calibration model; if ~0.3 pp → bandwidth model, and the 6.1 % row was the timestamp instrumentation, not the copy |

Also worth 15 lines as a diagnostic: replace `blit_canvas_to`'s render pass with
`copy_texture_to_texture` — the ring slot **is** `COPY_DST` (`shared.rs:442-445`), both textures are
BGRA8 on the same device, and the comment at `gpu.rs:4859-4860` ("not a COPY_DST") is stale. If 3D
falls, the blit's shader was the cost; if not, it is the hand-off itself and only removing the
transaction helps.

### 5.2 Ranked removals (1080p60, one group, pane visible, 3D 13.0 % today)

| rank | change | transfers/frame | est. ms/frame | est. 3D saving | diff size / risk |
|---|---|---|---|---|---|
| **R1** | **Preview ring at 30 fps** (`max_fps = 30`) | 2.0 → 1.5 | −0.4…−0.5 | **−2.4…−3.0 pp** → ~10.0–10.6 % | **1 line**, ABI already supports it (`ferrous.h:316-320`); no new pass; recording untouched |
| R2 | Preview ring pane-sized (needs a scaling blit pipeline, §4.2) | 2.0 (same) | −0.05…−0.2 | −0.3…−1.2 pp | ~40 lines, new pipeline; only worth it if run B shows a byte term |
| R3 | **Pane reads the encoder's BGRA slot** (no program ring write while encoding) | 2.0 → 1.0 | −0.8…−1.1 | **−4.8…−6.6 pp** → ~6.4–8.2 % | new FFI preview source + Qt import of the group slot; biggest single change that is still one surface |
| R4 | **D1-B default** (compose into the encoder slot) — only possible once the pane is off the program ring (§3), i.e. together with R3 | 1.0 → 0 | −0.2…−1.1 | −1.2…−6.6 pp | flag default + the `shared_live` gate fix (`gpu.rs:4040-4051`, `:4731`); the compose still writes a shared surface, so the saving is uncertain |
| R5 | Diagnostic: ring blit → `copy_texture_to_texture` | 2.0 | −0.02…−0.5 | −0.1…−3 pp | 15 lines; measurement, not a product decision |
| **R3 + R4** | pane on the encoder slot **and** the compose drawn into it | **0** program transfers | −1.8…−2.2 | **−11…−13 pp** → ~1–2 % | the ceiling; both of the above |

**Which single change has the largest 3D saving for the visible-preview encode case?**
**R3** — the pane sampling the surface the encoder already reads. It removes one of the two
per-frame 1080p hand-offs without changing the encoder, the video processor, the recorder or the
picture. **Which has the largest saving per line of diff? R1** — one line, ~2.4–3.0 pp, and it is
the only one whose safety does not depend on the transfer-cost question.

Why R1 only saves a quarter and not a half: the ring costs one transfer per *published* frame, and
the encoder needs its copy every composed frame, so 60 ring writes + 60 encoder copies become 30 + 60
(1.5/frame). The counters below reflect that exactly.

---

## 6. The minimal diff for the largest safe saving

### 6.1 Diff (one line, one file, no engine change)

`ui-qt/enginebridge.cpp` — `EngineBridge::previewSharedEnable` (`:4857-4868`). `max_fps` is already in
the ABI (`crates/ferrous-ffi/include/ferrous.h:316-320`, "Frames per second this target composes at;
`0` = the target's default (program: every rendered frame, preview: 30)"), already parsed
(`ferrous-ffi/src/preview.rs:248-278`) and already honoured per target by the engine's rate gate
(`engine lib.rs:4593-4603`: `frame_no % fps.div_ceil(max_fps)`), and a rate change is explicitly
live — it does not recreate the ring (`engine lib.rs:4536-4545` compares only format/consumers).

```diff
--- a/ui-qt/enginebridge.cpp
+++ b/ui-qt/enginebridge.cpp
@@ int EngineBridge::previewSharedEnable(quint32 width, quint32 height, quint32 format)
     FerrousSharedPreviewConfig config{};
     config.struct_size = sizeof(FerrousSharedPreviewConfig);
     config.width = width;
     config.height = height;
     config.format = format;
+    // GPU budget: the ring is a monitor feed, not the recording. Publishing it on every composed
+    // frame costs one full 1920x1080 shared-surface hand-off per frame -- the largest single 3D
+    // cost of a recording-with-preview session (docs/archive/wip/copies/ANALYSIS.md §5). 30 fps is the
+    // engine's own default for a preview target (crates/ferrous-engine/src/lib.rs:4597-4601) and
+    // halving the publications removes half of that copy (canvas copies 2.00 -> 1.50). The pane
+    // re-acquires the last published slot in between; the recording path never reads the ring.
+    config.max_fps = 30;
     return m_previewEnable(m_engine, &config);
```

Build cost: **one Qt rebuild, no Rust rebuild.** `ui-qt` compiles against
`crates/ferrous-ffi/include/ferrous.h` (`ui-qt/CMakeLists.txt:219`), which already declares
`max_fps`; the FFI already parses it (`ferrous-ffi/src/preview.rs:248-278`) and the engine already
honours it (`engine lib.rs:4593-4603`), so the shipped `ferrous_ffi.dll` needs no change.

Why it is safe:

* nothing in the recording path reads the ring — `feed_encoders` reads the canvas/BGRA slot only
  (`gpu.rs:1612-1626`), so the encoded packets are unchanged;
* `target_due` only skips the *publish*; on a skipped frame `shared_on` is false, `shared_slot` is
  `None`, and `record` composes into the persistent canvas exactly as it does with the ring
  disabled (`gpu.rs:4776-4804`, `:4875-4876`) — no stale canvas, no skipped tiles;
* the unheld/keep-alive logic (`ring_write_due`, `engine lib.rs:285-287`) is untouched, so a pane
  that disappears and returns cannot latch off;
* the pane's draw rate is unchanged (Qt still ticks at 16 ms); it acquires and releases the same
  generation per Qt frame (`acquire_shared_target`, `engine lib.rs:2228-2251`; the release is in
  `afterFrameEnd`), so two Qt frames can show one published slot — no protocol change;
* the only visible change is the pane's own readout (~30 fps) — no verify case asserts engine
  preview fps (`grep engineFps|sharedPreview.fps`: only `StatusBar.qml:25-26` prints it).

If the owner will not take a 30 fps preview, the same saving needs a second compose at pane size
(§4), which is not minimal; the honest fallback is R5 (diagnostic) followed by R3.

### 6.2 Parity test (recorded clip)

The ring is not in the encode path, so **the recording must be pixel-identical**; the test proves the
diff did not disturb the encoder and that the pane still shows the program.

1. Deterministic source so two runs are comparable: a media source (same file, looped, same start),
   no desktop capture, 60 s, 1920×1080p60, NVENC H.264 CQP 20, P6, keyframe 2 s, B-frames 2.
2. Record `before.mkv` (HEAD), apply the diff, rebuild the Qt shell only, record `after.mkv`.
3. Bit-identity first:
   `certutil -hashfile before.mkv SHA256` vs `after.mkv` — must match (the ring is not read).
4. If they differ for any reason (encoder non-determinism), compare instead of trusting hashes:
   `ffmpeg -i before.mkv -i after.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -`
   → **SSIM 1.000000, PSNR inf**; and `ffmpeg -i before.mkv -i after.mkv -lavfi "[0:v][1:v]libvmaf" -f null -`
   → **VMAF ≥ 99.9** (should be identical).
5. Preview parity: a clock/seconds overlay on the scene; screenshot the pane before/after at the same
   second — same content, no frozen or torn frame, pane readout ≈ 30 fps, no
   `[texture] consumer AcquireSync(1) timed out`, no `[engine-preview] shared ring stalled`.

### 6.3 Counters that must move (60 s, same scene, `FERROUS_PERF_LOG=1` + Stats dock)

| counter | before | after | note |
|---|---|---|---|
| `canvas copies` | **2.00** | **1.50** | 0.50 ring writes + 1.00 encoder copy (1.00–1.50 if some published frames take the full-compose path instead of the tile blit; 1.50 in the scene that measured 2.00) |
| `slot copies` | 1.00 | 1.00 | encoder path untouched |
| `encoder groups / consumers / conversions` | 1 / 1 / 1.00 | 1 / 1 / 1.00 | |
| `vp blits` | 1.00 | 1.00 | |
| `encode submits` | 1.00 | 1.00 | |
| `compose passes` | 1.00 | 1.00 | |
| `layer draws` | 0.66 | 0.66 | the rate gate does not disable tiling |
| `readbacks (bgra)` | 0.00 | 0.00 | |
| `nv12 passes` | 0.00 | 0.00 | |
| `encoder direct composes` | 0.00 | 0.00 | D1-B still off |
| `perf: fps / missed` | 60.0 / 0 | 60.0 / 0 | |
| `GPU per pass: main canvas` | ~0.02 ms | ~0.02 ms | the compose is not what changes |
| **3D (per pid)** | **13.0 %** | **10.0–10.6 %** | target; ≥ 1.0 pp drop is the pass bar |
| **VideoEncode (per pid)** | **11.8 %** | **11.8 % ± 0.2** | must not move |
| VRAM | unchanged | unchanged | no ring/slot resize |

Stop condition: if `canvas copies` does not fall to ≤ 1.50 (it is 1.50 on the tile-blit scene that
measured 2.00), the rate gate is not reaching the ring (check `[shared-preview-stats] fps=` and that
the config carried 30); if 3D does not drop ≥ 1.0 pp, the calibration model is wrong — run §5.1's
A/B (ring withdrawn, timestamps off) before touching anything else.

---

## 7. Report line

> Of the two `canvas copies` per recorded frame, **one** is the encoder's BGRA slot (the video
> processor's input, `gpu.rs:1612-1629`) and **one** is a 1080p write into the shared preview ring
> (`gpu.rs:4861-4868`) that exists only so a ~0.4 Mpx pane can sample the program picture — and
> with the preview visible the ring is also what keeps D1-B from composing straight into the slot
> (`gpu.rs:4731`); the compose itself is 0.02 ms, so the ~2 ms of 3D is these two per-frame
> shared-surface hand-offs, not pixels. Minimal diff: `ui-qt/enginebridge.cpp` `config.max_fps = 30`
> (the ABI and the engine rate gate already support it) → `canvas copies 2.00 → 1.50`, 3D
> 13.0 % → ~10.0–10.6 %, recording bit-identical. The largest single change is R3 (pane samples the
> encoder's slot: one surface, one write, −4.8…−6.6 pp), and R3 + D1-B removes both transfers.
