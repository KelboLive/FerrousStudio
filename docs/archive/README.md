# Archive

Older plans, audits, measurements and work reports, kept for their history. **None of this is current.**
Each describes the app as it was when it was written, and some conclusions have since been proven wrong.
Current documents are one level up, in [docs](../README.md).

[qt/](qt/) is about an interface built on Qt that was tried and dropped in December 2026: its user guide, known issues,
release checklist, release decisions and mockups. The app you can download never used it.

| Document | What it covered |
|---|---|
| [BETA-SCOPE.md](BETA-SCOPE.md) | The reconciled beta scope: every owner scope item, post-beta feature and evidence-only item with its state, evidence file and what is still owed, plus the definition of done and the owner decisions the scope still needs. |
| [RELEASE-NOTES-1.2.0-beta.1.md](RELEASE-NOTES-1.2.0-beta.1.md) | The release note draft for the first beta: what it is, what you can do, what is new since 1.1.6, the known limitations, install/verify and how to report a problem. |
| [PROGRESS.md](PROGRESS.md) | The detailed work log: what was built, how it was verified and what was deferred. |
| [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md) | Measured before/after costs and the open performance items, by area. |
| [PIPELINE-REBUILD-BRIEF.md](PIPELINE-REBUILD-BRIEF.md) | What an OBS pipeline audit found, how it maps to Ferrous, and the rebuild backlog with acceptance criteria. |
| [BEYOND-OBS.md](BEYOND-OBS.md) | Designs that go further than OBS: shared encoder fabric, damage compositing, held-frame capture, filter fusion, GPU media, plugin isolation and more. |
| [DESIGN-TRANSITIONS.md](DESIGN-TRANSITIONS.md) | Design note: scene transitions in the compositor (GPU mix pass, frame-clock progress, audio ramp, device loss mid-transition), with the §7 invariants, acceptance tests and effort. |
| [DESIGN-STUDIO-MODE.md](DESIGN-STUDIO-MODE.md) | Design note: the preview/program pair — the second canvas publication, scene routing, the transition trigger, the three remote requests that answer 506 today, and the GPU cost marked as needing proof. |
| [DESIGN-PROJECTOR.md](DESIGN-PROJECTOR.md) | Design note: multiview and projectors — the window strategy (a second window over the shared ring), fullscreen per display, the grid `ferrous-multiview` already lays out, and the GPU budget for N projectors. |
| [DESIGN-SCENE-GROUPS.md](DESIGN-SCENE-GROUPS.md) | Design note: nested scenes, groups and clones — what the engine already resolves, the OBS semantics that differ, a container model that needs no schema break, the two compositor options and their cost, acceptance tests and effort. |
| [DESIGN-SOURCE-EDITOR.md](DESIGN-SOURCE-EDITOR.md) | Design note: the data-driven source editor — the 17-variant inventory and what the engine runs, the `ferrous_source_kinds_json` contract additions and the missing enumeration exports, grouped Add Source, a per-kind Properties body beside the transform tab, device-loss states and re-pick, the save/read-back flow, acceptance tests and effort by core/ffi/ui. |
| [DESIGN-STABLE-SOURCE-IDS.md](DESIGN-STABLE-SOURCE-IDS.md) | Design note: stable ids for saved sources (KI-27) — today's monitor-index, window-title and camera-name resolution and which misses are silent, the monitor path/LUID+target, HWND+class+process and MF device-path identities, the id → legacy → refuse resolution order, the no-version-bump compatibility decision, the "not found" failure path (source events and scene doctor), the cases that cannot be stable, acceptance tests and effort. |
| [DESIGN-AUDIO-PARITY.md](DESIGN-AUDIO-PARITY.md) | Design note: per-source audio — what is per-channel and what is already per-source (`SceneItem.audio_*`), the "a source is a channel" model and its change-guarded apply, balance, the `ItemPatch`/`ferrous_source_audio_json` additions, OBS import mapping, acceptance tests and effort. |
| [STARTUP-UI-BUDGET.md](STARTUP-UI-BUDGET.md) | Launch-time and idle-UI budget: GPU preview, lazy pipelines, deferred startup work, idle repaint, dock/backdrop caching. |
| [REBUILD-PROGRESS.md](REBUILD-PROGRESS.md) | One-page handoff: what the pipeline rebuild has landed, what is in flight, the next queue and pending decisions. |
| [OBS-RENDERING.md](OBS-RENDERING.md) | How OBS renders a frame and why its GPU cost is low, the Ferrous comparison, and the ranked candidate list. |
| [OBS-GPU-CATALOG.md](OBS-GPU-CATALOG.md) | Every OBS GPU/CPU saving mechanism, itemised: what it saves, whether Ferrous has it, what adopting it would buy and risk. |
| [WINDOWS-GPU-SCHEDULING.md](WINDOWS-GPU-SCHEDULING.md) | Windows/NVIDIA scheduling, capture APIs, browser costs, what the app controls versus what it must document, and how to measure without trusting one "GPU %". |
| [RENDERER-MICRO-AUDIT.md](RENDERER-MICRO-AUDIT.md) | The renderer at pass, draw, allocation and shader level: the small exact wins left, and what is already optimal. |
| [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) | The design that makes the program picture a GPU texture with optional CPU/NV12 views, consumer by consumer, in six stages. |
| [TEXTURE-FIRST-STAGE1.md](TEXTURE-FIRST-STAGE1.md) | The Stage 1 plan: `FrameId`, the canvas ring, per-canvas bind groups, the memo pin, tests and the kill switch. |
| [LOW-GPU-MODE.md](LOW-GPU-MODE.md) | The Low GPU/Streaming preset: preview caps, the budget model, the adaptive policy, the UI copy and the two-PR plan. |
| [GPU-CONTROL-PLAN.md](GPU-CONTROL-PLAN.md) | The reconciled GPU budget, the ranked P0-P3 actions and the ship order, with what had landed on its branch. |
| [ENCODER-SHARING.md](ENCODER-SHARING.md) | Sharing one NVENC session across stream/record/replay/Link: the sharing key, the packet hub, per-sink state, lifecycle and the staged plan. |

