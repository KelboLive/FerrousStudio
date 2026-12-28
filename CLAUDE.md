# CLAUDE.md: notes for an AI collaborator

Read this first, then `docs/ARCHITECTURE.md`.

## What this is

Ferrous Studio is a Windows recording and streaming app in Rust. `app/` is the window (egui), and `crates/` is the
engine: capture, drawing, NVENC and FFmpeg outputs, sound and Ferrous Link. GPL-3.0-or-later.

Work happens on `ui/modern-shell`, the default branch. `main` is the older 1.1.4 line.

A second interface, built on Qt, was dropped on 2026-12-09. Pages about it are in `docs/archive/qt`. The tag
`qt-dogfood-2026-12-08-b2` is the record of that code. Comments that mention "the Qt shell" are left over from it.

## Read next

1. `docs/ARCHITECTURE.md`: how it fits together and where things are.
2. `CONTRIBUTING.md`: the checks to run.
3. `docs/GPU-BUDGET.md`: no change may raise the app's graphics card use without a measured reason.
4. `docs/PLUGIN-ISOLATION.md` and `docs/DEVICE-OWNERSHIP.md`, for plugin crashes and graphics card resets.

`docs/archive/` is history. The code cites some of it, and `docs/archive/PIPELINE-REBUILD-BRIEF.md` §7 lists the rules the
render pipeline has to keep. Check the code before relying on anything else in there. Raw output of the measuring scripts
goes to `docs/wip/`, which is not committed.

## Starting a new session

When the owner asks for a new session, do two things in order:

1. **Write a handoff first** — a short markdown file under `docs/wip/` (not committed) capturing the goal,
   what is already done, the grounded findings (with file:line references), the constraints and ground rules
   that still apply, the open questions, and a clear "next move" section.
2. **Create a new session in this directory** whose first prompt is "read `<handoff path>` and continue from
   its next-move section," plus the standing owner rules (measure before/after, `docs/GPU-BUDGET.md` is
   binding, nothing merged/pushed/tagged/signed without the owner's approval).

A handoff never merges, pushes, tags or signs anything on its own.

## Commands

```powershell
cargo check -p ferrous
cargo test -p ferrous
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
python tools/check_links.py
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
pwsh -File tools/pipeline-budget.ps1
pwsh -File tools/gpu-probe.ps1 -Launch
```

## Ground rules

- **Nothing is published, tagged, signed or merged without the owner's approval.** That includes `main`.
- The owner uses OBS as the yardstick: familiar, professional, light on the graphics card with the preview on.
- Show a picture before changing how something looks. Use `kit.rs`, `sheet.rs`, `theme.rs` and `icons.rs`, and write
  labels in plain words.
- Measure. A speed change needs before-and-after numbers; a change to the picture needs a quality comparison.
- Never break the pipeline rules: the render thread never waits, queues have a limit, fences instead of sleeps, read back
  only what a frame needs, idle stays idle, the encoder uses the same card, and the processor can always take over.
- Say what was not tested. The automatic checks have no graphics card, microphone or camera.
- Keep `README.md`, `docs/GUIDE.md` and `docs/KNOWN-ISSUES.md` true in the same change.
- Add a line under `## Unreleased` in `CHANGELOG.md` for anything a user would notice.

These symbols are checked by `tools/check-doc-claims.ps1` because older notes were wrong about them: outputs end through
`StopOutcome` / `StopReport` (with `bytes_written`) in `ferrous-output`, and the vertical canvas is only drawn when
`vertical_demanded` says so. Sources report an unchanged picture through `frame_serial`.

## Gotchas

- If `cargo` panics in `tract-linalg`'s build script with a missing path under `x86_64/...`, the
  registry extraction is corrupt (seen twice on this PC, likely antivirus scanning): delete that
  one directory under `D:\Rust\cargo\registry\src\index.crates.io-*\tract-linalg-0.23.11` and
  rebuild; the `.crate` in the cache is intact.
- `target/` is disposable and may have been cleaned; a full Rust rebuild takes several minutes.
- Shared preview: ring texture needs `COPY_DST`; fence `free_value = signal + 1`; check the LUID
  before opening.
- Every capture path copies each picture into its own ring once, on the GPU. DXGI pictures are never
  held: a held one can stop the desktop's duplication for good.
- Browser sources share **one** browser and never two. Each source's page is closed on every way out,
  pages nobody owns are closed, and on Windows the browser runs in a job with a process and memory
  limit, started suspended so nothing escapes it. After a change there run
  `cargo run --release -p ferrous-capture --example browser_stress` (all scenarios); for the Link,
  `-p ferrous-link --example link_stress`.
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
