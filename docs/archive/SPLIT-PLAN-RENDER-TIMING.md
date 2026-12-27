# SPLIT-PLAN-RENDER-TIMING — the surgical extraction

**Status: plan of record, 2026-12-09. Never executed.** Neither `gpu/timing.rs` nor `engine/perf.rs` was
ever created; the plan was archived on 2026-12-25 (`b66326a`) without an execution note, and its line
anchors had already drifted (~1,400 lines). **Superseded by
[`../SPLIT-PLAN-MONOLITHS.md`](../SPLIT-PLAN-MONOLITHS.md)**, which re-measures, refreshes every anchor,
and re-scopes the two extractions against the current tree. The figures and line ranges below are the
2026-12-09 plan, kept as the record.

## 1. Why this cut and not another

On 2026-12-09 twenty-two branches merged into `ui/modern-shell`. The conflicts were counted, and they
were not spread across the files — they were concentrated:

| file | conflicts | where |
|---|---:|---|
| `crates/ferrous-render/src/gpu.rs` | **4** | all in the timestamp machinery: the constants, the `Slot` field list, the query-set sizing, the read |
| `crates/ferrous-engine/src/lib.rs` | **2** | the perf block and `compose_size` |

`gpu.rs` is 18,285 lines and `engine/lib.rs` is 17,406, and both grew during the merge. A lane that
adds one GPU pass touches the same forty lines as a lane that changes a read-back. Extracting those
forty lines removes the collision without touching the impl block that makes a full split expensive.

## 2. `crates/ferrous-render/src/gpu/timing.rs`

**What moves** (anchors are item names; line ranges are hints from the pre-extraction file):

| item | today | notes |
|---|---|---|
| `YUV_TIMED`, `YUV_TS_OFFSET`, `TOTAL_TS_INDEX`, `TOTAL_TS_OFFSET`, `TOTAL_TS_SLOT`, `SEG_TS_INDEX`, `SEG_TS_OFFSET`, `SEG_TS_SLOT`, `PREVIEW_TS_INDEX`, `PREVIEW_TS_OFFSET`, `PREVIEW_TS_SLOT`, `SEGMENTS` | `gpu.rs:2875-2915` | one constants block, with the derivation comments kept |
| `timing: Option<(wgpu::QuerySet, wgpu::Buffer, f32)>` | `gpu.rs:4161` | becomes `timing: Option<Timing>` |
| query-set + resolve-buffer creation | `gpu.rs:4478-4491` | `Timing::new(device, queue) -> Option<Timing>` |
| the mark writes and the total pair inside `record` | `gpu.rs:7515-7665` | `timing.mark(enc, Mark::…)`, `timing.close(enc)`, `timing.resolve(enc, slot)` |
| the read/parse block in `collect` | `gpu.rs:8560-8600` | `timing.read(data) -> Timings` |

**What stays:** `Slot.ts` and `Slot.yuv_timed`. They are per-slot read-back buffers, not the
machinery's; the offsets they are written at become `Timing`'s business.

**Shape:**

```rust
pub(super) struct Timing { queries: wgpu::QuerySet, resolve: wgpu::Buffer, period: f32 }

pub(super) struct Timings {
    pub pass: Option<f32>, pub yuv: Option<f32>, pub total: Option<f32>,
    pub segs: [f32; SEGMENTS], pub preview: Option<f32>,
}

impl Timing {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self>;
    fn mark(&self, enc: &mut wgpu::CommandEncoder, at: Mark);
    fn close(&self, enc: &mut wgpu::CommandEncoder);
    fn resolve(&self, enc: &mut wgpu::CommandEncoder, slot_ts: &wgpu::Buffer);
    fn read(&self, data: &[u8]) -> Timings;
}
```

`GpuCompositor` keeps `timing` and calls four methods instead of inlining forty lines.

## 3. `crates/ferrous-engine/src/perf.rs`

`PerfLog` (the struct, `new`, `gpu_passes`, `gpu_segments`, `gpu_busy_line`, `nv12_consumers`,
`nv12_consumers_line`, `frame`, `line`), the `GPU_PASSES` and `FRAME_STAGES` constants, and their
tests. `engine/lib.rs` keeps the render loop and calls one method on the log.

**Not in this extraction:** `compose_size`. It is a policy function with its own tests, not part of
the log, and moving it in the same commit would mix two reasons for one diff.

## 4. Verification — identical output, not "tests pass"

1. **Capture a perf line before the change.** Run the app or the bench with `FERROUS_PERF_LOG=1` and
   save one full line (it prints every 5 s). This is the artefact the refactor must not disturb.
2. Move, `cargo check`, `cargo test -p ferrous-render --lib` (197) and `-p ferrous-engine --lib` (179).
3. **Diff the perf line** after the change against the captured one: same terms, same order, same
   decimals. A refactor that reorders a format string is a behaviour change for every tool that
   greps it (`tools/pipeline-budget.ps1`, `tools/dock-scrub.ps1`, `docs/`).
4. clippy `-D warnings`, `cargo fmt --check`.

## 5. What this is not, and what would justify more

The full split of `gpu.rs` is 5-7 commits and 1-1.5 days (the `app.rs` precedent: 11,476 lines → 8
modules in 3 commits, ~3,000 lines per commit). Its hard part is specific: `gpu.rs` is one giant
`impl GpuCompositor`, and splitting an impl across modules means either `pub(super)` on the ~100
fields each chunk touches, or regrouping fields into sub-structs — and the second is a real refactor,
not code motion.

`engine/lib.rs` is easier (more free functions, smaller impls), so if the full split happens, do
`gpu.rs` first and re-estimate after.

**Do this extraction, then watch the next two or three lanes.** If conflicts still land in `gpu.rs`,
the full split is justified with evidence. If they do not, it saved two and a half days.
