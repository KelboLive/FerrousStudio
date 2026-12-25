# CLAUDE.md — Ferrous Studio onboarding

This file is the entry point for an AI collaborator. Read it first, then follow the "read order".

## What this is

Ferrous Studio is a Windows streaming/recording app: a Rust engine (capture, compositor,
NVENC/FFmpeg outputs, audio, Ferrous Link) with one shell:

- `app/` — the **shipping** egui/eframe shell (1.1.x). Do not rewrite it casually.

Repository: `D:\Kelbo AI Dashboard Projects\FerrousStudio`, branch `ui/modern-shell`.
GPL-3.0-or-later. wry is MIT/Apache.

The abandoned Qt shell, its C ABI payload and its spikes were removed on 2026-12-09. The tag
`qt-dogfood-2026-12-08-b2` (on the remote) is the record of that tree; nothing here builds it.

## Read order

1. `docs/README.md` — the index of current documents.
2. `docs/ARCHITECTURE.md` and `docs/CODE-MAP.md` — how the app is put together and where things are.
3. `docs/GPU-BUDGET.md` — no change may raise app GPU usage; measure before and after.
4. `docs/PLUGIN-ISOLATION.md` for plugin-host and device-loss work.

`docs/archive/` is history: older plans, audits and measurements. The code cites some of it, and
`docs/archive/PIPELINE-REBUILD-BRIEF.md` §7 lists the pipeline invariants the ground rules below refer
to. Check the code before relying on any conclusion in there. Raw output of the measuring scripts goes
to `docs/wip/`, which is not committed.

## Ownership map

- Engine/render: `crates/ferrous-engine`, `ferrous-render` (`gpu.rs` compositor, B3/B4 caches,
  shared preview ring), `ferrous-core` (scenes/settings/frames).
- Capture: `crates/ferrous-capture` (DXGI/WGC held rings, MF media, browser).
- Encode/output: `ferrous-nvenc` (pools, session sharing), `ferrous-output` (FFmpeg, keyframes).
- Link/audio/plugins: `ferrous-link`, `ferrous-audio`, `ferrous-obs`, `tools/obs-host`.
- Multiview/projectors: `ferrous-multiview` (config, geometry, grid, validation — a plain rlib,
  link it from Rust).
- UI: `app/` (egui, shipping).
- Docs: `docs/`. Do not rewrite the briefs; update task logs with evidence.

