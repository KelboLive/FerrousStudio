# MERGE-PLAN — the order, and the conflicts that are already known

**Written 2026-12-09, before any branch landed.** Every conflict below was predicted with
`git merge-tree --write-tree ui/modern-shell <branch>` (git 2.56) against `ui/modern-shell` at
`4e41552`, and cross-checked for branch-to-branch overlap by comparing each branch's changed-file
set. Nothing here was found by merging and hoping.

`ui/modern-shell` is the target. `main` is not in this plan: it is 89 ahead / 560 behind and needs its
own port round (see `REBUILD-PROGRESS`).

---

## 1. The order

Land in this sequence. The reasons are not cosmetic — each step either removes a conflict from a later
step or shrinks the gate that later steps run against.

| # | branch | why here |
|---:|---|---|
| 1 | `cleanup/remove-qt` (`baabbad`) | **First.** It cuts `cargo test --workspace` from 931 s to 414 s, so every later verification is a third cheaper. It also owns the `CLAUDE.md` and `docs/README.md` rewrites, which otherwise conflict with every doc branch. |
| 2 | `port/camera-gpu` (`18e9200`) | Disjoint from everything except one line of `capture/lib.rs`. |
| 3 | `port/browser-sizing` (`bbf7ee2`) | Shares `capture/lib.rs` with #2 — land them back to back so the conflict is resolved once. |
| 4 | `port/layer-cull` (`a46fa7e`) | `render/lib.rs` only. Must precede the occlusion-cull lane, which cherry-picks it. |
| 5 | `port/convert-scratch` (`0fc88d8`) | `ferrous-output` only, no overlap. |
| 6 | `port/test-skips` (`9d9a472`) | `render/gpu.rs`. Land before the perf branches that also touch `gpu.rs`, so they resolve against the skip helper rather than the reverse. |
| 7 | `port/gpu-docs` (`42dbcc5`) | Docs; conflicts with `remove-qt` on `docs/README.md` only if #1 is skipped. |
| 8 | `perf/gpu-timings-on-demand` (`24b8993`, `fd00bc7`) | `engine/lib.rs` + `render/gpu.rs` — the first real conflict with the timestamp-segment work (`641f0a0`). |
| 9 | `perf/dxgi-held-default` (`399670f`) | Capture only. **Decision pending**: the bug fixes land, the default-on does not (it saves 0 ms/s of 3D and has an unprovable fullscreen-DirectFlip case). |
| 10 | `perf/preview-pass-probe` (`7a49fc0`) | `render/gpu.rs`; the probe for the preview pass. |
| 11 | `perf/preview-cost` (`89e2492`) | **The most conflicted branch**: `engine/lib.rs`, `render/gpu.rs`, `render/lib.rs`, `render_bench.rs`. Resolve last among the code branches, when everything it conflicts with is already in. |
| 12 | `perf/fx-3d-cost` (`a0da412`) | Docs + `render_bench.rs`. |
| 13 | `perf/nv12-off-3d` (`4f45db8`) | Docs only. |
| 14 | `perf/ui-3d-cost` (`d04a615`) | Docs only. |
| 15 | `docs/perf-3d-reconcile` (`bab385e`) | **Last**, and it replaces the `docs/archive/PERF-3D-ENGINE.md` from #12–#14 (see §2). |
| 16 | `opt/compose-size` (`f8b72f1`, `ec3aa61`) | `engine/lib.rs` (`compose_size`). Conflicts with #1, #8 and #11 in that file; the policy change is independent of all three. Land after #11. |
| 17 | `opt/occlusion-cull` (`da997b7`, `920709c`) | **Contains #4 by cherry-pick.** `da997b7` is `a46fa7e`'s content on a new SHA, so landing #4 first then #17 should make the cherry-pick a no-op — verify with `git log --oneline` that only one cull commit survives, or land #17 and drop #4. One cull pass, one `FERROUS_NO_LAYER_CULL`, never two. |
| 18 | `opt/ab-ring` (`665a85c`) | **Docs only** — no source, no tests. It moves `AUDIT-SUMMARY` #10 to fixed+verified with the evidence, and records that the win is **pixels and bytes, not time** (`compose` ms/s 1.19 vs 1.14). Land with the other docs, after #15, so its `AUDIT-SUMMARY` edit is the last one to touch that file. |

---

## 2. The one trap: four branches add the same file

`docs/archive/PERF-3D-ENGINE.md` is **added** by `perf/fx-3d-cost`, `perf/nv12-off-3d`, `perf/ui-3d-cost`
**and** `docs/perf-3d-reconcile`. Each is clean against `ui/modern-shell` because the file does not
exist there, so no pairwise check shows it. Merging two of them is an add/add conflict, and a careless
resolution keeps whichever landed last — losing two lanes' measurements.

**Rule**: land #12–#14 **without** their `docs/archive/PERF-3D-ENGINE.md`:

```bat
git checkout --ours docs/archive/PERF-3D-ENGINE.md    :: or: git rm --cached + re-add from reconcile
```

then land #15, whose document already contains all three (with the disagreements preserved in its
§10). Verify after #15 that the file is the reconcile version:

