# Renderer micro-audit: what is left that does not change the picture

> **Ported from `main` (`32e0df6`), 2026-12-09.** Written against `perf/gpu-budget` `15d7601`,
> which is merged here and has moved a long way. Some ranked items are in this tree: M1 (Lanczos
> weights are evaluated once per column, not per tap - the `kernel_sample` comment counts 6 kernel
> evaluations / 12 `sin`, not 36/72), M2 (`layer_binds` are kept while their texture is alive, not
> just one frame) and the bind-cache part of P0-8. M3, M5, M6, M9-M11 and the §7.2 shader items
> were not re-checked; read the code before treating any of them as open. §2's per-pass inventory
> and §8's "already optimal" list are snapshots - `AUDIT-GPU-PASSES.md` §1 is today's pass list and
> `AUDIT-CPU.md` §2 is today's allocation count (both authoritative), while this document remains
> the micro, per-draw/per-fragment view. Its row 15 is right: timestamps are opt-in.

**Status:** audit of `perf/gpu-budget` at `15d7601`. No production code was changed for this
document; it is a pass/shader-level reading of `crates/ferrous-render/src/{gpu,gpufx,lib,transitions,filters}.rs`
plus the WGSL that lives inline in those files.

**What this is not:** the large changes (a texture-first program frame, a canvas ring, GPU
transitions, nested scenes as textures, one NV12 conversion fanned out to encoders) are in
[TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) and are only referenced here, never re-argued.
This document is the small stuff: work that is done per frame, per pass, per draw or per fragment
and that can be removed without a pixel moving.

**Numbers:** the measured baselines are the existing harness ([OBS-WINS.md](OBS-WINS.md),
[STREAM-PATH.md](STREAM-PATH.md) §4.1) on the reference machine (RTX 4070 Ti SUPER, D3D12,
`--release`). Anything marked `est.` is an estimate from bytes moved and pass counts, not a
measurement. I could not re-run the harness in this worktree (`tract-linalg`'s build script fails on
a missing file in this registry cache), so no number here is newly measured.

---

## 1. The reference composition

Everything below is quantified against one frame, so percentages mean something:

| | |
|---|---|
| canvas | 2560×1440 BGRA8 = **14.7 MB** |
| layers | 10, each full-canvas, `scale = 1`, `Normal` blend, no filters, static BGRA sources |
| read-backs | BGRA (14.7 MB), preview at 360 wide (292 KB) on a *separate* device |
| NV12 | one output geometry at 1920×1080 (scaled conversion) |
| timers | off (`FERROUS_GPU_STATS` unset), no in-process encoders |

Measured for that shape (OBS-WINS harness): **1.834 ms** with the BGRA read-back, **0.168 ms** for
the same 10 layers without it. Read-back isolated: **2.33 ms** at 1440p, 1.58 ms at 1080p
(5–6 GB/s effective, STREAM-PATH §4.1). So on the current design ~91 % of a program frame is the
read-back and ~9 % is everything else. The micro-wins below are therefore ranked on two axes:
share of the full frame, and share of the *no-read-back* composition (the shape the renderer takes
when `set_bgra(false)` is used and only NV12/encoders consume the picture — a real production path
for streams).

**Cross-cutting fact used throughout:** one synchronous `submit → poll(Wait) → map` round trip
costs about **0.1 ms of wall time** regardless of how little GPU work is inside it. Evidence: the
auxiliary preview path (a 73k-pixel pass plus a 292 KB copy) measures **0.330 ms**, of which the
composite is ~0.17 ms. Removing a submit from a frame is therefore worth ~0.05–0.1 ms even when the
work it carried is negligible.

---

## 2. Per-pass inventory

Formats and sizes are for the reference composition. "bytes" is read + written by the pass; the
first figure is its dominant term.

