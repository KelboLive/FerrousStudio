# Apply plan — authored lanes to a beta build

**Purpose.** Everything under `docs/wip/` was authored without a build. This is the order that keeps the tree
compiling and the verify suite meaningful. One step at a time: copy, build, `--verify-smoke`, then the next.

**Rules.** Never apply two steps without a build between them. Never rebuild while `ferrous_qt` is running. If a
smoke fails, the step is reverted before the next one — do not stack a second lane on a red step.

| # | Step | Files | Gate |
|---|---|---|---|
| 0 | Base | current tree at the last green suite | full suite PASS |
| 1 | Theme tokens | `wip/focus/theme.diff` (focusRing, focusOffset) | build; no verify change |
| 2 | Kit controls A | `wip/w1a/*.qml` → `ui-qt/` | build + smoke 217/221/225 (a11y), 101/103/105 (theme ring) |
| 3 | Kit controls B | `wip/w1b/*.qml` → `ui-qt/` | build + smoke 286..303 |
| 4 | Focus sweep | `wip/focus/controls.diff`, **rebased onto 2–3** — the new components already draw rings, so apply only the colour/offset change and the `focusRingWidth` addition | build + cases 340–342 |
| 5 | Kit parts | `wip/w1c/*.qml` (toast, stack, banner) — inert until wired | build only |
| 6 | Chrome | `wip/w2/Toolbar.qml`, `wip/w2/DockRail.qml`, `wip/w2b/StatusBar.qml` → `ui-qt/` | build + 101/103/105, 340–342; fix `Main.qml` toast `topMargin` to `toolbar.appBarHeight + 12` |
| 7 | Panels | sources `w3a`, scenes `w3b`, mixer `w3c`, controls `w3d` | build + smokes 233–236 (mixer), 286–303 (sources), scenes cases |
| 8 | Preview / TikTok / soundboard | `w3e`, `w3f`, `w3g` | build + preview cases 3–6, 216 |
| 9 | Settings / transitions | `w4/settings.diff`, `w4b/*` | build + settings cases (schema, staged footer) |
| 10 | Dialogs | `wip/dialogs/*.qml` (Properties, Filters) — inert until the source menu exists | build only |
| 11 | Palette wiring | `wip/palette/FerrousCommandPalette.qml` + `Main.qml` `onCommandsRequested` | build + keyboard case |
| 12 | Icons | `wip/icons-build/cmake.diff` + `payload.diff` | configure must generate variants; build; smoke |
| 13 | OBS importer | `wip/import/duplicate-names.patch` (Rust) | `cargo test -p ferrous-core -p ferrous-obsimport-ffi` |
| 14 | A11y | `wip/a11y/a11y.diff`, `wip/reorder/reorder.diff` | build + a11y cases |

**Order constraints that are not obvious**

- 2–3 before 4: the focus diff targets the *original* components; the new ones already draw a ring.
- 6 after 2–3: the toolbar uses `FerrousButton.focusRingWidth`, which only exists after the focus change.
- 7 before 8: the panels host `DockRail`, whose height changed in 6.
- 10 before 11 or vice versa: both need a source context menu that does not exist yet; the palette can land first
  because it is caller-fed, the dialogs cannot be reached until the menu does.
- 12 last among UI steps: the resource list is fixed at configure time, so it forces a full reconfigure.

**Known merge edits outside the authored files**

- `Main.qml`: toast `topMargin` (6), command-field handler (11), source context menu (10/11 prerequisite).
- `Toolbar.qml`: `themeButtonRingWidth()` reads `focusRingWidth` (already patched in `wip/w2`).
- Nothing in the engine.