```bat
git log --oneline -1 -- docs/archive/PERF-3D-ENGINE.md    :: must be bab385e or later
```

---

## 3. Known conflicts, per step

| step | conflicted files | resolution |
|---|---|---|
| 1 `remove-qt` | `CLAUDE.md`, `crates/ferrous-engine/tests/handle_cycles.rs`, `docs/archive/BETA-RELEASE.md` | All three are **ours**: the queue rewrite (`275b140`), the clippy fix (`d31ae5b`) and the docs sweep's BETA line (`51adbec`) landed after `remove-qt` branched. Take **ours** for `CLAUDE.md` and `handle_cycles.rs`; take **theirs** for `BETA-RELEASE.md` if their line names the tag, else merge the two lines. |
| 3 `browser-sizing` | `crates/ferrous-capture/src/lib.rs` | The camera branch added a module declaration there; the browser branch added `..` to a pattern. Different regions — keep both. |
| 8 `gpu-timings` | `crates/ferrous-engine/src/lib.rs`, `crates/ferrous-render/src/gpu.rs` | Both sides add to `PerfLog` and to the query set. The timestamp segments (`SEG_TS_INDEX`) must survive; the timings gate must survive. Expect a hand-merge in `gpu_busy_line` and in the resolve block. |
| 11 `preview-cost` | `engine/lib.rs`, `render/gpu.rs`, `render/lib.rs`, `render_bench.rs` | The three source files conflict with the segment timestamps and the layer cull. The doc and the policy change are independent; take the policy, keep the timestamps. |
| 12–14 | `docs/archive/PERF-3D-ENGINE.md` | §2 above. |
| 4 `layer-cull` | none against the current tree | but the `opt/occlusion-cull` lane cherry-picks `a46fa7e` and adds to the same predicate — land #4 **before** that lane reports, or resolve its cherry-pick by hand. |

---

## 4. Verification per step

After **each** merge, on the merged tree:

```powershell
cargo test -p <the crate the branch touched>   # not the whole workspace, every time
cargo clippy -p <crate> --all-targets -- -D warnings
cargo fmt --all -- --check
```

After the **last** code branch (#11), and again after #15:

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

A merge that changes a pass, a copy or a pixel needs the same evidence a commit does: `render_bench`,
`tools/pipeline-budget.ps1`, or `gpu-probe.ps1 -Launch`, per `GPU-BUDGET.md`.

---

## 5. What this plan does not cover


- **The seven `opt/*` lanes** (source copy, Link sender idle, pool trim, occlusion cull, compose size,
  frame allocations, and the A/B ring verification). They are all branched from `641f0a0`, so they
  will conflict with #8 and #11 in `engine/lib.rs` and `render/gpu.rs`. Re-run the `merge-tree` check
  when they report and add them here; do not assume this table covers them.
- **`main`.** Its genuinely-missing work (camera GPU path, the offscreen-layer cull, browser sizing)
  is what #2–#4 port. Whether `main` is then fast-forwarded or retired is the owner's call.
- **`perf/obs-render`** (60 commits on an older lineage) — **read, 2026-12-09; archive it.**
  `git cherry` reports no equivalence across these branches, so it was judged by behaviour instead:
  see `docs/archive/OBS-RENDER-REVIEW.md`. Its render, NV12-by-geometry, encoder-sharing, converter,
  culling, timings and docs groups are all already in this tree under different names. Four
  genuinely-missing items were ported as new commits on `opt/obs-render-review` (text reload off the
  render thread, a kill-on-close job object, a bounded network probe, a lock-free crash filter). What
  is left is two owner
  decisions that do not need the branch — reconfigure-in-place at a settings change, and one NV12
  conversion per output geometry (already `TEXTURE-FIRST-FRAME.md` §4) — plus the branch's NVENC
  hardware suite as a reference to rewrite from, not to merge.

---

## 6. Post-merge follow-ups the branches deliberately did not do

Each of these is a single edit that two branches would have fought over, so it was left for after the
merge. Do them once, at the end, not per branch.

| # | what | why it was deferred |
|---:|---|---|
| 1 | **`AUDIT-SUMMARY.md` §6 "The next three"** - drop #16 and #14 (both fixed), drop #25b once the pool-trim lane lands, and promote #25 and #35 | The paragraph names rows that three different branches were editing. `opt/source-copy` recorded this in `18002f5` rather than fight it. |
| 2 | **`AUDIT-SUMMARY.md` counts line** - recompute after every status change | Each branch edits the same line. `opt/source-copy` verified its own arithmetic (22 + 4 + 1 + 9 + 4 + 26 = 66); the merged line needs the same check. |
| 3 | **`docs/archive/PERF-3D-ENGINE.md`** - confirm it is `bab385e`'s version, not one of the three lane copies | See §2. |
| 4 | **`CLAUDE.md` queue** - #16 and #14 come off the open list, #25b too if it lands | Same conflict shape as #1. |
| 5 | **`docs/GPU-BUDGET.md` §7** - add the segment spans to the "what to measure" recipe if they prove stable | The instrument is new; give it a week before the budget doc depends on it. |

Run `pwsh -File tools/check-doc-claims.ps1` after these: it will catch a claim whose symbol moved,
which is the failure mode these edits create.