## Commands

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
pwsh -File tools/pipeline-budget.ps1
pwsh -File tools/gpu-probe.ps1 -Launch            # live GPU phases
pwsh -File tools/package-app.ps1                  # classic app payload + zip
```

## Ground rules

- One task per branch/PR; keep changes inside the task's ownership. Do not edit another task's
  files unless coordinated.
- Measure. Any speed change needs before/after numbers from `render_bench`, the pipeline budget,
  or `gpu-probe`; any pixel change needs SSIM/VMAF parity.
- Never regress the brief's §7 invariants (render thread never blocks, bounded queues, fences not
  sleeps, read back only what the frame needs, idle stays idle, same-LUID encoder, CPU fallback).
- `GPU-BUDGET.md` classifies GPU-busier changes as needs-proof/rejected; do not add GPU passes
  without a measured product decision.
- Nothing is published, tagged or signed without the owner's approval. Do not touch
  `release/` or `dist/` unless the task is packaging.
- **The egui shell (`app/`) is in soft maintenance** (owner decision 2026-12-04,
  `BETA-RELEASE.md` §1.3). Fixes only: crash/data-loss/security, a parity regression, hardware
  compatibility, mechanical compile fixes for a shared engine/ABI change, and build fixes. No new
  panels, settings, source kinds, styling, hotkeys or non-regression perf work without the owner's
  approval. A change touching `app/` must name its exception in the commit message.
- Commit messages explain the measured change. Update the task log/result line in the brief.

## Current queue (the live list is `docs/archive/AUDIT-SUMMARY.md` §6; this is the short version)

**Landed 2026-12-09/10:** #16 (the test pattern's clone; WGC was already zero-copy), #14 (Link sender
JPEG scratch, **−218 / −388 MB**), #25 (`Slot.bgra` is now an `Option<Buffer>` the first copying frame
allocates, counted as `host readback` and **not** in the VRAM gauge; the measured private-byte saving
is ~0 MB — the slots lived inside an already-committed 64 MiB host-visible block), #25b (capture pool
trim, **−41.5 / −73.7 MB** per source), #35 (MF media no longer pays a second conversion when no GPU
consumer exists — a `GPU_GRACE` gate in `mfmedia.rs`, **−133.7 MB** dedicated at 4K60), the logging
lane (audit rows 4/7/8: log-once audio errors, the shared ring retires on the first `prepare`
failure, orderer stall warns first-then-every-5-s), #10 (the A/B ring), the compose-size policy
(**2× the pane**), the occlusion cull, and the Qt shell removal.

**Landed — do not re-open without checking the code first:** output lifecycle
(`ferrous-output/src/lifecycle.rs`: `StopOutcome`, `StopReport`, `bytes_written`), the vertical canvas
and its demand gate (`vertical_demanded`), the startup budget (#34), the source "unchanged" serial
(`frame_serial` on basic/browser/dxgi), the egui A/B ring sizing (#10 —
`SHELL_DRAWS_THE_PREVIEW_RING = false` is in, the screen claim is owed), the output converter's
scale/convert allocations, the Link's retained join-DVR + receiver `native_dead` latch, and the Qt
shell (removed; the tag `qt-dogfood-2026-12-08-b2` is the record).

**Open:** #36 is P1-5, which `GPU-BUDGET.md` rejects — an owner decision, not a lane's to start. §6's
named next move is the idle-edge convergence across the capture and render pools (`HUNT-RSS` §13.5);
the remaining planned and owner-gated rows are in `AUDIT-SUMMARY.md` §1's table and
`DECISIONS-OPEN.md`.

**Verification owed:** #11 (`frame_serial` "unchanged" — fixed-unverified), #50 (preview-rect
whole-pixel snap — screen claim owed), #46's `vertical_destination_with_session_key` fix (unverified).

Owner decisions live in `docs/DECISIONS-OPEN.md`; the hardware validation matrix is the owner's.
1.1.6 artifacts predate all of this and are rebuilt only when preparing a release.

## Gotchas

- If `cargo` panics in `tract-linalg`'s build script with a missing path under `x86_64/...`, the
  registry extraction is corrupt (seen twice on this PC, likely antivirus scanning): delete that
  one directory under `D:\Rust\cargo\registry\src\index.crates.io-*\tract-linalg-0.23.11` and
  rebuild; the `.crate` in the cache is intact.
- `target/` is disposable and may have been cleaned; a full Rust rebuild takes several minutes.
- Shared preview: ring texture needs `COPY_DST`; fence `free_value = signal + 1`; check the LUID
  before opening.
- WGC is the zero-copy capture path; DXGI held frames are not poolable (opt-in, watchdog).
- Native child HWNDs (WebView2, preview fallback) always composite above an egui window that
  hosts them; design around airspace.
- Use `FERROUS_PERF_LOG=1`, `FERROUS_GPU_STATS=1`, `FERROUS_CAPTURE_STATS=1`,
  `FERROUS_STARTUP_LOG=1` for evidence.
- **Never re-add `-fflags nobuffer` to the Link's software decode child** (pipe stdin): the mpegts
  demuxer then emits 0 frames, on both FFmpeg 9.0.2 (gyan.dev) and the runner-pinned BtbN N-129398.
  The child's stderr is `Stdio::null()`, so it fails silently — a 0-frame decode, not an error.
- **Never share `CARGO_TARGET_DIR` across git worktrees.** Cargo can serve a crate artifact built from
  another tree, which shows up as phantom errors (functions that exist in the source reported missing).
  Give each worktree its own target dir.
- **Worktree admin dirs get pruned under us** (three times on 2026-12-04): `.git/worktrees/<name>`
  disappears, the worktree's `.git` file points at nothing, and every `git` command in it fails with
  `gitfile does not point to a valid repository`. **The working files are untouched** — only the link
  is gone. `git worktree repair` does *not* fix it (it reads the broken file first). Rebuild the link
  by hand: create `.git/worktrees/<name>/` holding `gitdir` = `<abs path>/.git`, `commondir` = `../..`,
  `HEAD` = `ref: refs/heads/<branch>`, then `git -C <worktree> read-tree HEAD` to restore the index.
  Check `git worktree list` before trusting a child agent's "committed" claim, and never `git add -A`
  in someone else's worktree (their build dirs are not ignored yet).
- **Beta scope (owner, 2026-12-04):** the beta is the merged P0 set + the OBS plugin UI + the
  accessibility/DPI pass + package/soak. Projector output, the transitions GPU mix pass, scene groups
  and studio mode's render half are post-beta and must not gate a release.
