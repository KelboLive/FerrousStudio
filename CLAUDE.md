# CLAUDE.md — Ferrous Studio onboarding

This file is the entry point for an AI collaborator. Read it first, then follow the "read order".

## What this is

Ferrous Studio is a Windows streaming/recording app: a Rust engine (capture, compositor,
NVENC/FFmpeg outputs, audio, Ferrous Link) with two shells:

- `app/` — the **shipping** egui/eframe shell (1.1.x). Do not rewrite it casually.
- `ui-qt/` — the **in-progress** Qt 6.8/QML shell, talking to the Rust engine through
  `crates/ferrous-ffi` (C ABI).

Repository: `D:\Kelbo AI Dashboard Projects\FerrousStudio`, branch `ui/modern-shell`.
GPL-3.0-or-later. Qt is LGPLv3, KDDockWidgets GPL-2.0/3.0, wry MIT/Apache.

## Read order

1. `docs/REBUILD-PROGRESS.md` — where we are, what is in flight, next queue.
2. `docs/PIPELINE-REBUILD-BRIEF.md` — **the plan of record** for the pipeline; §6 metrics and
   §7 invariants are binding.
3. `docs/BEYOND-OBS.md` — the designs beyond OBS (B1–B12), with the status log.
4. `docs/GPU-BUDGET.md` — **binding**: no change may raise app GPU usage; measure before/after.
5. `docs/STARTUP-UI-BUDGET.md` — launch/idle targets.
6. Qt: `docs/QT-DECISIONS.md`, `docs/QT-UI-INVENTORY.md`, `docs/QT-ENGINE-ABI.md`,
   `docs/QT-LICENSING.md`, `docs/QT-PACKAGING.md`, `docs/QT-CI.md`.
7. `docs/PLUGIN-ISOLATION.md` for plugin-host/device-loss work.
8. `docs/ARCHITECTURE.md`, `docs/RUN-HANDOFF.md`, `docs/BENCHMARKS.md` for background.

## Ownership map

- Engine/render: `crates/ferrous-engine`, `ferrous-render` (`gpu.rs` compositor, B3/B4 caches,
  shared preview ring), `ferrous-core` (scenes/settings/frames).
- Capture: `crates/ferrous-capture` (DXGI/WGC held rings, MF media, browser).
- Encode/output: `ferrous-nvenc` (pools, session sharing), `ferrous-output` (FFmpeg, keyframes).
- Link/audio/plugins: `ferrous-link`, `ferrous-audio`, `ferrous-obs`, `tools/obs-host`.
- Multiview/projectors: `ferrous-multiview` (the logic: config, geometry, grid, validation — a plain
  rlib, link it from Rust) and `ferrous-multiview-ffi` (only the C exports over it; the Qt shell loads
  that DLL). Do not make the engine depend on the `-ffi` crate: a cdylib in the engine's dependency
  graph makes `ferrous_ffi.dll` re-export that crate's `#[no_mangle]` symbols.
- FFI: `crates/ferrous-ffi` + `include/ferrous.h` (cbindgen).
- UI: `app/` (egui, shipping) and `ui-qt/` (Qt, in progress).
- Docs: `docs/`. Do not rewrite the briefs; update task logs with evidence.

## Commands

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
pwsh -File tools/pipeline-budget.ps1
pwsh -File tools/gpu-probe.ps1 -Launch            # live GPU phases
pwsh -File tools/package-qt.ps1                   # Qt payload + zip
```

Qt build (VS 18 + Qt 6.8.3 at `D:\Qt\6.8.3\msvc2022_64`, KDDW at `D:\build\kddw-install`):

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
  -DCMAKE_PREFIX_PATH="D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" ^
  -DKDDW_QML_IMPORT_DIR=D:/build/kddw
cmake --build ui-qt\build
```

In a **worktree**, add `-DWEBVIEW2_SDK_DIR="<main tree>\qt-webview-spike\sdk\build\native"` (that
directory is not tracked, so a fresh checkout fails at `CMakeLists.txt:38` without it) and build into
the worktree's own `ui-qt\build-<lane>`. Give the worktree `<lane>\target` as a **junction** to the
main tree's `target` — CMake copies `<worktree>\target\release\*.dll` next to the exe.

Verify, two tiers — the full suite is ~7 min and every lane used to pay it twice:

