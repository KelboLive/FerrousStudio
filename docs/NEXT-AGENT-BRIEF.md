# Next agent brief — the UI refresh implementation

**Purpose.** One page to hand a fresh agent the largest coherent piece of work left: implement the UI refresh that
already has mockups, without touching the engine and without inventing anything. Everything here is checked against the
tree at `2c71b88`; if a line disagrees with the code, the code wins and this page gets fixed.

> **Superseded (2026-12-09) — the work it hands off no longer exists.** This page starts the Qt UI
> refresh. The Qt shell was frozen at `qt-dogfood-2026-12-08-b2` (`df857c8`) and removed on
> `cleanup/remove-qt` (`baabbad`), so the files it names (`Theme.qml`, the `Ferrous*.qml` controls,
> `ui-qt\build`, `--verify`) are not part of the product; do not start waves 1–4. The live queue is
> `AUDIT-SUMMARY.md` §6 with `REBUILD-PROGRESS.md` for context.

**Read first, in order:** `docs/mockups/README.md` (the rules and which page is canonical), `docs/UI-REDESIGN-COVERAGE.md`
(what is designed, what is not), `docs/GPU-BUDGET.md` and `docs/STARTUP-UI-BUDGET.md` (binding limits),
`docs/PIPELINE-REBUILD-BRIEF.md` §7 (invariants), `docs/BETA-RELEASE.md` §1 (scope).

## The package: waves 1–3

| Wave | Deliverable | Owns |
|---|---|---|
| 1 | Tokens in `Theme.qml`; the 7 `Ferrous*.qml` controls re-skinned to the kit; a real **icon set** (new module, one stroke style, sizes 12/14/16/20/24); the 21 kit parts as components (scrollbar, tooltip, menu, tabs, splitter, focus ring, drag ghost, toast, status bar, loading, empty, banner, chips, table, number, colour, file, progress, kbd, staged diff, tally key) | `Theme.qml`, `Ferrous*.qml`, new `Icon.qml` + icon sources |
| 2 | Chrome: app bar (`Toolbar.qml`), `DockRail.qml`, `StatusBar.qml`, dock headers, tab strip restyle, `FerrousDialog.qml` frame, toasts, **command palette** (new) | those files + new palette component |
| 3 | Session surfaces: `ScenesPanel`, `SourcesPanel`, `PropertiesPanel` **including `SourceEditor.qml`/`SourceField.qml`**, `PreviewPanel`, `ControlsPanel`, `MixerPanel`, `TikTokChatDock` | those panels only |

Reference mockups: `ui-studio-v4.html`, `ui-controls-settings.html`, `ui-tiktok.html`, `ui-kit.html`, `ui-mixer-obs.html`,
`ui-mixer-vertical.html`, `ui-data-docks.html`, `ui-editing-docks.html`, `ui-switches.html`.

## Deliberately out

- **Wave 4** — First run, Setup, Pre-flight, Diagnostics, OBS import, scene transitions, OBS property form, pad editor.
  Their designs are being drawn now; check the coverage map §3/§3b before starting one. Do not invent them.
- **No engine changes.** No new GPU passes, no new render work, no new threads.
- **No `app/` feature work.** The egui shell is in soft maintenance (`BETA-RELEASE.md` §1.3); fixes only.
- **Nothing in `release/` or `dist/`.** Nothing published, tagged or signed.

## Gates (all of these must be true, with evidence in the commit)

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cmake --build ui-qt\build                       # a11y lint must print 0 fractional font.pixelSize
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify   # full suite, ~15 min, must PASS
pwsh -File tools/package-qt.ps1                  # payload still builds
```

- Full suite green, and the screenshot count does not drop.
- **Zero stock Qt controls** (`--verify` audits them panel by panel); a11y lint clean.
- `STARTUP-UI-BUDGET.md` unchanged or better; `GPU-BUDGET.md` not busier.
- One `ferrous_qt` at a time: it holds a single-instance lock and a global hotkey. Never run two.
- A lane's own smoke: `--verify-smoke --verify-from A --verify-to B`. A jump is only safe if the block opens what it
  captions; if a case needs a fixture, create it in the case (see case 353).

## Design rules that are not negotiable

Palette roles: accent `#5f8bff` = action, cyan `#22d3ee` = reporting, red `#ff4d6d` = on air/destructive **only**,
amber `#ffc04d` = needs a decision, green `#37e0a0` = healthy. Nothing below 9 px; integer `font.pixelSize` only.
Radius 2 / 3 / 6 / 8 / 12 / 14 / 999. No iOS-style switches: an output is armed with a tally key; a switch only for an
immediate preference. Meters paint the scale once and clip the lit part — never squeeze a gradient into the fill.
Staged diff for anything applied as a group. A disabled control says why; errors are inline with the engine's own text;
a number is never invented (`samples == 0` is "no data").

## Known traps

- `.git/worktrees/<name>` gets pruned under us; the files survive, the link does not. Rebuild `gitdir`/`commondir`/`HEAD`
  by hand and `git read-tree HEAD`, or work in the main tree.
- Never share `CARGO_TARGET_DIR` across trees. A worktree needs its own, plus
  `-DWEBVIEW2_SDK_DIR=<main tree>\qt-webview-spike\sdk\build\native`.
- KDDW: no tab reordering, no side bars (crash), non-transactional `LayoutSaver` (the shell validates and rolls back).
  WebView2, VST3 editors and projector windows are native children and composite above QML.
- Use `FERROUS_PERF_LOG=1`, `FERROUS_GPU_STATS=1`, `FERROUS_CAPTURE_STATS=1`, `FERROUS_STARTUP_LOG=1` for numbers.

## How to work

One task per branch; keep the change inside the task's files. Any speed claim needs before/after from `render_bench`,
the pipeline budget or `gpu-probe`; any pixel change needs parity numbers. Commit messages say what was measured. Update
the row in `docs/UI-REDESIGN-COVERAGE.md` when a surface actually lands — not when it is mocked.

## What just landed (context, not instructions)

`2c71b88` restored two declarations a merge dropped, which had made every panel audit throw and every full run end in
the watchdog; it also gave `FERROUS_EV_SOURCE_ERROR` a bridge case so a source's error is visible while the Sources dock
is hidden. If the suite is red when you start, that is yours to diagnose first — a red gate is not a baseline.