| # | pass | code | draws | target (fmt, size) | bytes touched | est. cost |
|---|---|---|---|---|---|---|
| 1 | composite | `gpu.rs:2532-2561` | 1/layer | `Bgra8Unorm` 2560×1440 | 14.7 MB clear + 14.7 MB read + 14.7 MB blend-write **per layer** | 0.168 ms for the whole 10-layer composition (measured, incl. clear and submit); ~10.7 µs per extra full-canvas layer (measured, 10→20 layers: 0.168→0.275 ms) |
| 2 | NV12 source convert | `gpu.rs:1903-1942` | 1/frame/source | `Bgra8Unorm` layer size | 5.5 MB read (R8 + Rg8 planes) + 14.7 MB write | 30–50 µs `est.` |
| 3 | filter pass | `gpufx.rs:610-629` | 1/live op/layer | `Bgra8Unorm` layer size | 14.7 MB read + 14.7 MB write | ~50 µs per 1440p pass (measured: 0.139→0.191 ms for one) |
| 4 | NV12 out, luma (direct) | `gpu.rs:4414`, shader `3863` | 1 | `R8Unorm` 2560×1440 | 14.7 MB read (sampled) + 3.7 MB write | 20–30 µs `est.` |
| 5 | NV12 out, chroma (direct) | `gpu.rs:4414`, shader `3868` | 1 | `Rg8Unorm` 1280×720 | 14.7 MB read (bilinear 2×2) + 1.8 MB write | 15–25 µs `est.` |
| 6 | NV12 out, horizontal (scaled) | `gpu.rs:4440`, shader `3943` | 1 | `Rgba8Unorm` 1920×1440 | ~3 taps/px over 14.7 MB src + 11 MB write | 30–40 µs `est.` |
| 7 | NV12 out, luma (scaled) | `gpu.rs:4441`, shader `3948` | 1 | `R8Unorm` 1920×1080 | 3 taps/px over 11 MB + 2 MB write | 15–25 µs `est.` |
| 8 | NV12 out, chroma (scaled) | `gpu.rs:4442`, shader `3954` | 1 | `Rg8Unorm` 960×540 | 4×3 taps/px over 11 MB + 0.5 MB write | 15–25 µs `est.` |
| 9 | BGRA read-back | `gpu.rs:2566-2586` | — | buffer → `Vec` | 14.7 MB DMA + 14.7 MB memcpy | **1.66 ms** (derived from the two harness rows; 2.33 ms isolated per STREAM-PATH §4.1) |
| 10 | NV12 read-back | `gpu.rs:4136-4165` | — | 2 buffers → `Vec` | 3.1 MB DMA + 3.1 MB memcpy (1080p) | ~0.6 ms `est.` (STREAM-PATH) |
| 11 | preview (read-back device) | `gpu.rs:3437-3453`, `3410-3433` | 1 | `Rgba8Unorm` 360×203 | ≤16 bilinear taps/px over a 14.7 MB source, 292 KB write + 292 KB copy | 10–20 µs `est.` |
| 12 | preview (window device) | `gpu.rs:3435-3455` | 1 | `Rgba8Unorm` 360×203 | same minus the copy | 10–20 µs `est.` |
| 13 | auxiliary preview | `gpu.rs:3697-3738` | 1 | `Rgba8Unorm` out_size | taps² `textureLoad`s/px + copy | 0.330 ms for the whole call (measured) |
| 14 | encoder feed | `gpu.rs:700-714` | — | slot texture | 14.7 MB GPU→GPU copy **per encoder** | 20–40 µs `est.` per encoder |
| 15 | timestamp resolve | `gpu.rs:2641-2649` | — | 16 B + 16·n | 2 `resolve_query_set` + 2 tiny copies | gated off by default (`gpu.rs:1037-1044`) |
| — | transitions | `transitions.rs` | **none** | — | CPU BGRA blend, 2 reads + 1 write of 14.7 MB | 1.6 ms fade / 2.1 ms luma wipe at 1440p (measured) |

### 2.1 Counts for one reference frame

| | composite | NV12 out | preview | total |
|---|---|---|---|---|
| render passes | 1 | 3 (scaled: h, y, uv) | 1 | 4–5 |
| draws | 10 | 3 | 1 | 13–14 |
| `set_pipeline` calls | 1 (all layers `Normal`) | 3 | 1 | 4–5 |
| bind groups bound | 10 | 1 (shared by y+uv) | 1 | 12 |
| bind groups **created** | 10 (see M2) | 0 (pooled) | 0 | ≥10 per frame |
| uniform writes | 1 `write_buffer` (10×256 B) | 0 | 0 | 1 |
| clears | 1 (`Color::BLACK`, a = 1) | 0 (`Load`) | 0 (`Load`) | 1 |
| copies | 1 BGRA + 1 preview | 2 planes | — | 4 |
| command encoders / submits | 1 / 1 | (same encoder) | (same) | 1 / 1 |
| barriers | composite→copy, composite→y, composite→preview | — | — | 3 read-after-write |

