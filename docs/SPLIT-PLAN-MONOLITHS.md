# SPLIT-PLAN-MONOLITHS — replan of record for the two large files

Status: plan of record, 2026-12-27, measured on `ui/modern-shell` at `66caf88`. **No code is moved by
this document.** It supersedes [`archive/SPLIT-PLAN-RENDER-TIMING.md`](archive/SPLIT-PLAN-RENDER-TIMING.md),
which was never executed (see §1). Two surgical extractions, each pure code motion, each gated on the
crate's tests. The full split of either monolith stays gated on evidence (§7).

**Status 2027-01-01: both extractions and moving the tests out are done.** What is left is large, not urgent: `gpu.rs`
~8,500 lines, engine `lib.rs` ~13,800, `receiver.rs` ~7,800. The rest of this page is the record.

**2026-12-29 update:** the owner approved **tests-out first, then reassess** (§9). A fresh
re-measurement corrects the test inventory — §7's "~3,200 tail tests" missed the large `mod tests`,
and `gpu.rs` is in fact ~49% tests. `receiver.rs` is folded in as the third debt.

**2026-12-29 execution update:** tests-out completed. `gpu.rs` 19,704 → 10,053 (tests moved to
`gpu/tests/`); engine `lib.rs` 19,683 → 13,196 (tests moved to `src/tests/`, composition section
split into `links.rs`, `composition.rs`, `sources.rs`). Current debt: `gpu.rs` ~10k lines,
engine `lib.rs` ~13k lines, `receiver.rs` ~7.5k lines. Full split still gated on evidence (§7).

Read with [`ARCHITECTURE.md`](ARCHITECTURE.md) (the parts table) and
[`BUILD-DISCIPLINE.md`](BUILD-DISCIPLINE.md) (why these files are searched, not read).

---

## 1. Why this is a replan, not the old plan

The 2026-12-09 plan (`defd5d5`) named two extractions — `engine/perf.rs` and `render/gpu/timing.rs` —
and set a decision rule: *do the extraction, then watch the next two or three lanes; if conflicts still
land in `gpu.rs`, the full split is justified with evidence.* Neither the extraction nor the lane-watching
happened. The plan was archived on 2026-12-25 (`b66326a`, "tidy docs") **without an execution note**, so
the archive read as completed history when it was an abandoned plan. Its line anchors had already drifted
(~1,400 lines: `gpu.rs` 18,285 → 19,704, engine 17,406 → 19,683).