```powershell
# a lane's smoke: boot prelude (engine up + first shared frame), then its own cases (~1-2 min)
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"   # else a GUI-subsystem exe logs nowhere capturable
ui-qt\build-<lane>\ferrous_qt.exe --verify-smoke --verify-from A --verify-to B --verify-dir ui-qt\build-<lane>\verify
# the full evidence run: every case, what a merge and a release are gated on (~7 min)
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
```

A smoke run ends with `[verify] summary: ... RESULT=PASS|FAIL` and exits 1 on a failed assertion; a
jump into a block that does not open its own dock wedges, and a three-minute watchdog aborts it.

Only one `ferrous_qt` may run at a time (single-instance lock and one global hotkey); lanes take the
lock file described in `docs/QT-CI.md` before verifying, and the merge runs the full suite once.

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
  panels, settings, source kinds, styling, hotkeys or non-regression perf work — those go in Qt.
  A change touching `app/` must name its exception in the commit message.
- Commit messages explain the measured change. Update the task log/result line in the brief.

## Current queue (the live list is `docs/AUDIT-SUMMARY.md` §6; this is the short version)

**Open and measured, in the audit's order:** **#16** stop cloning and uploading the source frame
(~1.7 of the 2.6 ms CPU-source composition), **#14** release the Link sender's JPEG scratch on idle
(87/155/348 MB), **#25b** trim the per-source capture `FramePool` on idle (58/103/232 MB), then
**#25** the two always-allocated BGRA readback slots and **#35** the media double conversion.

**Landed — do not re-open without checking the code first:** output lifecycle
(`ferrous-output/src/lifecycle.rs`: `StopOutcome`, `StopReport`, `bytes_written`), the vertical canvas
and its demand gate (`vertical_demanded`), the startup budget (#34), the source "unchanged" serial
(`frame_serial` on basic/browser/dxgi), the egui A/B ring sizing (#10 —
`SHELL_DRAWS_THE_PREVIEW_RING = false` is in, the screen claim is owed), the output converter's
scale/convert allocations, and the Qt shell (removed; the tag
`qt-dogfood-2026-12-08-b2` is the record).

**Ambiguous — read the row's source document before acting:** #25 (laziness unproven),
#35 (cameras covered by `cpu_wanted`; media unclear), #36 (nested-scene GPU compose).

Owner decisions live in `docs/DECISIONS-OPEN.md`; the hardware validation matrix is the owner's.
1.1.6 artifacts predate all of this and are rebuilt only when preparing a release.

## Gotchas

- If `cargo` panics in `tract-linalg`'s build script with a missing path under `x86_64/...`, the
  registry extraction is corrupt (seen twice on this PC, likely antivirus scanning): delete that
  one directory under `D:\Rust\cargo\registry\src\index.crates.io-*\tract-linalg-0.23.11` and
  rebuild; the `.crate` in the cache is intact.
- `target/` is disposable and may have been cleaned; a full Rust rebuild takes several minutes.
- KDDW's `com/kdab/dockwidgets` is **not** installed by `windeployqt`; `package-qt.ps1` stages it.
- Qt 6.8.3 `qml.exe` silently fails on fractional `font.pixelSize`; use integers.
- KDDW QML frontend: no tab reordering (`moveTabTo` no-op), no side bars (crash), non-transactional
  `LayoutSaver` (the shell validates and rolls back).
- Shared preview: ring texture needs `COPY_DST`; fence `free_value = signal + 1`; Qt signals from
  `afterFrameEnd`; check the LUID before opening.
- WGC is the zero-copy capture path; DXGI held frames are not poolable (opt-in, watchdog).
- Native child HWNDs (WebView2, preview fallback) always composite above QML; design around
  airspace.
- Use `FERROUS_PERF_LOG=1`, `FERROUS_GPU_STATS=1`, `FERROUS_CAPTURE_STATS=1`,
  `FERROUS_STARTUP_LOG=1` for evidence.
- **Never share `CARGO_TARGET_DIR` across git worktrees.** Cargo can serve a crate artifact built from
  another tree, which shows up as phantom errors (functions that exist in the source reported missing).
  Give each worktree its own target dir; CMake needs `<tree>\target\release` for the DLLs, so point
  that one path at the main tree with a junction instead of sharing the cargo dir.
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