Add one submit when the scene has an NV12 *source* (`gpu.rs:1942`) and one when it has filters
(`gpu.rs:2235-2237`); add one submit **and one wait per geometry** when the engine asks for NV12
through `convert_nv12_for` (`gpu.rs:2470-2495`, engine `lib.rs:3187-3193`).

---

## 3. Texture formats and sampling

| surface | format | why it is right | micro-cost note |
|---|---|---|---|
| canvas `target` | `Bgra8Unorm` | the read-back byte order and the NVENC slot format; no shader swizzle | none |
| source textures | `Bgra8Unorm` | CPU frames are BGRA | none |
| NV12 *source* planes | `R8Uint` / `Rg8Uint` | 1 + 1 B/px upload, read with `textureLoad` in integer math that is byte-equal to the CPU converter (`gpu.rs:891-916`) | optimal; do not add a sampler here |
| filter targets / LUT / mask | `Bgra8Unorm` / `Rgba32Float` / `R32Float` | LUT is 32-float because `.cube` is; the mask is f32 model output (`matte.rs:21-25`) | LUT is 16 B/texel but tiny (33³ = 144 KB) |
| NV12 *output* planes | `R8Unorm` / `Rg8Unorm` | renderable, 1 and 2 B/texel | optimal |
| scaled-NV12 intermediate | `Rgba8Unorm` | 8 bits matches the CPU converter's between-pass quantisation (`gpu.rs:4268-4281`) | 11 MB at 1080p; see P4 |
| preview | `Rgba8Unorm` | egui's own order; no CPU swizzle | optimal |
| sRGB | **none anywhere** | deliberate: straight-alpha "over" in gamma space matches the CPU compositor | do not add sRGB views |

Sampling: the composite uses one shared `Linear`/`ClampToEdge` sampler (`gpu.rs:1318-1324`) and
`textureSampleLevel(..., 0.0)` for the bilinear path (`gpu.rs:148`), so no derivatives are taken
inside a branch. The NV12 conversion, aux preview and scaled NV12 paths use `textureLoad` only
(no sampler, exact match to the CPU reference). Mips: none, and that is correct — every source is
a fresh frame, and the shrink grid is capped at 8×8 (`gpu.rs:65`), so a mip chain would cost a pass
per frame to save taps on a minority of pixels.

---

## 4. State, caches, allocations

| object | where | lifetime | verdict |
|---|---|---|---|
| layer bind groups | `gpu.rs:2295-2332` | **one frame only** (`retain(*used == frames)`, line 2332) | waste → **M2** |
| layer UBO | `gpu.rs:1364-1366`, grows `2239-2243` | session, dynamic offsets | optimal |
| filter bind groups | `gpufx.rs:146-148`, `311` | two frames (`frame - *used <= 1`) | optimal (and the model M2 should copy) |
| filter UBO | `gpufx.rs:264-267`, `317-324` | session, dynamic offsets, one write per `run` | optimal |
| filter targets | `gpufx.rs:331-358`, capped at 12 (`308`) | 2 frames | a chain of >12 live passes re-creates targets every frame — edge case, worth a larger cap |
| source textures | `gpu.rs:1731-1750` + `spare` (4, `gpu.rs:983-988`) | per frame buffer identity | optimal |
| NV12 source sets | `gpu.rs:1804-1849` + `spare_yuv` (4) | " | optimal |
| per-frame bind group for an NV12 source | `gpu.rs:1889-1902` | created on every uploaded frame | waste → **M4** |
| preview texture / buffer | `gpu.rs:3299-3407`, `2624-2634` | per size | optimal |
| aux preview texture / buffer | `gpu.rs:3578-3695` | per output size | optimal |
| NV12 output pool | `gpu.rs:2962-3067` (4 keys × 2 slots, aged 8 frames) | per geometry | optimal |
| NV12 byte buffers | `gpu.rs:2752-2762`, cap 6 (`2868`) | recycled by `Arc` count | optimal |
| read-back slots | `gpu.rs:2915-2935` (2, pipelined) | session | optimal |
| per-frame `Vec`s | `gpu.rs:2127` (`regions`), `2146` (`keys`), `2208` (`views`), `2245-2246` (`staged`, `bind_groups`), `2398` (`nv12_protected`); `lib.rs:779` (`areas`), `lib.rs:789-797` | one frame | 8–12 allocations/frame → **M9** |

