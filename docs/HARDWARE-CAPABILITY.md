# Hardware capability: what this machine can actually do

`ferrous_core::capability` answers one question for the UI: **will this machine do
`width x height` at `fps` with `encoder`?** It returns one of three verdicts, and every threshold
behind it is a number this repository measured or a rule it already wrote down. Nothing here guesses
a GPU's speed from its name.

```rust
HardwareFacts::capability(width, height, fps, encoder) -> Capability   // Ok | Marginal(reason) | No(reason)
HardwareFacts::adapter_class() -> AdapterClass                          // measured / generic / software
capability::encoder_capability(encoder, width, height, fps)             // the encoder half alone
```

**The verdicts.**

| Verdict | What it means | What the UI does |
|---|---|---|
| `Ok` | Inside a measured envelope for this machine. | Offer it plainly. |
| `Marginal(reason)` | It will probably work; the reason names the number and the file that make it a warning, not a promise. | Offer it, with the reason under it. |
| `No(reason)` | The evidence says it will not keep up; the reason says what would. | Do not offer it; say what to use instead. |

The result is the **worse** of the render side (the compositor's work per frame against the frame
budget) and the encode side (the encoder family at that size): a fast GPU cannot save a 4K60 x264
stream, and NVENC does not make a 4K canvas free.

## 1. The model

**Size class** (pixels per second, so 4K30 and 1440p60 are comparable):

| Tier | Pixel rate | Examples |
|---|---|---|
| `Sd` | ≤ 1080p60 (124.4 Mpx/s, +5 %) | 1080p60, 720p60, 1440p30 |
| `Medium` | ≤ 1440p60 (221.2 Mpx/s, +5 %) | 1440p60, 1080p120 |
| `High` | ≤ 4K30 (248.8 Mpx/s, +5 %) | 4K30 |
| `Extreme` | above | 4K60 (497.7 Mpx/s), 1440p120 |

**Adapter class**, from the name the renderer reports (`HardwareFacts::adapter`):

| Class | How it is recognised | Why |
|---|---|---|
| `Rtx4070TiSuper` | the name contains `4070 Ti SUPER` | the machine every timing in `tools/pipeline-budget-baseline.json` was captured on |
| `Rtx2070Super` | the name contains `2070 SUPER` | `docs/HARDWARE.md`'s streaming PC: validated at 1080p60, no pipeline-budget row of its own |
| `Software` | Microsoft/WARP/llvmpipe/CPU | the CPU compositor (its 1080p60 row is measured, `docs/archive/PERFORMANCE.md`) |
| `Generic` | anything else | **not measured** — never `Ok` |

**Encoder class**, from the FFmpeg encoder name: `nvenc` → `Nvenc`; `amf`/`qsv`/`d3d12va`/`vulkan`/
`vaapi`/`videotoolbox` → `OtherHardware`; everything else (`libx264`, `libx265`, `libsvtav1`…) →
`Software`.

**Render side.** Measured work per frame for the tier, against the frame budget `1000/fps`:

| Tier | Work per frame used | Source | Measured? |
|---|---|---|---|
| `Sd` | **2.49 ms** (GPU), **2.01 ms** (CPU compositor) | hardcoded in `crates/ferrous-core/src/capability.rs` (`EVIDENCE`), taken from the 2026-12-04 capture of `tools/pipeline-budget-baseline.json` scene `light` `workMs.mean 2.49`; `docs/archive/PERFORMANCE.md` "render_bench, CPU, 1080p60 light 2.01 ms work/frame" | yes |
| `Medium` | **3.80 ms** | interpolated between the 1080p60 (2.49) and 4K60 (7.53) rows by pixel count | **estimate** |
| `High`/`Extreme` | **7.53 ms** | hardcoded in `capability.rs`, from the 2026-12-04 capture of scene `4k` `workMs.mean 7.53` | yes |

> **The constants are from the 2026-12-04 capture and are hardcoded in `capability.rs`.**
> `tools/pipeline-budget-baseline.json` was re-baselined on 2026-12-09 (`7ba60cc`): `light` work mean
> is now **1.13 ms** and `4k` **2.91 ms** (VRAM 50 MB). The code constants have **not** been updated to
> match — that is a pending code task, not something this page should paper over. The verdicts below are
> unchanged either way: both the old and the new numbers sit well under half the 16.67 ms frame budget on
> the render side, so every `Marginal` here comes from the encode side, not the render side.

