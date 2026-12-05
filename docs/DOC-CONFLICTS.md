# Doc conflicts: tester docs vs the tree

Read-only reconciliation, 2026-12-04, working tree `ui/modern-shell`. Nothing was built or run.

## 1. GPU device loss — KI-05 vs §1.1

**Claim A:** `KNOWN-ISSUES.md:53` — "**No device-loss recovery (M2).** … the event reads `GPU device
lost`. Nothing rebuilds the renderer or encoder sessions."
**Claim B:** `BETA-RELEASE.md:36` — "GPU device loss | detection, rebuild, output survival, `gpu`
stats, Qt banner and preview re-open | committed".
**What the code does:** `crates/ferrous-engine/src/lib.rs:5345` `publish_device_loss` sets
`gpu_device_lost`/`gpu_recovering` and queues "The GPU device was lost (…). Rebuilding the GPU
compositor."; `:5442` `rebuild_compositors` "Replaces both compositors after a device loss"; `:5593`
clears the flags on recovery. The shell banners it (`ui-qt/sharedpreviewcontroller.cpp:222-225`) and
re-opens the ring (`:263` `gpuReopenCount`). Outputs survive:
`crates/ferrous-engine/tests/device_loss_output_e2e.rs:438-460`.
**Which is right:** B. KI-05 is wrong, including the event text: `ui-qt/enginebridge.cpp:4602` falls
back to "GPU device lost" only when the engine message is empty.
**Corrected one-liner:** "GPU device loss is recovered in place: the compositor rebuilds, outputs
survive (a zero-copy recording rolls a new segment) and the preview re-opens with a GPU reset banner.
A real TDR is untested here."

## 2. Transitions — KI-03 vs §1.1

**Claim A:** `KNOWN-ISSUES.md:51` — "**No canvas editing, Studio Mode or transitions.** … scenes
switch directly."
**Claim B:** `BETA-RELEASE.md:32` — "picker for all eight engine kinds (cut, fade, fade_to_color,
swipe, slide, stinger, track matte, luma wipe), collection default plus per-scene override |
committed".
**What the code does:** `ui-qt/TransitionEditor.qml:35-44` lists those eight `id`s;
`crates/ferrous-core/src/scene.rs:925-965` defines those `TransitionKind` variants;
`crates/ferrous-engine/src/lib.rs:4708` applies them (`transitions::apply(kind, &from, &to, p)`), with
stinger/matte at `:4635-4706`; the default is already `TransitionKind::Fade` (`scene.rs:1046`). The
editor is used at `ui-qt/SettingsDialog.qml:877` and `ui-qt/SceneTransitionDialog.qml:127`.
**Which is right:** B for transitions. The rest of A stands: the preview is output-only and Studio
Mode has no render half. "Scenes switch directly" is false (300 ms fade by default).
**Corrected one-liner:** "No canvas editing and no Studio Mode; scenes switch with the configured
transition (all eight kinds, collection default plus per-scene override). The GPU mix pass is
post-beta."

## 3. Source kinds — KI-06 vs §1.1

**Claim A:** `KNOWN-ISSUES.md:54` — "**Add Source offers four kinds only:** Color, Test Pattern,
Display Capture (monitor 1, cursor) and Application Audio (empty process name)."
**Claim B:** `BETA-RELEASE.md:30` — "data-driven Add Source from the catalog with grouped menu and
pick-first creation, generated per-source editor, monitor/window/camera/audio/scene/file pickers".
**What the code does:** `crates/ferrous-ffi/src/capture.rs:685-928` holds 18 catalog entries, served
by `ferrous_source_kinds_json` (`:982`); `ui-qt/AddSourceMenu.qml:52-54` builds its rows from
`engineBridge.sourceKinds`, wired at `ui-qt/SourcesPanel.qml:719-721`. Native Plugin Source is
catalogued but unavailable without a plugin DLL (`capture.rs:880-889`).
**Which is right:** B for this tree; A only for a build cut without `feat/source-editor`, which
`BETA-RELEASE.md:30` still marks `branch` - this tree has that branch's files.
**Resolved (2026-12-05):** KNOWN-ISSUES KI-06 is removed (F-10 records the fix); this section stays as
the history of the conflict.
**Corrected one-liner:** "Add Source is generated from the engine catalogue (18 kinds, pick-first
editors for devices and files); Native Plugin Source needs a plugin DLL. A build without
`feat/source-editor` offers four."

## How to fix

| Document | Sentence to change | Effect |
|---|---|---|
| `KNOWN-ISSUES.md:53` | whole KI-05 row, as above | widens |
| `BETA-RELEASE.md:604`, `BETA-NOTES.md:57` | "A GPU reset or driver update is not recovered automatically; restart the app." | widens |
| `BETA-NOTES.md:91-93` | "We expect to need a restart" (§6.2) | widens |
| `USER-GUIDE.md:33`, `:876` | "GPU device-loss recovery … Not implemented; restart (KI-05)." | widens |
| `KNOWN-ISSUES.md:51` | drop "or transitions", "scenes switch directly", and the transitions half of the workaround | narrows the gap |
| `USER-GUIDE.md:866`, `QT-UI-INVENTORY.md:71` | the "Studio Mode, transitions, projector, multiview" list; remove transitions | narrows |
| `KNOWN-ISSUES.md:54` | KI-06 row, as above, keeping the branch condition | narrows |
| `BETA-RELEASE.md:595-596`, `BETA-NOTES.md:31`, `:48` | the four-kind lists; change only once the branch is merged | widens |

## Not a contradiction

- **KI-01 vs §1.1 (multiview/projector).** §1.1 never claims multiview output; it lists 16 docks.
  §1.2 defers output (`BETA-RELEASE.md:57`, repeated at `:600`). KI-01 is
  correct: `ui-qt/MultiviewPanel.qml:13-15` — "edits and previews configuration only. The P1-6
  renderer … does not exist yet, and no projector window is opened." Both are true.
- **KI-05 vs §1.2's real-TDR row** (`BETA-RELEASE.md:64`). Recovery is implemented and tested with
  forced loss; a real hardware TDR has not been seen. Both hold.