Row padding / copy sizes: `padded_row` (`gpu.rs:1342-1343`) equals the tight row for 2560 and 1920
(10240/7680 are multiples of 256), so `collect` takes the single-`extend_from_slice` fast path
(`gpu.rs:2804-2805`) and the per-row loop only runs for odd widths. NV12 rows are padded
(`y_row = ceil(w/256)*256`, `gpu.rs:4242`) — 1920 becomes 2048 — which is forced by
`COPY_BYTES_PER_ROW_ALIGNMENT`; `copy_nv12_planes` (`gpu.rs:3233-3253`) then does one memcpy per
row (1080 + 540 calls, ~10 µs of call overhead). Nothing to win there.

---

## 5. Clears, barriers, waits

* The **only** clear is the canvas (`gpu.rs:2539`, and the auxiliary composite at `2020`). Every
  full-quad pass uses `LoadOp::Load` via the `OVERWRITE` const (`gpu.rs:1016-1018`), asserted by
  `overwrite_passes_load_instead_of_clearing` (`gpu.rs:5793`). Already done; **do not re-open
  except for M11** (the clear is only redundant when the bottom layer covers the canvas).
* `Color::BLACK` clears with **a = 1.0** (verified in `wgpu-types-30.0.2`), and the canvas alpha
  blend is `Zero/One` (`gpu.rs:231`), so the canvas alpha is 1 forever after the first clear. That
  is what makes M11 possible *and* what makes it wrong on frame 1 (a `Load` on a zero-initialised
  texture would leave alpha 0).
* Barriers are all genuine read-after-write between passes (composite → copy / NV12 / preview).
  There is no redundant transition to remove.
* Fences: `wait_for_capture` (`gpu.rs:1606-1647`) stages one queue wait per shared frame; that is
  the zero-CPU-wait design and is already better than a CPU wait. `map_async` + `poll` is 1 poll
  for the submission plus a bounded spin for the map callbacks (`gpu.rs:3166-3190`); with
  pipelining the poll returns immediately.
* `discard_pending` (`gpu.rs:2094-2098`) on every non-pipelined composition is a real wait, but it
  only runs when the engine took the waiting path deliberately (transition, studio preview, a
  Scene-target Link, multi-geometry NV12: engine `lib.rs:2970-2976`).

---

## 6. Shader micro-cost

| shader | per-fragment cost | verdict |
|---|---|---|
| composite `fs` (`gpu.rs:138-175`) | 2 derivatives + a uniform `switch`; 1 bilinear tap in the common path | optimal |
| `shrink_sample` (`gpu.rs:59-80`) | n×n with n = ceil(r) ≤ 8, premultiplied | optimal (bounded by footprint) |
| `kernel_sample` (`gpu.rs:112-135`) | **36 weight evaluations per pixel for Lanczos**, each with two `sin`, *plus* the `cubic_w` arm of the `select` | **M1 — the worst per-fragment cost in the renderer** |
| filter chain (`gpufx.rs:55-106`) | 1 `textureLoad` + a uniform-branched `if/else` chain; colour correction does 3 `pow`/px (`:72`), chroma key 2 `pow`/px (`:66-67`), LUT 8 `textureLoad`/px (`:40-50`) | see P1/P2/P3 |
| preview (`gpu.rs:3281-3295`) | `textureDimensions` + up to 16 taps | fine at 73k px (see M-note below) |
| aux preview (`gpu.rs:3558-3574`) | taps² `textureLoad` + `round` | exact by design; fine |
| NV12 source (`gpu.rs:904-915`) | integer BT.709, 2 loads | optimal |
| NV12 direct output (`gpu.rs:3863-3874`) | 1 `textureSample` each | luma could be `textureLoad` → **M8** |
| NV12 scaled (`gpu.rs:3918-3963`) | separable tap loops from storage buffers, no sampler | `fs_uv` recomputes 4 columns → P4 |

`textureDimensions` survives only in the preview shader (`gpu.rs:3282`); the layer and filter
shaders already take their sizes from the uniform (`gpu.rs:24`, `gpufx.rs:22`). At 73k invocations
that is not worth a change — noted so it is not "found" again.