The frame budget is 16.67 ms at 60 fps (`docs/archive/PERFORMANCE.md`). A tier is `Marginal` when its work
is over **half** the budget (the rest is the game, the UI, capture and the encoder), which is the
rule that makes the 4K row a warning rather than an `Ok`.

**Encode side.**

| Encoder | `Sd` | `Medium` | `High` | `Extreme` |
|---|---|---|---|---|
| `Nvenc` | Ok | Ok | Marginal | Marginal |
| `Software` | Ok | Marginal | Marginal | **No** |
| `OtherHardware` | Ok | Marginal | Marginal | Marginal |

**Adapter side.**

| Class | `Sd` | `Medium` | `High` | `Extreme` |
|---|---|---|---|---|
| `Rtx4070TiSuper` | render side decides | render side decides | render side decides | render side decides |
| `Rtx2070Super` | Ok (if the encoder is) | Marginal | Marginal | Marginal |
| `Generic` | **Marginal** | Marginal | Marginal | Marginal |
| `Software` | render side decides (CPU row) | render side decides | render side decides | render side decides |

## 2. The matrix (what the model returns)

| Adapter | Encoder | 1080p60 | 1440p60 | 4K30 | 4K60 |
|---|---|---|---|---|---|
| RTX 4070 Ti SUPER | `h264_nvenc` | **Ok** | **Ok** | Marginal | Marginal |
| RTX 4070 Ti SUPER | `libx264` | **Ok** | **Marginal** | Marginal | **No** |
| RTX 2070 SUPER | `h264_nvenc` | **Ok** | Marginal | Marginal | Marginal |
| Generic (`RTX 4090`, an AMD card, an unknown name) | any | **Marginal** | Marginal | Marginal | Marginal¹ |
| CPU compositor (WARP) | `libx264` | **Ok** | Marginal | Marginal | **No** |
| any | `h264_amf` / `h264_qsv` | **Marginal**² | Marginal | Marginal | Marginal |