## Others

- [A11Y-AUDIT](A11Y-AUDIT.md)
- [A11Y-GAPS](A11Y-GAPS.md)
- [APP-ERIC](APP-ERIC.md)
- [APP-SPLIT-PLAN-2](APP-SPLIT-PLAN-2.md)
- [APP-SPLIT-PLAN](APP-SPLIT-PLAN.md)
- [APP-TRAY](APP-TRAY.md)
- [AUDIT-AUDIO](AUDIT-AUDIO.md)
- [AUDIT-CAPTURE](AUDIT-CAPTURE.md)
- [AUDIT-CPU](AUDIT-CPU.md)
- [AUDIT-GPU-PASSES](AUDIT-GPU-PASSES.md)
- [AUDIT-HANDLES](AUDIT-HANDLES.md)
- [AUDIT-OUTPUT](AUDIT-OUTPUT.md)
- [AUDIT-PERSISTENCE](AUDIT-PERSISTENCE.md)
- [AUDIT-QUEUE](AUDIT-QUEUE.md)
- [AUDIT-SUMMARY](AUDIT-SUMMARY.md)
- [AUDIT-TEXT-SCALING](AUDIT-TEXT-SCALING.md)
- [AUDIT-VRAM](AUDIT-VRAM.md)
- [BETA-CANDIDATE](BETA-CANDIDATE.md)
- [BETA-NOTES](BETA-NOTES.md)
- [BETA-READINESS](BETA-READINESS.md)
- [BETA-RELEASE](BETA-RELEASE.md)
- [BETA-RUNBOOK](BETA-RUNBOOK.md)
- [BETA-TEST-PLAN](BETA-TEST-PLAN.md)
- [CANVAS-DRAG](CANVAS-DRAG.md)
- [CANVAS-HANDLES](CANVAS-HANDLES.md)
- [CAPTURE-GPU-MATRIX](CAPTURE-GPU-MATRIX.md)
- [CAPTURE-VISIBILITY](CAPTURE-VISIBILITY.md)
- [DESIGN-PERSISTENCE](DESIGN-PERSISTENCE.md)
- [DOC-CONFLICTS](DOC-CONFLICTS.md)
- [DOGFOOD-BUILD](DOGFOOD-BUILD.md)
- [DOGFOODING](DOGFOODING.md)
- [ENC-PROBE](ENC-PROBE.md)
- [FFMPEG-STRATEGY](FFMPEG-STRATEGY.md)
- [HUNT-BINARY-STARTUP](HUNT-BINARY-STARTUP.md)
- [HUNT-DEAD-CODE](HUNT-DEAD-CODE.md)
- [HUNT-INCONSISTENCIES](HUNT-INCONSISTENCIES.md)
- [HUNT-LOGGING](HUNT-LOGGING.md)
- [HUNT-PANICS](HUNT-PANICS.md)
- [HUNT-PRESENT](HUNT-PRESENT.md)
- [HUNT-RSS](HUNT-RSS.md)
- [HUNT-SHARED-RING](HUNT-SHARED-RING.md)
- [HUNT-TESTS](HUNT-TESTS.md)
- [HUNT-UNDO](HUNT-UNDO.md)
- [HUNT-VENDOR](HUNT-VENDOR.md)
- [MEASURE-PROJECTORS](MEASURE-PROJECTORS.md)
- [MERGE-PLAN](MERGE-PLAN.md)
- [NEXT-AGENT-BRIEF](NEXT-AGENT-BRIEF.md)
- [OBS-PARITY](OBS-PARITY.md)
- [OBS-RENDER-REVIEW](OBS-RENDER-REVIEW.md)
- [PARITY-MATRIX](PARITY-MATRIX.md)
- [PERF-3D-ENGINE](PERF-3D-ENGINE.md)
- [PERFORMANCE](PERFORMANCE.md)
- [PERSISTENCE-IDENTITY-PLAN](PERSISTENCE-IDENTITY-PLAN.md)
- [PLAN-OBS-PLUGIN-HOST](PLAN-OBS-PLUGIN-HOST.md)
- [PLAN-STUDIO-MODE](PLAN-STUDIO-MODE.md)
- [PLAN-STUDIO-RENDER](PLAN-STUDIO-RENDER.md)
- [POLISH-LEDGER](POLISH-LEDGER.md)
- [PREFLIGHT](PREFLIGHT.md)
- [PREVIEW-GPU-COST](PREVIEW-GPU-COST.md)
- [ROADMAP-NEXT](ROADMAP-NEXT.md)
- [RUN-HANDOFF](RUN-HANDOFF.md)
- [SETTINGS-DIFF](SETTINGS-DIFF.md)
- [SETTINGS-HOTKEYS](SETTINGS-HOTKEYS.md)
- [SETTINGS-PRESETS](SETTINGS-PRESETS.md)
- [SETTINGS-SEARCH](SETTINGS-SEARCH.md)
- [SETTINGS-V2](SETTINGS-V2.md)
- [SPLIT-PLAN-RENDER-TIMING](SPLIT-PLAN-RENDER-TIMING.md)
- [UI-A11Y](UI-A11Y.md)
- [UI-COMPONENT-INVENTORY](UI-COMPONENT-INVENTORY.md)
- [UI-DPI](UI-DPI.md)
- [UI-POLISH-DOCKS](UI-POLISH-DOCKS.md)
- [UI-POLISH-MIXER](UI-POLISH-MIXER.md)
- [UI-POLISH-SETTINGS](UI-POLISH-SETTINGS.md)
- [UI-POLISH](UI-POLISH.md)
- [UI-REDESIGN-COVERAGE](UI-REDESIGN-COVERAGE.md)
- [UI-REFRESH](UI-REFRESH.md)

## Work reports

The [wip](wip) folder has the reports written during single pieces of work. Their raw data (recordings of
measurements, saved settings, screenshots) is no longer in the tree; it is in the Git history before this
folder was made.
- [CODE-MAP](CODE-MAP.md) (now part of [ARCHITECTURE](../ARCHITECTURE.md))
- [DECISIONS-OPEN](DECISIONS-OPEN.md)