This replan re-measures (§2), refreshes every anchor against the current tree (§4–§5), and re-scopes
honestly where the tree has moved since (§5's note). The archived plan is kept as the record; its status
block now points here.

## 2. Fresh evidence (measured 2026-12-27)

Since the old plan (114 commits, 5 merges — 2 dependabot, 2 audit lanes, 1 redesign merge):

| signal | reading |
|---|---|
| commit heat | `engine/lib.rs` **13** commits (#2), `gpu.rs` **12** (#3); `app/mod.rs` 14 (#1, expected churn for the per-frame loop) |
| single-commit growth | the redesign (`54dfcac`) added **746 lines** to the two files in one commit (engine +391, gpu +389) |
| file growth | `gpu.rs` 18,285 → 19,704; engine 17,406 → 19,683 |
| demonstrated conflicts | only 5 merges since the plan, mostly trivial; the redesign merge touched `gpu.rs` +45/−1 |

**Read:** the files are still the hottest non-app code, and one commit can still drop ~750 lines into
them — the collision *risk* is real. But demonstrated *conflict cost* since the plan is low (few merges,
mostly trivial). That is exactly the gap the old plan's lane-watching was meant to close, and it was never
closed. So: the surgical extraction is still justified (cheap, pure motion, removes the collision site);
the full split is **not yet** justified by conflict evidence (§7).

## 3. Decision

- **Do the two surgical extractions** (§4, §5): pure motion, one commit each, gated on tests + a perf-line
  diff (§6). They remove the timestamp machinery and the perf log from the two hot files' inline bodies.
- **Do not commit to the full split yet.** It stays gated on evidence (§7). The extraction is the cheap
  half; the full split is a 1–1.5 day bet that needs the conflict evidence the old plan never collected.
- **Follow-on (separate task):** the file-size gate that stops *new* monoliths (§8). Its allowlist links to
  the split tasks this plan names.

## 4. Extraction 1 — `crates/ferrous-engine/src/perf.rs` — landed 2026-12-27

`PerfLog` moved to its own module. The plan's original claim that "nothing outside the engine names
`PerfLog`/`FRAME_STAGES`/`GPU_PASSES`/`MAIN_REASONS`" was **wrong on two counts**, and the extraction moved
the *current* shape instead:

- **`FRAME_STAGES` is public API.** `examples/render_bench.rs` and `examples/multiview_tile_bench.rs` both
  import `ferrous_engine::FRAME_STAGES`, so it stays `pub` in `lib.rs` (perf.rs imports it). It names
  `FrameSample::stages_ms`, which stays in `lib.rs` too.
- **`MAIN_REASONS` / `MAIN_REASON_RING` are not perf-only.** They are the main-canvas *demand vocabulary*:
  `main_reasons(d: MainDemand)`, `ring_is_the_only_main_reason()` and the render loop (the `program_ring_gate_tests`
  included) all use them; perf merely reports them. Moving them into `perf.rs` would make the render loop
  import its own vocabulary from the perf module — the wrong dependency direction. They stay in `lib.rs`;
  perf.rs imports them.

**What moved** (verified against the tree at landing):

| item | now | notes |
|---|---|---|
| `struct PerfLog` | `perf.rs` | `pub(super)`; fields incl. `main_reasons`, `gpu`, `pipe: PipelineCounters` |
| `GPU_PASSES` | `perf.rs` | pass names; perf-only (checked: nothing else names it) |
| `impl PerfLog` | `perf.rs` | `new`, `ui`, `gpu_busy_line`, `nv12_consumers`, `nv12_consumers_line`, `pipeline`, `main_canvas`, `gpu_passes`, `gpu_segments`, `frame` — the perf line is built inside `frame`, untouched |
| `perf_log_tests` | `perf.rs` | ~99 lines, moves with the struct |
| `lib.rs` | `mod perf;` + `use perf::PerfLog;` | the render loop keeps its method *calls*; only the `use` path changed |

**What stayed in `lib.rs`:** `FRAME_STAGES` (public API), `MAIN_REASONS` + `MAIN_REASON_RING` (demand
vocabulary), `Laps` (the render loop's own stopwatch), and every `perf.*` call site.

**Measured:** `lib.rs` 19,683 → 19,328 lines (−355); `perf.rs` 371 lines. Engine lib tests: 191 passed,
0 failed, 1 ignored — same count as before the move. Perf line diffed before/after (`render_bench 12 gpu
light`, `FERROUS_PERF_LOG=1`): identical terms, identical order. Clippy `-D warnings` and fmt clean.

## 5. Extraction 2 — `crates/ferrous-render/src/gpu/timing.rs` — landed 2026-12-27

The program-timestamp machinery. **Honest re-scope:** the old plan called this "forty lines"; the current
tree has it spread across **~15 sites** — creation, a YUV-pass counter, the mark writes and resolve/copy
inside `record`, `read_times`, and the preview pipeline. It is still pure motion (wrap, don't rewrite), but
it is a larger commit than the old plan implied. The shape below is what landed, not what the old plan
sketched: the plan's `Timing::mark`/`Timing::resolve` methods and its `yuv_timed` field inside `Timing`
were **not** what the tree wanted (see the deviations).

**What moved** (verified against the tree at landing):

| item | now | notes |
|---|---|---|
| constants block | `timing.rs` | 12 constants, `pub(super)`; `SEGMENTS` is `pub` and re-exported from `gpu.rs` (`pub use timing::SEGMENTS;`) so `render/lib.rs:31` still resolves |
| `SideTiming` | `timing.rs` | the preview side-render timer, moved with the rest so `timing.rs` is the whole home of timing (the plan's recommendation) |
| `Timing` struct + `new` | `timing.rs` | `{ queries, resolve, period }`, all `pub(super)`; `new(device, period) -> Option<Self>` keeps the `TIMESTAMP_QUERY` feature check verbatim |
| `Timings` + `Timing::read` | `timing.rs` | the read-back computation from `read_times`, as `Timing::read(data, yuv_timed, encoder_timestamps, preview_timed) -> Timings` |

**What stayed in `gpu.rs`** (entangled glue, not machinery): `read_times` as a thin wrapper that maps the
slot buffer once and hands the fields to the perf fields; `timestamps_on` / `segment_mark` /
`main_pass_timestamps`; the mark writes and the resolve/copy block inside `record`; the YUV-pass
`timestamp_writes`; `yuv_timed_now`; and the `perf_*` fields. `Slot.ts` / `Slot.yuv_timed` stay too —
per-slot read-back buffers, not the machinery's.

**Deviations from the plan's sketch** (documented here so the plan stays true):

- `yuv_timed_now` stays on `GpuCompositor`, not inside `Timing`: it is per-frame state with five reset
  sites; moving it into `Option<Timing>` makes every reset awkward. The plan's `Timing { …, yuv_timed }`
  field was not what landed.
- `Timings.segs` is `Option<[f32; SEGMENTS]>`, not `[f32; SEGMENTS]` as the plan wrote: `perf_seg_ms` is
  already `Option`, and a pass that was not timed reads as `None` rather than a fabricated array.
- The resolve/copy block and the mark writes stay in `record` (the most entangled site) rather than moving
  as `Timing::mark` / `Timing::resolve`; the plan's method split was not worth the churn.
- `Timing::read` maps the slot buffer **once** (the old `read_times` re-mapped it up to four times);
  behaviour-equivalent, since the buffer is mapped and `timestamp_reads` increments once either way.

**Measured:** `gpu.rs` 19,704 → 19,551 lines (−153); `timing.rs` 229 lines — all-lines counts, the unit the
size gate uses and the unit §4 and §8 use (the landing commit's message quoted non-blank counts,
18,976 → 18,827 / 219; same motion, different unit — recorded here so the plan is internally consistent).
Render lib tests: 204 passed, 0 failed, 16 ignored — same count as before the move. Perf line diffed
before/after (`render_bench 12 gpu light`, `FERROUS_PERF_LOG=1`): identical terms, identical order (the
numbers move run-to-run on a shared GPU; the structure is what the refactor must not disturb — verified
against a clean-tree run of the same harness). Clippy `-D warnings` and fmt clean; doc-claims 10/10, links
green, file-size gate green.

## 6. Verification — identical output, not "tests pass"

The bar is the repo's own, stricter than green tests:

1. **Capture a perf line before the change.** Run the app or `render_bench` with `FERROUS_PERF_LOG=1`; save
   one full line (it prints every 5 s). This is the artefact the refactor must not disturb.
2. Move the code. `cargo check -p ferrous-engine` / `-p ferrous-render`.
3. `cargo test -p ferrous-engine --lib` and `-p ferrous-render --lib` — all green; **record the count in the
   commit message** (the old plan's 179/197 are stale; the count at extraction time is the baseline).
4. **Diff the perf line** after against the captured one: same terms, same order, same decimals. A refactor
   that reorders a format string is a behaviour change for every tool that greps it
   (`tools/pipeline-budget.ps1`, `tools/dock-scrub.ps1`, the docs).
5. `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo fmt --all -- --check`.
6. Pure motion: no body edits, no "while I'm here" fixes. One commit per extraction.

## 7. What this is not — the full split, and what would justify it

This plan does **not** split either monolith. The full split of `gpu.rs` is 5–7 commits and 1–1.5 days (the
`app.rs` precedent: 11,476 → 8 modules in 3 commits, ~3,000 lines/commit). Its hard part is specific:
`gpu.rs` is one giant `impl GpuCompositor` (`gpu.rs:4478`, ~100 fields on the struct at `:4130`), and
splitting an impl across modules means either `pub(super)` on ~100 fields, or regrouping fields into
sub-structs — and the second is a real refactor, not code motion.

`engine/lib.rs` is easier (more free functions, smaller impls): `PerfLog`, `PreviewSerial`, `Outputs`/
`Shared`/`LiveOutputs`, `DropWatch`, `PreviewWorker`, `GpuBusy`, `LinkGpuWatch`, `RebuildPhases`,
`SceneLayers` are natural modules, plus ~34 inline test modules (~2,000 lines).

**The full split is justified when** — with evidence, not intent:

- conflicts demonstrably land in these files across parallel lanes (the old plan's lane-watching, finally
  run), **or**
- the size gate's allowlist (§8) carries a concrete split task with a deadline, and the owner approves it.

If it happens: `gpu.rs` first, re-estimate after. The natural seams are the file's *separate structs* —
`EncoderGroup` (:1005), `YuvPass` (:2801), `DamageRect` (:3076), `SolidPass`/`PrefixPass`/`TransitionPass`
(:3245–4030), `SideTiming` (:4021), `PreviewPipeline`/`PreviewPass` (:9203–9530), `Nv12Filter`/`Nv12Scale`/
`Nv12Pass` (:9530–10152) — each can move to its own file under `gpu/` (which exists; `gpu/aside.rs` is the
precedent). The ~3,200 lines of tests at the tail (`:16536–19704`) move out too.

**Re-measured 2026-12-27, after both extractions landed (step 3): the conflict evidence does not justify
the full split.** Window `defd5d5` (2026-12-09) → `6351061` (2026-12-27): 18 days, 119 commits. `gpu.rs`
was touched by 14 commits and `engine/lib.rs` by 14, but of the 5 merges in the window only **one**
(`5a0470c`, 2026-12-24) needed a resolution in either file, and that resolution was a single 45-line helper
addition (`leave_readable`), not a repeated collision. Since the replan (`4911e4f`, 2026-12-27) only the two
extractions touched them. Verdict: the extractions moved the machinery out of the inline bodies and the
collision sites did not recur — **the full split stays unnecessary**. Reopen this section only if conflicts
demonstrably return, or the owner approves a dated task.

## 8. The file-size gate (prevention) — landed 2026-12-27

`tools/check-file-size.ps1` + a CI step in `.github/workflows/windows.yml` + a CONTRIBUTING line. A tracked
`.rs` file over **6,000 lines** fails unless allowlisted; `vendor/` is skipped (upstream code). The allowlist
is a debt register that only shrinks — an entry whose file drops under the threshold fails as stale.

Measured on landing (2026-12-27, `4911e4f`): **four** files are over the threshold, not two, and the
allowlist carries all four honestly:

| file | lines | entry |
|---|---|---|
| `crates/ferrous-render/src/gpu.rs` | 19,704 | monolith; task = §5 extraction, §7 full split gated on evidence |
| `crates/ferrous-engine/src/lib.rs` | 19,683 | monolith; task = §4 extraction, §7 full split gated on evidence |
| `crates/ferrous-nvenc/src/sys.rs` | 9,854 | bindgen-generated; permanent exemption, not debt |
| `crates/ferrous-link/src/receiver.rs` | 7,451 | real debt, no split task yet; candidate for the next replan |

The gate stops *new* monoliths; this plan pays off the two known ones. Verified both directions on landing:
default run PASS (333 files checked, 4 allowlisted); threshold 5,000 fails on the first unallowlisted file
(`crates/ferrous-output/src/lib.rs`, 5,051); threshold 20,000 fails every entry as stale.

---

## 9. 2026-12-29 — owner decision and corrected test inventory

**Owner decision (2026-12-29):** proceed with **tests-out first, then reassess** — move the test
modules out of the two monoliths as the first split step; decide on the struct seams and the giant
`impl GpuCompositor` after. Nothing is pushed/tagged/merged without owner approval. This is the §7
"owner approves a dated task" path for the tests-out work; the struct/impl split stays gated.

**Corrected re-measurement (2026-12-29, `856fc4d`, all-lines unit).** §7's "~3,200 lines of tests at
the tail" counted only the tail and **missed the large `mod tests`**. Current inventory:

| file | lines | test modules | lines |
|---|---|---|---|
| `gpu.rs` | 19,551 | `tests` (:10047, `#[cfg(test)]`) | ~6,335 |
| | | `shared_preview_tests` (:16388, `#[cfg(all(test, windows))]`) | ~3,040 |
| | | `jfif_full_chroma_tests` (:19429, `#[cfg(test)]`) | ~123 |
| | | **total** | **~9,500 (~49% of the file)** |
| `engine/lib.rs` | 19,460 | 33 inline `mod *_tests` | ~2,000 est., measured at extraction |

Scattered `#[cfg(test)]` **fields / statics / test fns** inside the main code (gpu.rs :2731, :4377,
:4380, :4396, :6109; engine's remaining markers) are test-only items *inside* structs/impls — they
**stay**; only whole `mod` blocks move.

**Size-gate consequence (§8).** The gate fails any tracked `.rs` over **6,000 all-lines** unless
allowlisted, and the allowlist only shrinks. So:

- `shared_preview_tests` (~3,040) and `jfif_full_chroma_tests` (~123) move as **pure motion** to
  `gpu/shared_preview_tests.rs` and `gpu/jfif_full_chroma_tests.rs` (`#[cfg(..)] mod X;`, `use
  super::*` unchanged — still children of `gpu`). Both under the gate. Zero runtime risk.
- `tests` (~6,335) **exceeds the gate**, so it cannot move to one file. It must be **split** into
  coherent sub-files under `gpu/tests/`, grouped by what they exercise. Tests-only, so zero *runtime*
  risk, but it is a grouping judgment, not pure motion.
- engine's 33 modules are each small; they move as pure motion to sibling files, or to a grouped
  `tests/` dir (which would need `use super::*` → `use crate::*` — a small edit). Layout decided at
  extraction.

**`receiver.rs` (7,451)** is folded into this replan as the third real debt (it had no split task).

**Sequencing:** (1) gpu.rs pure-motion half (`shared_preview_tests` + `jfif_full_chroma_tests` out);
(2) split gpu.rs `tests` under `gpu/tests/`; (3) engine's 33 modules out; (4) re-measure, then decide
on struct seams and the giant impl. Each step keeps the §6 bar: pure motion where possible, test
counts recorded in the commit message, perf-line diffed (`render_bench 12 gpu light`,
`FERROUS_PERF_LOG=1`), clippy/fmt/doc-claims/links/size-gate green. GPU budget: motion must not change
GPU use; the perf-line diff is the measured reason.

---

## Order of work

1. Extraction 1 (`engine/perf.rs`) — clean, ~250 lines + tests, low risk. Do first.
2. Extraction 2 (`render/gpu/timing.rs`) — larger (~200 lines, ~15 sites), still pure motion. Do second.
3. Re-measure heat/conflicts after both land — **done 2026-12-27, verdict in §7**: conflicts did not
   concentrate; the extraction saved the day and the full split stays unnecessary.
4. The size gate (§8) has landed; its allowlist links to the split tasks above.