¹ A software encoder at 4K60 is `No` even on a Generic adapter (the stronger verdict wins).
² AMF/QSV get `Marginal` even at 1080p60 because this build has no zero-copy path for them
(`docs/HARDWARE.md`, "AMD zero-copy encoding (AMF) / Intel zero-copy encoding (Quick Sync): Not
implemented") and no adapter-class measurement of the FFmpeg path; the reason
says so. On the *measured* NVIDIA card an AMF/QSV encoder is still `OtherHardware` and still
Marginal — the model does not assume that a hardware encoder is fast just because the GPU is.

The tests in `crates/ferrous-core/src/capability.rs` are this table, row for row
(`the_capability_matrix`), plus `an_unknown_adapter_is_never_ok`,
`software_is_ok_at_1080p60_and_marginal_at_1440p60`,
`nvenc_at_4k_is_marginal_on_todays_evidence` and `every_threshold_cites_its_source` (a future edit
that adds an uncited number, or marks a rule an estimate without saying so, fails the build).

## 3. Evidence, one row per number

| id | Value | Source |
|---|---|---|
| `work-1080p60-gpu` | 2.49 ms/frame | hardcoded in `capability.rs`; the 2026-12-04 capture of `tools/pipeline-budget-baseline.json` scene `light` on the RTX 4070 Ti SUPER had `workMs.mean 2.49` (the file was re-baselined 2026-12-09 to 1.13 — see the note in §1) |
| `work-1080p60-cpu` | 2.01 ms/frame | `docs/archive/PERFORMANCE.md`: "render_bench, CPU, 1080p60 light 2.01 ms work/frame" |
| `work-4k60-gpu` | 7.53 ms/frame | hardcoded in `capability.rs`; the 2026-12-04 capture of scene `4k` had `workMs.mean 7.53` (re-baselined 2026-12-09 to 2.91) |
| `work-1440p60-gpu` | 3.80 ms/frame (**estimate**) | interpolation between the two rows above by pixel count — no 1440p row exists |
| `frame-budget-60` | 16.67 ms | `docs/archive/PERFORMANCE.md`: "at 60 fps a frame is 16.7 ms" |
| `canvas-4k-shared-ring` | 94.95 MiB | `docs/archive/ENC-PROBE.md`, gate `4K vram encoder`: 94.95 MiB at 4K (3 × 3840 × 2160 × 4) |
| `canvas-4k-baseline-vram` | 33 MiB | hardcoded in `capability.rs`; the 2026-12-04 capture of scene `4k` had `pipe.vramMB 33` (re-baselined 2026-12-09 to 50) |
| `rule-4k60-output-untested` | 4K60 end to end | `docs/HARDWARE.md`: "4K60 recording and streaming, end to end \| Untested \| No 4K screen to try it on" |
| `rule-software-4k-live` | software at 4K above 30 fps (**estimate**) | `docs/archive/APP-ERIC.md` warning `4k-software`: "Most CPUs cannot encode 4K60 live; frames arrive late." |
| `rule-two-machines-validated` | 2 adapters | `docs/HARDWARE.md`: the GPU compositor and zero-copy NVENC are tested on the RTX 4070 Ti SUPER and the RTX 2070 SUPER only |
| `rule-amf-qsv-not-zero-copy` | 2 rows "Not implemented" | `docs/HARDWARE.md` hardware matrix (AMF / Quick Sync zero-copy: "Not implemented") |
| `rule-pipe-bytes` | 4 vs 1.5 bytes/pixel | `docs/archive/PROGRESS.md` (BGRA over the pipe vs 1.5 bytes/pixel on the NV12 path); `docs/archive/wip/perf/AUDIT-ENCODE.md` A2 (−62 % pipe bytes with NV12) |

## 4. The estimates, and the experiments that would settle them

| Estimate | What is assumed | Experiment | What it would change |
|---|---|---|---|
| 1440p60 = 3.80 ms/frame | work scales with pixel count between the measured 1080p60 and 4K60 points | add a `1440` scene to `render_bench` (`pipeline-budget.ps1 -Update` after it) | the `Medium` render threshold; if it lands above 8.3 ms (half the 60 fps budget) 1440p60 becomes Marginal on the measured card too |
| software at 1440p60/4K | "most CPUs cannot keep 4K live" (`docs/archive/APP-ERIC.md`) | the old `tools/gpu-encode-budget.ps1` was removed with the Qt cleanup (`baabbad`); re-home this experiment before running it — `cargo run -p ferrous-bench --example autotune` measures encoder candidates, or hand-run an x264 encode on the two validated hosts | whether the `Software` row at 1440p60 stays Marginal or becomes `No`, and where the 4K `No` starts |
| 4K60 with NVENC | the canvas is measured, the *output* is not | `pwsh -File tools/encode-probe.ps1 -Keep` on a 4K display, plus `render_bench … encode4k` | whether 4K60 becomes `Ok`; today it must stay `Marginal` |

A model that guessed these would be worse than one that says what it does not know: a `Marginal` on
a 4090 is a small annoyance, an `Ok` on a machine that drops frames is a broken stream.

## 5. Where the verdict is used

* **Presets** (`app/src/presets.rs:59`): the 1440p60 preset's warning is the model's verdict for the
  encoder the profile would actually stream with (`ferrous_core::capability::encoder_capability`), not a
  hand-written `starts_with("lib")` check; the two probe cases (no hardware encoder passed, probe still
  running) keep their own sentences.
* **Settings → Video** (`app/src/settings_ui/pages/video.rs:146` → `settings_ui/capability.rs`): the
  canvas/output capability warning is shown for the draft, using the full `HardwareFacts::capability`
  verdict, and links to this page (`CAPABILITY_DOC_URL`). A non-`Ok` verdict shows the model's reason.

The first-run setup (`app/src/setup.rs`) and the help tour (`app/src/help.rs`) do **not** consult the
capability model; they pick encoder and resolution from the probe and the display, not from these
thresholds.

## 6. What this model deliberately does not do

* It does not **benchmark** at runtime. The numbers are the repository's measurements; the way to
  change them is to measure (the experiments above), not to guess in code.
* It does not claim an unmeasured adapter is fine, however well known the model is. `Generic` is
  `Marginal` at every size until the adapter is measured on this project's bench.
* It says nothing about **capture** cost (a WGC/DXGI copy is measured separately,
  `docs/archive/CAPTURE-GPU-MATRIX.md`) or about the game sharing the GPU: the "half the frame" rule is the
  reserve those costs live in.