Branching: all shader branches key off uniforms (kind, blend, filter mode, rotate), so they are
warp-coherent. `discard` is never used; alpha is shaped in the shader and combined with fixed-function
blending (`gpu.rs:192-245`), which is the cheapest form. Overdraw is inherent (each layer is a quad
over the canvas) and offscreen layers/zero-opacity/zero-size layers are culled before any draw
(`lib.rs:287-330`, `gpu.rs:766-796`).

---

## 7. Ranked micro-wins

Percentages are against the reference frame: **`% frame`** = of 1.834 ms, **`% GPU`** = of the
0.168 ms no-read-back composition.

### 7.1 Safe / exact (the picture cannot move)

| id | win | where | expected | effort | risk |
|---|---|---|---|---|---|
| **M1** | Hoist the separable kernel weights out of the inner loop of `kernel_sample`; branch once on the uniform `lanczos` instead of `select`ing per tap | `gpu.rs:112-135`, `88-109` | 36 → 6 weight evaluations per axis, i.e. up to **6× fewer transcendentals** per fragment for Lanczos (84 `sin` → ~24) and 3× fewer `cubic_w` for bicubic. ~0.1–0.3 ms per 1440p Lanczos layer `est.` = **6–16 % frame** when that filter is on a full-canvas layer, 0 % otherwise | S | none — same expression per tap, bit-exact. Verify byte equality against the current build on a fixed input (and keep `bicubic_and_lanczos_are_sharper_than_bilinear`) |
| **M2** | Keep `layer_binds` for **two** frames instead of one (`frame - *used <= 1`), as `Fx` already does | `gpu.rs:2332`, cf. `gpufx.rs:311` | one bind group + hash insert per drawn layer per frame (10/frame) removed for every layer whose texture is stable across frames — i.e. the static ones, which are the majority; ~10–30 µs CPU `est.` = **0.5–1.5 % frame**, **6–18 % GPU** | S | low — pins each view one extra frame, the same trade `Fx` ships; add a test like `filter_bind_groups_are_reused_across_frames` (`gpu.rs:5764`) |
| **M3** | One command encoder per composition: fold the NV12-source conversion (`gpu.rs:1903-1942`) and the filter encoder (`gpu.rs:2207-2237`) into the encoder `record` makes (`2530`) | `gpu.rs:1903`, `2207`, `2530` | 1–2 fewer `submit`s per frame when the scene has an NV12 source and/or filters; ~0.05–0.1 ms `est.` per removed round trip = **3–6 % frame** | M | low — ordering is already queue-ordered; `prepare` must hand its encoder to `record`/`compose_auxiliary_preview` |
| **M4** | Cache the NV12-source bind group on the `YuvSet` (its views are stable) instead of creating one per uploaded frame | `gpu.rs:1889-1902` | 1 bind group/frame/source saved; ~5 µs `est.` | S | none |
| **M5** | Batch multi-geometry NV12 conversions: one encoder, one submit, **one** wait for all requested geometries (`convert_nv12_for` in a loop does one of each per geometry) | `gpu.rs:2451-2524`; engine `lib.rs:3187-3193` | removes one submit+wait per extra geometry: ~0.1–0.3 ms of the measured 2.43 ms multi-geometry path = **5–12 % of that path** | M | low — same bytes, just submitted together; new API (`convert_nv12_all`) instead of a per-geometry call |
| **M6** | Let an offscreen layer with *point* filters be culled: `layer_contributes` keeps any filtered layer, so an **offscreen live** filtered source (a webcam or browser layer dragged off the canvas) never lets the memo hit — its frame buffer changes every tick, so the whole scene is re-composed and read back every tick with nothing on screen changing | `lib.rs:298` (docs at `278-286`); `Scroll` is the only filter that can move pixels outside the layer box | the whole composition and its read-back eliminated for such scenes: up to **100 % frame** per tick | S | low; exact for ChromaKey / ColorCorrection / Lut / Matte (none can paint outside the layer's rect, and the GPU quad is exactly that rect, `gpu.rs:2263-2265`), keep the exemption only for `Scroll` |
| **M7** | `AuxPreviewPass::read`: single memcpy when `row == line`, and stop zero-filling the output before overwriting every byte | `gpu.rs:3766-3774` | ~10–20 µs `est.` of the 0.330 ms aux path = **3–6 % of that path** | S | none; mirrors the fast path `collect` already has (`gpu.rs:2804`) |
| **M8** | Direct NV12 luma pass: `textureLoad` instead of `textureSample` (it is 1:1, so bilinear is identity) | `gpu.rs:3863-3866` | <1 % of the conversion; ~5–10 µs `est.` | S | none — physically the same texel; gate on `nv12_same_size_output_is_byte_identical` (`gpu.rs:4981`) |
| **M9** | Reuse per-frame scratch (`regions`, `keys`, `views`, `bind_groups`, `staged`, `nv12_protected`, `areas`) instead of allocating them every composition | `gpu.rs:2127,2146,2208,2245-2246,2398`; `lib.rs:779,789` | 8–12 allocations/frame → 0; ~3–8 µs `est.` | S | none |
| **M10** | Size-aware `Scroll` identity: `dx.round() % w == 0 && dy.round() % h == 0` is a copy (the size is only known in `Fx::run`, which has it) | `filters.rs:380`, `gpufx.rs:515-517` | a full layer pass skipped when a scroll wraps an exact period | S | none — the wrap maths already lands on the identity |
| **M11** | Skip the canvas clear when the bottom drawn layer provably covers the canvas opaquely (1:1, no crop, opacity 1, `Normal`, source alpha all 255) | `gpu.rs:2539`, note at `1016-1018` | the 14.7 MB fill gone: ~10–25 µs `est.` = **0.5–1.5 % frame**, **6–15 % GPU** | M | medium — needs a *cheap* opacity signal (a per-alpha scan per frame would cost more than the clear; NV12 sources are always opaque, BGRA needs a producer flag or a verdict cached at upload) and must keep one real `Clear` before the first `Load` (alpha is 1 only after a clear) |

Ordering recommendation: **M1, M2, M6, M4, M7, M8, M10, M9** first (each S, each droppable on its
own), then **M3** and **M5** (both touch the submit topology), then **M11** if a frame-level
opacity bit is acceptable.

### 7.2 Needs a PSNR/SSIM gate

| id | win | where | expected | effort | risk |
|---|---|---|---|---|---|
| **P1** | Colour correction: replace 3 `pow`/px with a 256-entry tone-curve table, exactly as the CPU filter already does (`filters.rs:162-167` folds gamma + contrast + brightness into one table) | `gpufx.rs:72-73` | ~10 µs per 4K filtered layer `est.`; should *improve* GPU/CPU parity, but the table + f32 curve can differ by 1 LSB | M | low; `gpu_color_correction_matches_cpu` (`gpu.rs:5623`) plus PSNR ≥ 50 |
| **P2** | Chroma key: `pow(x, 1.5)` → `x * sqrt(x)` | `gpufx.rs:66-67` | ~5 µs per 1440p layer `est.` | S | ≤1 LSB drift vs the CPU's `powf(1.5)`; `gpu_chroma_key_matches_cpu` tolerance |
| **P3** | LUT: 8 `textureLoad`/px → 1 hardware-trilinear `textureSample` on an `Rgba16Float` 3D texture | `gpufx.rs:40-50`, `194-201` | 8× fewer fetches on a rare filter; also halves the LUT's 144 KB | S/M | 16-bit-float LUT precision; measure on a colour-bar ramp |
| **P4** | Scaled NV12: have the vertical pass write the filtered RGB once and let `fs_uv` average 2×2 from it, instead of four tap loops per chroma pixel | `gpu.rs:3930-3963` | ~8 fewer tap loads per chroma px against one 8.3 MB write: **20–30 % of the scaled conversion** `est.` (~0.02–0.03 ms at 1080p) | M | adds one 8-bit rounding step before the chroma average; the existing scaled-NV12 test allows PSNR ≥ 45 (`gpu.rs:5299`) |
| **P5** | Lanczos: replace the two `sin` in `lanczos_w` with a cos-difference identity | `gpu.rs:99-109` | halves the `sin` count M1 leaves behind | S | rounding change in every Lanczos sample |

Not proposed: `R32Float` → `R8Unorm` for the matte mask (`gpufx.rs:423`). The mask is model output
in f32 (`matte.rs:21-22`), it is 147 KB, and quantising it would change soft edges for no measurable
gain.

---

## 8. Already optimal — please don't re-litigate

Each of these was checked and is the right answer on this branch:

1. **Identity filter passes are skipped** (`gpufx.rs:515-517`), measured 2.05× on a 4-pass chain
   (`bench_identity_filters_1440p`, `gpufx.rs:927-997`), and on the CPU path too (`lib.rs:140-151`,
   `5ab7e05`).
2. **One pipeline for all filter kinds** (`gpufx.rs:212`, uniform `kind`): a chain of mixed filters
   causes **no** pipeline switches. Only the composite switches, once per blend-mode change, in
   z-order (`gpu.rs:2553-2557`) — sorting by blend mode would change the picture, so it stays.
3. **Dynamic-offset UBOs** for layers (`gpu.rs:2303-2310`, one `write_buffer` per frame at `2328`)
   and filters (`gpufx.rs:579-585`, one per `run`).
4. **`LoadOp::Load` for every full-quad pass** (`gpu.rs:1016-1018`), asserted by a test.
5. **Timestamps are opt-in** (`gpu.rs:1037-1044`, `set_timings` at `1429-1456`); off means no
   query set, no resolve, no map.
6. **Sizes come from uniforms** in the layer and filter shaders (`gpu.rs:24,186-188`;
   `gpufx.rs:22`).
7. **Only the BGRA read-back the frame actually needs** (`want_bgra`, `lib.rs:689`, `gpu.rs:2563`),
   and only the NV12 geometry asked for (`set_nv12_size`, the pool).
8. **BGRA read-back is one `copy_texture_to_buffer` + one memcpy** for the common canvas widths
   (`gpu.rs:2566-2586`, `2794-2810`). The remaining 1.66 ms is PCIe plus the mandatory copy into
   the frame's `Vec`; the only way past it is a texture-valued frame (TEXTURE-FIRST-FRAME §2).
9. **Pipelined read-back** (two slots, one frame late) and the **auxiliary slot** that never drains
   the program frame (`gpu.rs:2067-2091`, `1976-1986`; engine `lib.rs:3202-3205`).
10. **Preview drawn as a texture on the window's device** — no read-back at all (`gpu.rs:2595-2610`),
    and only the preview-sized buffer otherwise.
11. **Preview and shrink grids capped** at 4×4 / 8×8 with an early-out at r ≤ 1.25
    (`gpu.rs:3285`, `59-80`).
12. **Offscreen/unpaintable culling before the memo and before any upload** (`lib.rs:287-330`,
    `gpu.rs:766-796`), including `nv12_region` for a partially visible NV12 picture with a
    "worth ≥20 % of the pixels" threshold (`gpu.rs:801-846`).
13. **Bounded pools everywhere**: 4 spare textures + 4 spare NV12 sets (aged 300 frames,
    `gpu.rs:980-1014`), 6 NV12 byte buffers (`gpu.rs:2868`), 4 NV12 geometries × 2 slots aged 8
    frames (`gpu.rs:3060-3067`), 8 memo entries (`lib.rs:1001`).
14. **No sRGB views, gamma-space blending** — matches the CPU compositor exactly; adding sRGB would
    change every blend.
15. **One GPU→GPU copy per in-process encoder** (`gpu.rs:700-714`): NVENC registers the surface it
    encodes from, so this copy is inherent (TEXTURE-FIRST-FRAME §3.8 covers sharing the *conversion*,
    not the copy).
16. **Transitions are CPU and already scratch-reused** (`transitions.rs:92-126`, `frame_into`), with
    the luma map cached (`transitions.rs:376-400`) and the blend parallelised per 4 KB chunk. At
    1440p a fade is 1.6 ms and a wipe 2.1 ms, i.e. inside a 60 fps budget for the ~1 s it runs.

---

## 9. Transitions (CPU) — the one exact win left

Transitions have **no GPU pass**: the engine composes the scene, reads it back as BGRA, blends on
the CPU into a reusable scratch buffer, and (with a GPU encoder attached) recomposes the blend. So
there is nothing to save in pass structure here, and the GPU blend belongs to TEXTURE-FIRST-FRAME
§3.5/stage 4.

What is left is one kernel:

* `shifted_into` (`transitions.rs:56-90`, used by **Swipe** and **Slide**) walks every output pixel
  with three bounds branches and a 4-byte `copy_from_slice`. Each output row is at most *two*
  contiguous spans (one from the incoming canvas, one from the outgoing), plus a black fill outside
  both. Rewriting it as a row-letterbox of `copy_from_slice` spans produces the identical bytes and
  removes ~14.7 M branch pairs at 1440p — `est.` 3–5× faster than the current scalar loop, which
  would matter because these kinds run for a whole second and the render thread is also doing the
  synchronous compose during them. Effort S, exact, no quality gate.
* `blend_into`/`blend_color_into`/`luma_mix_into` (`transitions.rs:17-42`, `340-374`) are already
  chunked and parallel; a per-`u32` (4-channel) rewrite cannot be bit-exact in stable Rust, so leave
  them.

---

## 10. Owned elsewhere (listed so this document is not read as a gap)

| thing | owner |
|---|---|
| the BGRA read-back itself, canvas ring, texture-valued frames | TEXTURE-FIRST-FRAME §2, stage 1 |
| GPU transitions (Fade/FadeToColor/Slide/Wipe) | §3.5, stage 4 |
| nested scenes rendered into a private texture | §3.6, stage 5 |
| multiview composed at thumbnail size | §3.4, stage 2 |
| source projector as a viewport blit | §3.3, stage 2 |
| one NV12 conversion fanned out to encoders / NVENC geometry | §4, stage 3 |
| readback-on-demand policy object (`ViewRequest`) | §2.5 |

One thing that is *not* in either document and is not a micro-win: the engine disables pipelining
for the whole duration of a transition (engine `lib.rs:2970-2976`), so every transition frame pays a
synchronous compose + read-back + wait (~1.8 ms at 1440p) before the 1.6 ms CPU blend, and the first
pipelined frame afterwards re-primes by composing twice (`gpu.rs:2082-2089`). That is a design
consequence of blending on the CPU, not an oversight — it disappears with GPU transitions.

---

## 11. How to verify any of this

The existing harness is the right place; add a row per item rather than a new benchmark:

```powershell
# composition, filters (incl. the identity-filter and Lanczos cases), transitions
cargo test -p ferrous-render --release --test perf_obs -- --ignored --nocapture --test-threads=1
# auxiliary preview, scaled NV12, multi-geometry NV12
cargo test -p ferrous-render --release --test perf_obs_after -- --ignored --nocapture --test-threads=1
```

Correctness gates that already exist and should be run per item:

| item | gate |
|---|---|
| M1, M10, P1–P3 | `gpu_matches_cpu` (`lib.rs:3277`), `blend_modes_and_filters_match_the_cpu` (`gpu.rs:5801`), `gpu_filter_chains_run_in_order` (`gpu.rs:5700`), the per-filter parity tests (`gpu.rs:5610-5700`) |
| M1, M10 | byte equality of the composite against the pre-change build on a fixed frame (stronger than tolerance for a pure hoist) |
| M2, M4 | new test: bind-group cache length is unchanged across two compositions (pattern: `gpu.rs:5764`) |
| M3 | `pipelined_and_synchronous_output_agree` (`gpu.rs:5480`) |
| M5 | `multi_geometry_nv12_quality_matches_the_cpu_converter` (`gpu.rs:5115`), `convert_nv12_for_serves_each_geometry_once` (`gpu.rs:5033`) |
| M6 | `layers_that_draw_nothing_are_not_uploaded` (`lib.rs:1906`), `cull_layers_keeps_exactly_what_can_paint` (`lib.rs:1998`), plus a memo-hit assertion for an offscreen *live filtered* layer |
| M7 | `auxiliary_preview_matches_the_cpu_preview` (`gpu.rs:4672`) |
| M8 | `nv12_same_size_output_is_byte_identical` (`gpu.rs:4981`), `nv12_matches_a_reference_conversion` (`gpu.rs:5382`) |
| M11 | `gpu_matches_cpu` (alpha included) and a two-frame test that clears once then loads |
| P4 | `scaled_nv12_matches_the_cpu_converter` (`gpu.rs:5284`) at PSNR ≥ 45 |

Every item should also report the two percentages from §7 (`% frame`, `% GPU`) so the ranking can
be re-checked against the machine it ships on rather than this one.
