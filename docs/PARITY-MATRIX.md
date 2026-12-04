# Parity matrix: Qt shell vs egui 1.1.x and OBS Studio

**Branch:** `ui/modern-shell` · **HEAD:** `44e382c` (2026-12-04) · **Written:** 2026-12-04
**Question answered:** what does the Qt shell (`ui-qt/`) still lack before it can be called a
total replacement for the shipping egui shell (1.1.x) and for OBS Studio's core workflow?

**Method.** Every row was checked against committed `44e382c`: commit log, `app/src`, `ui-qt`,
`crates/*-ffi` headers/READMEs and `docs/`. No build was run, so runtime claims are
code/README/committed-evidence claims, not observations. The tree moved while this page was being
written: at the final check, other agents had uncommitted work in `crates/**`, `ui-qt/**` and
`tools/**` (including an M2-stage-4 change in `crates/ferrous-ffi`) and untracked design notes
(`DESIGN-STUDIO-MODE.md`, `DESIGN-TRANSITIONS.md`). Rows are pinned to the commit; **uncommitted work
is not counted as done**. Where a note or a doc contradicted the code, the code path was checked and
the row follows the code (see S-08). Nothing in `ui-qt/**`, `crates/**`, `tools/**` or
`installer/**` was edited to write this page.

**Status vocabulary**

| Status | Meaning |
|---|---|
| `done` | The capability exists in the Qt shell. Evidence names the commit and/or file:line. No shell work remains for parity. |
| `partial` | A usable path exists, but a named user-visible part is missing or limited. |
| `missing` | No Qt path was found. The evidence column says how that was checked. |
| `different by design` | A documented decision or upstream constraint, not work to schedule. |

**References**

- **egui** — the shipping `app/` shell on 1.1.x (the current fallback).
- **OBS** — OBS Studio 30/31 behaviour (sources, filters, transitions, mixer, outputs, obs-websocket v5).
- **egui+OBS** — both expect it.
- **crate** — an ABI library exists but neither shell has a UI yet (stated explicitly where true).

**Effort** is in agent-hours for implementation **plus** the evidence run the row needs. It excludes
review, release packaging and the out-of-scope items in §10. Ranges are planning numbers, not
measured durations.

---

## 0. Headline

**93 rows.** 23 are `done`, 27 are `partial`, 41 are `missing`, and 2 are `different by
design`. The remaining work is **≈1,352–2,278 agent-hours**, of which **≈124–218 h is the four-row
P0**.

The important finding is not "the panels are missing". Most panels exist and are engine-backed. The
first-week blockers are:

1. **Nothing is persisted.** The engine starts from defaults; scenes, settings, hotkeys and the
   chosen theme are lost at exit (`KI-07`, `docs/BETA-RELEASE.md` §1.2). A streamer loses their
   scene collection on the first restart.
2. **Only four source kinds can be added**, and **no source has a settings editor**. Display Capture
   is hard-wired to monitor 0; there is no Window, Game, Camera, Media, Image, Text, Browser, Scene,
   Clone or Link entry (`KI-06`). The engine supports 17 kinds (`crates/ferrous-core/src/scene.rs:9`),
   but `ferrous-ffi` has **no capture-enumeration ABI** (no monitor/window/camera/process list), so a
   picker needs new exports, not just QML.

**Correction: transitions are not cuts.** The engine already plays the collection's transition on
every program change (default **Fade / 300 ms**; `SceneCollection::transition`,
`crates/ferrous-core/src/scene.rs:1001-1020`, engine `ferrous-engine/src/lib.rs:3826-3873`). What the
shell lacks is a way to choose the kind/duration and edit per-scene overrides (S-08), plus the studio
trigger (S-10). That is P1, not P0. The older "immediate cut" wording in `KI-03` and
`REMOTE-PROTOCOL.md` should be corrected with a pixel test; it is a documentation defect, not a
missing feature.

**Documentation correction found while verifying.** `KI-09` groups *templates, scene doctor,
watchdog, loudness advice, automation and chat rules* as "no UI" gaps. That is true, but the
implication that all of them are egui parity is not: only **scene templates** have an egui reference.
The loudness **meter** exists in both shells, but the advice/targets are ABI-only; scene doctor,
watchdog, automation and chat rules are **ABI crates with no shell in either app**. Their rows below
say "crate" and cannot be justified as egui parity. Conversely, `KI-26`'s accessibility list is stale:
`3297d0e` shipped the focus rings, contrast fixes, keyboard lists and dialog clamping it describes
as missing; only the tail in U-10..U-12 remains.

### Counts and effort by area

| Area | Rows | done | partial | missing | by design | Effort (agent-h) |
|---|---:|---:|---:|---:|---:|---:|
| 1. Panels and docks | 19 | 1 | 5 | 13 | 0 | 396–654 |
| 2. Scenes, sources, transitions | 19 | 2 | 6 | 11 | 0 | 418–710 |
| 3. Audio | 9 | 5 | 1 | 3 | 0 | 56–96 |
| 4. Outputs | 9 | 6 | 1 | 2 | 0 | 32–52 |
| 5. Remote control | 5 | 1 | 1 | 3 | 0 | 108–176 |
| 6. Plugins | 7 | 1 | 2 | 4 | 0 | 148–248 |
| 7. Settings and UX | 17 | 4 | 7 | 5 | 1 | 180–312 |
| 8. Correctness and robustness | 7 | 3 | 2 | 1 | 1 | 20–40 |
| **Total** | **92** | **23** | **25** | **42** | **2** | **1,358–2,288** |

`partial` and `missing` both carry priorities in §9; `done` and `by design` do not.

---

## 1. Panels and docks

The Qt shell has 16 KDDW dock ids (`ui-qt/Main.qml:946-1118`) and schema v10 persistence
(`ui-qt/docklayoutcontroller.cpp`). The egui shell has 12 dock variants plus custom browser docks
(`app/src/layout.rs:19-38`). The gap is not the dock host; it is the content of the panels that have
no Qt equivalent and the content of two panels that are schematic today.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| P-01 | Core dock set: Scenes, Sources, Preview, Controls, Properties, Mixer, Stats, Performance | egui+OBS | done | `ui-qt/Main.qml:946-1118`; `c792658`, `73b229f`, `6bcce9b`, `d9152ba` | — | 0 |
| P-02 | Live vertical canvas preview | egui | partial | `VerticalPanel.qml:12-14` ("SCHEMATIC PREVIEW"); `docs/KNOWN-ISSUES.md` KI-02. The editor writes real placements (`776cd2a`), but the shared ring publishes the program canvas only and `ferrous_preview_set_config` is never called by `ui-qt` (grep: no `preview_set_config`). | A second shared ring/slot (or a vertical generation) sampled in the Vertical dock, with the same fence/LUID rules as the program ring and a `gpu-probe` measurement. | 40–70 |
| P-03 | Multiview renderer and multiview projector window | egui+OBS | missing | `MultiviewPanel.qml:13-15` "P1-6 renderer ... does not exist yet"; geometry ABI `1959504`. No `QQuickWindow`/projector code in `ui-qt` (tree search for `Projector`/`Screen` finds only config fields). The **config** half is done: `ferrous.multiview/2` (`crates/ferrous-multiview-ffi`) adds `output` and display-indexed projector windows `{display, fullscreen, label, tiles}`, keeps `/1` working and validates display indexes against the shell's count (O-10). | The P1-6 auxiliary pass consumes the same `ferrous.multiview` geometry, draws real scene textures per tile, opens a display-picked fullscreen/windowed multiview projector, with render-bench numbers and a `GPU-BUDGET.md` classification. | 60–110 |
| P-04 | Program and source projector windows | egui+OBS | missing | egui has two viewports (`app/src/app.rs:2233-2409`); `ui-qt` has none (no second `Window`, no `Screen` assignment). | A `QQuickWindow` per projector on a chosen screen, double-click fullscreen, Esc/double-click exit, cursor hidden, live texture via the shared-preview path (or a dedicated ring), and a re-open path after a device rebuild. | 40–60 |
| P-05 | Scene templates in the Scenes dock | egui | missing | egui has six templates (`app/src/app.rs:132-169`, `6758-6815`); Qt adds a blank scene only (`ScenesPanel.qml:81-86`). | The Scenes "+" offers Blank/Screen/Chatting/Gameplay/Tutorial/Starting soon and creates the documented sources, then places them once native sizes arrive. | 16–24 |
| P-06 | Template library: save/apply/merge a scene | crate | missing | `crates/ferrous-templates-ffi/README.md` (`0ec7515`); not staged by `tools/package-qt.ps1` (grep: no `templates_ffi`). | A Templates panel/dialog listing the store, "Save scene as template", "Apply" with fresh ids and nested-scene rewrite, "Merge collection" with a report, and a staging assert. | 20–32 |
| P-07 | Scene doctor (collection validation/repair) | crate | missing | `crates/ferrous-scenecheck-ffi` (`54983b4`); not staged; no panel in `ui-qt`. No egui UI either (grep `scenecheck`/`doctor` in `app/src`: none). | A "Check scene collection" panel with codes/severities/paths, an opt-in id-preserving repair preview, apply, and a read-back; staging + verify evidence. | 16–24 |
| P-08 | Watchdog incident panel | crate | missing | `crates/ferrous-watchdog-ffi` (`4b5a20e`); not staged; no panel. No egui UI. | Per-kind incident rows (fps, bitrate, reconnect, encoder drops, GPU stalls, render overrun) with hysteresis state and advice-only text; explicitly no automatic action. | 20–32 |
| P-09 | Loudness gain advice and −14/−16/−23 LUFS targets | crate | missing | Meter is live (`6faf7ef`, `39c8913`, `6bcce9b`); `crates/ferrous-loudness-ffi` (`aba6b32`) provides advice and is not staged; no advice row in `MixerPanel.qml`. | A mixer/Properties block that shows target, integrated LUFS, true peak and the crate's ceiling-clamped gain advice, plus a one-click "apply to master" that goes through the existing fader path. | 8–12 |
| P-10 | Automation rules (timed/event triggers) | crate | missing | `crates/ferrous-automation-ffi` (`6f94cc7`); not staged; no panel. No egui UI. | A rules list (every, daily, on_output, on_scene, on_startup, on_watchdog), enable/disable, cooldown state, action picker and a confirmation for destructive actions; persistence of the returned state document. | 24–40 |
| P-11 | Chat rules, commands and gift triggers | crate | missing | `crates/ferrous-chatrules-ffi` (`e4e6911`); not staged. The Qt chat dock is a read-only feed (`ui-qt/TikTokChatDock.qml`); no rule UI. No egui UI. | A moderation/commands panel over the TikTok room feed: filters, allowlists, caps, cooldowns, gift triggers, replies/actions, with a deterministic preview of a message. | 24–40 |
| P-12 | Recording presets and the speed/quality benchmark | egui | missing | egui window at `app/src/presets_ui.rs:1`, `139`; entry `Settings → Recording → Presets & benchmark` (`settings_ui.rs:133`). The config schema excludes `recording_presets` with "Managed by the Recording presets window" (`schema.rs:245`), and Qt has no such window (grep `benchmark` in `ui-qt`: no consumer). | A window that lists built-in/user recording presets, applies one to `record.*`, and runs the same encoder speed/quality comparison (or an FFI over `ferrous-bench`) with progress, cancel and an apply step. | 24–40 |
| P-13 | Link output panel and receiver quality/reset | egui | partial | Link outputs are editable only as a generic schema list (`SettingsListField.qml`), not the curated egui tab (`app/src/settings_ui.rs:980-1171`). Stats renders sender slots only (`statsbridge.cpp:1229-1243`); `role:"receiver"` entries and `LinkQuality` from `64dce9a`/`2e3a2d8` are ignored, and `ferrous_link_quality_reset` has no caller in `ui-qt`. | A Link panel listing senders and receivers with jitter p95/std, loss/late per mille, decode p50/p95/p99, reorder, samples, a reset button, and a live "connected/fps/Mbps/latency/RTT" line for a selected Link source. | 8–12 |
| P-14 | Stats detail rows: GPU clock, other encoders, elevation, GPU engines | egui | partial | Data is in `ferrous_engine_stats_json` (`crates/ferrous-ffi/src/engine.rs:933-937`: `gpu_engines`, `gpu_clock_mhz`, `other_encoders`); the Qt model has no such rows (`statsbridge.cpp:494-499`). | Rows and hints matching `app/src/docks.rs:728-748`: "GPU priority limited (not administrator)", "Other encoders", "GPU clock N of M MHz" with the low-clock warning, "GPU engines". | 8–12 |
| P-15 | Per-source cost in Performance | egui | missing | Qt says so explicitly (`ui-qt/README.md` "per-source cost is not exposed"; `KI-24`). The stats JSON has process/pipeline totals only. egui has cards/sparklines per source (`app/src/docks.rs:986-1592`). | A per-source array in the stats snapshot (engine + FFI), then sorted source cards with CPU/GPU ms and sparklines at 4 Hz. | 24–40 |
| P-16 | Multiple custom browser docks and their editor | egui+OBS | partial | egui has `Dock::Custom(u32)` and a name/URL editor (`app/src/layout.rs:37`, `app/src/app.rs:5405-5491`). Qt has one `browser` dock (`Main.qml:1050-1059`), no dock editor. | A dock manager that creates N named WebView2/`wry` hosts, persists name+URL and per-dock sign-in policy, and restores them in the layout envelope (schema bump + validation). | 24–40 |
| P-17 | Soundboard audio playback | egui | partial | Dock/pads persist (`a3363b7`), but trigger/release only log and update the status bar (`soundboardstore.cpp:179-203`, "stub: no audio backend yet"); no file picker. `KI-14`. | Engine playback of WAV/MP3 with hold/release semantics, retrigger/volume/ducking, a native file picker, and hotkey hold support where possible; pads reflect real playing state. | 24–40 |
| P-18 | Recordings folder shortcut, program and source screenshots | egui | missing | egui has the folder button (`app/src/app.rs:3777`), a program screenshot (`7225`) and a source screenshot (`2363`). No such action in `ui-qt` (grep `Recordings`/`Screenshot` in `ui-qt`: evidence-only screenshot code). | Controls footer "Recordings" opens the record folder; a program screenshot writes a PNG; a source screenshot uses a source view and writes a PNG, with the same naming/locations as egui. | 6–10 |
| P-19 | Preview options: enabled, max fps, vertical detail, slow when inactive | egui | missing | egui exposes them (`app/src/app.rs:5699-5725`, `UiSettings` fields). `ferrous_preview_set_config` exists (`crates/ferrous-ffi/include/ferrous.h:1103`), but `ui-qt` never calls it (grep). | A Preview menu that writes those four values through `ferrous_preview_set_config`, persists them, and shows the effective max fps/detail; verify a 15 fps cap and inactive slow-down. | 10–16 |

---

## 2. Scenes, sources and transitions

The models exist in `ferrous-core`: 17 source kinds, nested scenes, clones, `locked`,
`keep_running`, eight transition kinds and per-item show/hide transitions
(`crates/ferrous-core/src/scene.rs:9-144`, `883-967`, `577-626`). The Qt shell edits four fields of
one transform and adds four source kinds. Transitions can be stored through the existing collection
JSON; studio mode cannot.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| S-01 | Scene list: add, remove, rename, reorder, switch | egui+OBS | done | `ScenesPanel.qml:71-118`; `c792658`, `e15de1b` | — | 0 |
| S-02 | Duplicate a scene | egui+OBS | missing | egui `duplicate_scene` (`app/src/app.rs:1508`); Qt has no duplicate action (`ScenesPanel.qml` only add/remove/rename/move). | Duplicate copies items, transforms, filters, transitions and vertical placements with fresh item ids, selects the copy, and writes once through `set_collection`. | 4–6 |
| S-03 | Source kinds and the Add Source dialog | egui+OBS | partial | Qt offers four kinds: Color, Test Pattern, Display Capture (monitor 0, cursor), Application Audio (empty process) (`SourcesPanel.qml:330-338`, `enginebridge.cpp:1735-1748`). The **ABI half is now done**: `ferrous_source_kinds_json` (2026-12-04, uncommitted) derives every `SourceConfig` variant the platform can create from `ferrous-core` and returns its label, complete default config and editable fields, so the Qt list can be generated instead of hand-written; the Qt dialog itself is unchanged and still offers four. egui offers 14 built-ins plus plugin/OBS types, recent sources, tiles and "add existing source" (`app/src/add_source.rs:34-108`, `200-268`). `KI-06`. | The full catalog with per-kind creation defaults, a recent list, an existing-source picker (live reference), and an inline "needs a device/window/file" state instead of creating a broken source. Ship with S-04. | 24–40 |
| S-04 | Per-source settings editors and capture enumeration | egui+OBS | missing | `PropertiesPanel.qml:237-297` exposes X, Y, uniform scale and opacity only. egui has per-kind editors (monitor, window title, game program, camera, media file, text/font/outline, browser URL/CSS, app process, Link sender/PIN, clone target, nested scene, plugin settings) (`app/src/app.rs:5101-5184`). The **ABI half is now done** (2026-12-04, uncommitted): `ferrous_capture_monitors_json` (index/stable id/friendly+device name/geometry/DPI/primary/refresh + ready `display_capture` source), `ferrous_capture_windows_json` (bounded 400: hwnd/title/class/pid/process + `window_capture` source), `ferrous_capture_cameras_json` (friendly-name ids the media path matches), and `ferrous_source_kinds_json` (fields/options/ranges per kind); see `docs/QT-ENGINE-ABI.md` §2.4. The Qt editor still exposes only transform fields. | A `Loader`-style Properties body per kind, backed by the capture-probe ABI (monitors, windows, cameras, audio processes, fonts; the last two still lack lists) and file pickers; edits go through `ferrous_source_update_json`'s `source` replacement and are verified by read-back. | 60–110 |
| S-05 | Source clone, duplicate and copy/paste | egui+OBS | missing | egui has Copy/Paste (reference), Paste (duplicate), "Duplicate (as a clone)" and filter copy/paste (`app/src/app.rs:8024-8068`). Qt has no context menu on `SourceRow` (only visibility and drag reorder). | Context menu with Copy, Paste reference (`Clone`), Paste duplicate (fresh source), Copy/Paste filters, and Clone target remapping; disabled states and labels match egui. | 8–12 |
| S-06 | Nested scenes as a source | egui+OBS | partial | Engine/core support `SourceConfig::Scene` (`scene.rs:97`) and the FFI accepts it through `add_json` (`ferrous.h:1240-1252`). Qt's Add Source has no Scene entry; imported nested scenes display as `scene` (`enginebridge.cpp:1817`). Engine-side defects are fixed: a nested item's filters now draw (CPU chain, no extra GPU pass), `ferrous_scene_rename` retargets nested references, `add_json`/`update_json` refuse cycles with the path, and a depth-cap truncation is reported once via an engine event (`docs/DESIGN-SCENE-GROUPS.md` §1.7). The scene doctor keeps reporting `scene_cycle`/`nested_scene_missing`. | "Scene" in Add Source with a scene picker, cycle refusal, and a Properties row that can switch the nested scene; imported cycles keep the scene-doctor report. | 12–20 |
| S-07 | Source groups | egui+OBS | missing | No `Group` variant in `SourceConfig` (`scene.rs:9-144`); OBS import maps groups to nested scenes (`import_obs.rs:448-476`). No group UI in `ui-qt` (grep `Group` in `SourcesPanel.qml`: none). | A group item in the core model (children, group transform, visibility/lock propagation, audio summing rule), compositor support, mixer behaviour, and an OBS import mapping that preserves groups. | 60–110 |
| S-08 | Scene transitions and per-scene overrides | egui+OBS | partial | The engine already plays the collection's transition on every program change (`ferrous-engine/src/lib.rs:3826-3873`) and the collection JSON carries `transition` plus per-scene overrides (`crates/ferrous-core/src/scene.rs:802`, `996-1021`, default Fade/300 ms). OBS import maps the collection transition and duration (`crates/ferrous-core/src/import_obs.rs:349-414`, `592-605`), so an imported collection can fade/swipe. The Qt shell has **no picker or editor** for either and never writes a per-scene override (`ScenesPanel.qml:71-79` only calls `set_current`; `KI-03`). This corrects the older "immediate cut" wording. | A transition picker (Cut/Fade/Fade-to-colour/Swipe/Slide/Stinger/Matte/Luma) with duration/matte/stinger fields, per-scene override, write through `set_collection`, and a recorded pixel/behaviour verify (including the CPU-blend and fast-path cost while a transition runs). | 20–32 |
| S-09 | Scene-item show/hide transitions | egui+OBS | missing | Core has `show_transition`/`hide_transition` (`scene.rs:622-624`); egui edits them (`app/src/app.rs:7953-7993`); `ItemPatch` does not accept them yet (`crates/ferrous-ffi/src/scenes.rs:47-52`, `200-201`). | Two optional fields in the item patch + Properties rows and presets (None/Fade/Slide×4, 250/500/800/1200 ms), with a verify that a hidden source fades out. | 12–20 |
| S-10 | Studio mode: private preview scene + program | egui+OBS | missing | egui has the full layout (`app/src/app.rs:5529-5601`, `7024`) and the engine has `set_studio_scene`/`studio_preview` (`ferrous-engine/src/lib.rs:1984-2014`). `ferrous-ffi` exposes neither (grep `studio` in `ferrous.h`: none); Qt says "no preview/program pair" (`REMOTE-PROTOCOL.md` §1.7). | Preview/program API in the FFI, a second preview texture (or ring), Preview–Transition–Program layout, scene edit target = preview, "Transition" pushes to program, and remote/studio events agree. | 50–80 |
| S-11 | Canvas editing: drag, 8 resize handles, rotate, crop, snapping | egui+OBS | missing | egui implements it (`app/src/app.rs:5865-6110`); Qt's Preview is output-only (`KI-03`, `ui-qt/README.md`). Properties edits numbers only. | Pointer hit-testing and handles in `PreviewPanel`, Alt-crop, Shift/Alt modifiers, snap guides, cursor changes, undo/commit semantics, and keyboard arrow nudging; parity with `Transform::apply_drag` (`scene.rs:417-500`). | 60–90 |
| S-12 | Full transform fields: rotation, scale X/Y, crop, blend, scale filter, bounds | egui+OBS | partial | Qt exposes X, Y, uniform scale, opacity (`PropertiesPanel.qml:237-297`). The model and patch accept `scale_x/scale_y/rotation/crop/blend/scale_filter` (`scene.rs:192-213`; `ferrous.h:1260-1263`). | Fields for scale X/Y (link toggle), rotation, crop L/T/R/B, bounding box, blending mode and scale filtering, with reset-per-field and a `source_update_json` round-trip test. | 10–16 |
| S-13 | Filters panel and every implemented filter type | egui+OBS | done | `9251107`; schema `bb86d17`; 6 video + 7 audio kinds; generated editors (`FiltersPanel.qml`, `FilterParamRow.qml`); Apply/Revert/presets verified. | — | 0 |
| S-14 | OBS filter families not implemented at all | OBS | missing | Video: only chroma key, colour correction, scroll, LUT, background removal, plugin (`crates/ferrous-core/src/filters.rs:121-171`). Audio: only gain, noise suppression, gate, compressor, limiter, plugin, VST3 (`filters.rs:10-48`). No sharpen, blur, image mask/blend, colour key as a distinct filter, 3-band EQ, expander, upward compressor or invert polarity in the core enums. | Engine passes + schema entries + panel editors for the missing OBS families that the product wants; each with parity/GPU evidence. Mask/blend can reuse the matte machinery, but it is engine work first. | 40–80 |
| S-15 | Filter editor extras: plugin/VST3 pickers, drag reorder, undo, live preview | egui+OBS | partial | Qt edits chains and presets, but the README lists no plugin/VST3 picker, reorder is buttons only, no undo/copy, and a drag commits on release so the picture updates only on Apply (`ui-qt/README.md` "Left for filters"). | A plugin/VST3 picker for filter kinds, drag reordering, undo/redo and copy/paste of filters between sources, and a non-destructive live preview while dragging. | 16–24 |
| S-16 | Source lock, keep-running and per-item vertical toggles | egui | partial | The engine patch supports `locked`/`keep_running` (`ferrous.h:1258-1263`); `SourceRow.qml` displays `locked` but has no lock action (only visibility + drag), and no keep-running action. Vertical visibility is editable only in the Vertical dock. | Row toggles and context items for lock, keep-running, and the per-item vertical flag, all through one partial patch and a read-back. | 6–10 |
| S-17 | Source order, blend mode, scale filtering and colour | egui+OBS | missing | egui has Raise/Lower, Order, Blend, Scale Filtering, Set Color (`app/src/app.rs:7862-7952`, `8004-8022`). Qt can only drag-reorder (`SourcesPanel.qml:273-278`); no colour/blend/scale-filter UI. | Context menu with Bring to Front/Up/Down/Send to Back, Blend (7 modes), Scale Filter (6), Set Color/Reset, all through `source_update_json`/`move`. | 12–20 |
| S-18 | Source screenshot | egui | missing | egui `SourceAction::Screenshot` (`app/src/app.rs:2363-2391`, `7905`); no Qt action and no `Engine::source_view` FFI export (grep `source_view` in `ferrous.h`: none). | A source-view export (or a dedicated capture call) and a Save dialog that writes the source's current picture as PNG. | 8–12 |
| S-19 | Persist the scene collection across runs | egui+OBS | missing | `KI-07`; `docs/BETA-RELEASE.md` §1.2 line 69: "The engine starts from defaults and nothing writes settings or scenes back". No `collections/`/`active.json` handling in `ui-qt` (grep `collection.json`: only verify fixtures). | Shell-owned atomic save/load of the collection (and backup) on change/exit and at startup, with the library naming in U-03; OBS import and migration land in the same store. | 16–28 |

---

## 3. Audio

Audio is the strongest area. Channels, solo, master gain, monitoring, delay, six track sends, devices
and EBU R128 meters are live. The gaps are channel-level filter editing and VST routing.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| A-01 | Mixer channels, faders, meters, mute, solo, master fader | OBS | done | `6bcce9b`, `6fe952c`; `MixerPanel.qml`, `ChannelStrip.qml`; `ferrous_audio_set_solo`/`_master_volume` in `ferrous.h:631-646`. | — | 0 |
| A-02 | Monitoring off / monitor-only / monitor+output | OBS | done | `ferrous.h:611-617`; `ChannelStrip.qml:324-333` cycles the three modes. | — | 0 |
| A-03 | Sync offset (delay) | OBS | done | `ferrous_audio_set_delay_ms` (`ferrous.h:625`); `ChannelStrip.qml:404-417` (−/+10 ms, reset, 0–5000). | — | 0 |
| A-04 | Per-track routing (tracks 1–6) | OBS | done | `ferrous.h:603-608`; `ChannelStrip.qml:385-395` track menu; schema `record.audio_tracks` is a multiselect. | — | 0 |
| A-05 | EBU R128 loudness meter (integrated/true peak/LRA) | OBS | done | `6faf7ef`, `39c8913`, `6bcce9b`; `ferrous.h:538-568`; `MixerPanel` master block. | — | 0 |
| A-06 | Loudness per channel, not per track | egui | partial | The ABI exposes loudness per track (`ferrous.h:538-543`); a strip shows the lowest track it feeds (`KI-11`). | Either a per-channel tap with bounded cost (measured against the mix thread) or a UI that clearly groups strips by track and never implies per-channel truth. | 12–20 |
| A-07 | Filter chains for desktop, mic and extra mixer channels | OBS | missing | `FiltersPanel` edits the selected **scene source** only (`FiltersPanel.qml:19-70`; `filtersbridge` reads `engineBridge.collectionJson`). The desktop/mic channel filter chains exist in settings (`AudioSettings::desktop_filters`/`mic_filters`) but have no Qt editor. | Select a mixer channel and edit its audio chain (same schema/panel), with Apply through the channel API or settings patch and a read-back; covers extra inputs too. | 12–20 |
| A-08 | Extra audio inputs and GoXLR auto-setup | egui | missing | egui detects a GoXLR and builds its channels (`app/src/app.rs:778`, `settings_ui.rs:935-974`); Qt has no detection/setup (grep `goxlr` in `ui-qt`: none). Extra inputs are only engine settings. | A "Devices / extra inputs" panel that detects GoXLR, proposes its playback/mic channels with groups, lets the user add/remove extra inputs, and writes `audio.extra_inputs`. | 16–28 |
| A-09 | Mixer groups and vertical strip layout | egui | missing | egui collapses groups and has a vertical mixer (`app/src/mixer.rs` group headers; `UiSettings.mixer_vertical`/`mixer_collapsed_groups`, `settings.rs:734-784`). `MixerPanel.qml` has neither (grep `group`/`vertical` only finds alignment). | Group headers with combined peak/mute and collapse state, plus a vertical layout toggle that survives restart. | 16–28 |

---

## 4. Outputs

Record/stream/replay/vcam and the output lifecycle were closed by `01aa5e0`/`cddb59c`. What remains
is destination management, service validation, vcam installation and the setup wizard.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| O-01 | Record/stream/replay/vcam cards, pending state, bytes, stop completion | egui+OBS | done | `01aa5e0`, `cddb59c`; `controlsbridge.cpp`; `ferrous.h:987-1047`. | — | 0 |
| O-02 | Multi-destination controls and per-destination state | OBS | partial | The engine accepts `destinations` (`ferrous.h:987-993`) and Settings can edit the generic list (`schema.rs:584-588`), so a saved-settings start (`{}`) can use them. The Controls **custom server + key** path sends `{"main":[…],"destinations":{}}` (`enginebridge.cpp:779-783`); the card has no per-destination add/remove/start/stop/status controls (only the Stats table reports them). | Stream card support for named destinations (add/remove, per-destination enable, canvas, encoder/bitrate, start/stop, live/reconnecting/error), with one report per destination. | 12–20 |
| O-03 | Stream service catalog, key validation, bitrate ladder | OBS | missing | `crates/ferrous-streamservices-ffi` (`140bf6b`) is not staged; Settings' Service is a text field; Pre-flight only proves a TCP connect (`KI-16`). | Service picker (Twitch/YouTube/Kick/TikTok/Facebook/custom) that fills server/ingest and validates key shape, plus a resolution/fps bitrate ladder with warnings; staged and verified offline. | 12–20 |
| O-04 | Replay buffer, save, vertical twin | OBS | done | `controlsbridge` replay card; `ferrous.h:1009-1030`; `replay.vertical_too` in schema; `cddb59c`. | — | 0 |
| O-05 | Virtual camera start/stop and status | OBS | done | `ferrous.h:1039-1047`; `controlsbridge.cpp:882-911`; `5974399`/`bc59b59` fixes. | — | 0 |
| O-06 | Virtual camera install/uninstall | OBS | partial | Staged and registered: `tools/package-qt.ps1` builds `ferrous-vcam-source` on demand and copies `target\release\ferrous_vcam_source.dll` beside the shell as `ferrous_vcam.dll` (asserted); `installer/FerrousQt.iss` runs `regsvr32 /s "<app>\ferrous_vcam.dll"` after the copy and `/u` on uninstall. That is the same machine-wide registration (HKLM CLSID `{93AC3189-…}`) the egui app makes from Tools → Install Virtual Camera (`crates/ferrous-vcam-source/src/source.rs:916-997`, `crates/ferrous-vcam/src/win.rs:151-183`); a per-user setup does it with one `ShellExecute("runas")` prompt. **Remaining gap:** the shell itself has no install/uninstall action or `installed` readout (`ferrous-ffi` exposes no `vcam_install`; egui reads `ferrous_vcam::win::installed()`), so a camera removed outside the installer must be re-registered by hand. | An in-shell camera row that shows registered/unregistered, installs and uninstalls through a new FFI export (or a shell-side helper) with one elevation, and is covered by the vcam e2e path. | 6–10 |
| O-07 | Vertical canvas output | egui | done | `776cd2a`, `f536e7f`; per-scene placements persist and a destination can use the vertical canvas (`StreamDestination::canvas`). The **live preview** is P-02. | — | 0 |
| O-08 | Recording format, audio codec, multi-track audio, output size | OBS | done | Settings schema fields `record.format`, `record.audio_codec`, `record.audio_tracks`, `record.output_size` (`schema.rs:603-652`) feed the engine's recording settings; encoder profiles per role are `b878947`. | — | 0 |
| O-09 | Stream reconnect and partial-start reporting | OBS | done | Engine reconnect; `cddb59c` returns one report per destination while keeping a partial start `RUNNING`; `KNOWN-ISSUES.md` §3. | — | 0 |
| O-10 | Multiview/projector configuration (`ferrous.multiview/2`) | crate | partial | `crates/ferrous-multiview-ffi`: schema v2 adds `output` and projector windows `{display, fullscreen, label, tiles}`; v1 documents are still accepted with v1 semantics and upgrade explicitly; display indexes are checked against the shell's `screenCount`; 8-projector cap. **Renderer missing**: no flattened-grid compose, no projector window, no per-target ring, no `ferrous_multiview_*`/`ferrous_projector_*` in `ferrous-ffi`. | P-03/P-04's renderer opens the configured windows and composes the flattened grid from the same JSON, with `GPU-BUDGET.md` numbers. | 0 (config) |

---

## 5. Remote control

The v5 server answers 36 request types with the same codes and fields as the egui dispatcher
(`c182c84`, `7f9aa2b`, `2d4deb3`). The gaps are the ones already documented in
`docs/REMOTE-PROTOCOL.md`: transport, studio mode and request families.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| R-01 | obs-websocket v5 server: 36 requests, auth, events, batch | OBS | done | `2d4deb3`, `c182c84`; `REMOTE-PROTOCOL.md` §2; verify 194–203. | — | 0 |
| R-02 | `wss://` / TLS listener and certificate | OBS | missing | Plain `ws://` only; no certificate (`REMOTE-PROTOCOL.md` §1.7, `KI-17`). LAN listens on every IPv4 interface with no firewall rule. | TLS listener with a user-provided or generated certificate, a certificate/expiry UI, refusal of plaintext on the TLS port, firewall guidance, and a real client handshake test. | 16–24 |
| R-03 | Studio mode over remote | OBS | missing | Preview-scene and transition requests are 506; `SetStudioModeEnabled(true)` is 205; `GetStudioModeEnabled` is always false (`REMOTE-PROTOCOL.md` §2.4, §6; `KI-18`). Depends on S-10. | `GetStudioModeEnabled` truthful, preview set/get, transition trigger, `StudioModeStateChanged`, and an event on the program change; verified with a real client. | 20–32 |
| R-04 | Missing request families: filters, transforms, media transport, scene items, per-source audio, vcam, hotkeys, groups, transitions | OBS | missing | `REMOTE-PROTOCOL.md` §6 lists each family and its example types; filters/transforms/media/scene-item creation/order/per-source audio/vcam/hotkeys return 204. | Implement the families clients actually use, in dependency order: transforms + scene-item order, filters, per-source audio (tracks/balance/sync/monitor), vcam, hotkeys, media transport, then groups/transitions. Each answer must be a real value, not a constant. | 60–100 |
| R-05 | UUID addressing and factual answers | OBS | partial | Names only; `sceneUuid` is synthetic; `GetStats`/`GetVersion`/`outputBytes`/`outputPaused`/`Toggle*` are documented constants or predictions (`REMOTE-PROTOCOL.md` §5.2; `KNOWN-ISSUES.md` §3). | Stable UUIDs (or a documented name-only compatibility mode), real stats/bytes/paused/congestion values, and `Toggle*` returning the observed state after the transition. | 12–20 |

---

## 6. Plugins

The OBS plugin host is already out-of-process (`crates/ferrous-obs` spawns
`ferrous-obs-host.exe`) and now ships in the Qt payload; M1 recovery is committed. VST3 has a full
editor but no audio path. Native and OBS plugin sources have no UI.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| X-01 | VST3 scan, load, parameters, programs, state, embedded editor | egui/OBS | done | `5377228`, `b23b901`, `108dc7b`; `Vst3Bridge`/`Vst3EditorHost`; verify 45–52. | — | 0 |
| X-02 | VST3 as an audio insert/filter | OBS | missing | The core has `AudioFilter::Vst3` (`crates/ferrous-core/src/filters.rs:40-48`), but the VST3 dock is a test bench with no routing (`KI-13`) and the Filters panel has no plugin picker (`ui-qt/README.md` "Left for filters"). | A picker that adds a VST3 filter to a channel/source chain, state save/load through the chain, editor opening from the filter row, and measured audio continuity (no dropouts) with the plugin in the chain. | 40–60 |
| X-03 | VST3 crash isolation | OBS | missing | Plugin code runs in-process; a crashing plugin takes the shell (`ui-qt/README.md` "Crash isolation"; `KI-13`). | A helper process (or hard isolation) for VST3 with the same editor/host bridge, restart/backoff, and a "plugin crashed, chain bypassed" state. | 40–80 |
| X-04 | Native Ferrous plugin sources UI and manager | egui | missing | egui lists plugin sources in Add Source (`app/src/add_source.rs:224-268`); Qt's Add Source has none and there is no plugin list/manager. Engine discovery exists (`041e34a`). | Plugin manager (discovered DLLs, versions, load errors, enable/disable) and plugin kinds in Add Source with their settings editor. | 20–32 |
| X-05 | OBS plugin host (out-of-process, OBS 30–32) | OBS | partial | The host exists (`PLUGIN-ISOLATION.md` premise; `crates/ferrous-obs/src/lib.rs`), and imported `obs_plugin` sources can run when it is found. It now ships: `tools/package-qt.ps1` copies `target\release\ferrous-obs-host.exe` into the payload root beside `ferrous_qt.exe` (asserted), which is where `host_path()` and pre-flight look (`crates/ferrous-obs/src/lib.rs:31-44`, `ferrous-preflight-ffi/src/checks.rs:913-933`). No Qt UI to add a plugin source or show host state, and it still needs OBS Studio 30-32 installed for its `libobs`. | Add a plugin source browser with OBS types and per-source settings, and show starting/running/backoff/failed in the Sources row; the host binary is already staged. | 20–32 |
| X-06 | Add/settings for OBS plugin sources | OBS | missing | Qt Add Source has four kinds (`SourcesPanel.qml:334-337`), none `obs_plugin`. egui offers OBS types (`add_source.rs:204-205`, `260-268`). | Add Source lists OBS plugin types (loading/empty states), creates `{"kind":"obs_plugin","type_id":…}` with settings from the host, and edits them in Properties. | 16–24 |
| X-07 | Plugin recovery: bounded retry + Retry UI | OBS | partial | M1 is done (`159ff4a`, `b2af103`): 0.5/1/2/4/8 s, 5 attempts, 30 s forgiveness, last frame then slate. `ferrous_source_retry` exists (`ferrous.h:1353`), but `ui-qt` has no caller or status row (grep `retry_source` in `ui-qt`: none). | A source status chip (attempt N/5, next retry, failed) and a Retry button that calls `ferrous_source_retry`, with the same evidence as the M1 e2e. | 8–12 |

---

## 7. Settings and UX

The Settings window itself is strong: 8 schema tabs plus Hotkeys and Remote, search, validation,
presets, masked secrets. The gaps are storage, library/layout management, pickers, the accessibility
tail and the setup wizard.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| U-01 | Settings window: 8 tabs, search, live validation, presets, masked secrets | egui+OBS | done | `42cb817`, `0d95bc4`, `2a2f5e0`; `SettingsDialog.qml`; verify cases. | — | 0 |
| U-02 | Persist settings and hotkeys across runs | egui+OBS | missing | `KI-07`; `BETA-RELEASE.md` §1.2 line 69. The shell applies settings to the engine and writes only a temp copy (`enginebridge.cpp:1522-1533`); hotkeys come from the live engine document (`hotkeysbridge.cpp:1097`), so they reset with it. | Atomic profile save/load in the shell (or a new config ABI) covering settings, hotkeys, audio device choices and **non-secret** fields, with an explicit policy for the stream key; load happens before the engine start; verify restart. | 24–40 |
| U-03 | Profile and scene-collection library | egui+OBS | missing | egui has profiles/collections, rename/duplicate/delete and an active pointer (`crates/ferrous-core/src/library.rs`, `app/src/app.rs:2761-2885`). The Qt toolbar has no Project menu (`Toolbar.qml:313-425`). | Project menu with profile/collection lists, new/rename/duplicate/delete, unsaved-changes prompt, import/export, and the active pair restored at launch. | 16–24 |
| U-04 | First-run migration | egui | partial | `af60515`; settings + collection import, but the dock layout is **reported, not applied** (`FirstRunDialog.qml:688-690`; `KI-08`). | Apply the `ferrous.layout.plan/1` to KDDW with validation/rollback, or explicitly drop the plan from the consent UI; verify a restored classic layout. | 8–12 |
| U-05 | Global hotkeys | egui+OBS | partial | Capture/registration/dispatch are done (`ff220f5`, `1daf3a8`: `HotkeyListField`, chord capture, conflicts). `transition` and `toggle_mute` fall through as "not run" and there is no vcam action (`hotkeysbridge.cpp:1526-1669`; `KI-22`). `RegisterHotKey` has no key-up, so Hold pads are one-shot. | Dispatch every catalog action the engine can do (transition after S-10, mute through the mixer, vcam start/stop), document/implement hold via a low-level hook or remove the promise, and snapshot/restore hotkeys after U-02. | 8–16 |
| U-06 | Option pickers for encoders, devices, presets and hotkey targets | egui+OBS | partial | `options_source` is not enumerated (`REBUILD-PROGRESS.md` "Settings schema gaps"; `KI-23`): encoder/preset/hotkey-target/device fields are typed. Path fields guess file vs folder; Link `target`/`codec` are JSON. | An options call (engine probe + config service) that returns encoder, preset, device, scene and action choices; the window renders real dropdowns; path fields carry an explicit file/folder role. | 20–40 |
| U-07 | Layout presets, named layouts, lock, focus mode, Simple/Advanced | egui | missing | egui has five presets, named layouts, lock and focus (`layout.rs:107-127`; `app/src/app.rs:1247-1261`, `5288-5312`). Qt has one layout with Save/Restore/Reset (`Toolbar.qml:438-465`); no Simple mode, no lock, no focus, no presets (grep `Simple`/`lockLayout` in `ui-qt`: none). | Presets (Ferrous/Classic/Analytics/Vertical), named layouts, lock, focus mode, and a Simple/Advanced switch that parks the advanced layout; envelope schema bump and verify each. | 24–40 |
| U-08 | Appearance: theme, glass, UI scale, high contrast, motion — apply live and persist | egui | partial | Toolbar switches the three palettes and glass for the session (`Toolbar.qml:232-252`); `Theme.highContrast` is never assigned, no `uiScale` consumer exists, and no theme/glass value is stored (grep `QSettings`/theme: no theme write). Settings `ui.theme`, `ui.glass`, `ui.ui_scale`, `ui.high_contrast`, `ui.motion` are saved to the engine but do not drive the shell. | A single appearance source that reads the settings document at launch and applies theme/glass/scale/high-contrast/reduced-motion live, with persistence and a verify at 100/125/150 %. | 8–16 |
| U-09 | Accessibility P1: focus rings, contrast, integer font sizes, keyboard lists, dialog clamping | egui | done | `3297d0e`; `A11Y-AUDIT.md` P1 list; verify a11y cases. | — | 0 |
| U-10 | KDDW dock chrome from the keyboard | OBS | partial | KDDW 2.5.1 title-bar buttons are `Rectangle`+`MouseArea` and mouse-only (`A11Y-AUDIT.md` §1.5). `Ctrl+W`/`Ctrl+Shift+W` and View menu items exist (`Toolbar.qml:416-424`), but the X/float/maximise buttons remain unreachable. | A patched KDDW title bar (tab stops, `Accessible.name`, Enter/Space) or a fully equivalent in-app dock menu with per-dock focus; tracked against the KDDW override. | 12–20 |
| U-11 | NVDA / screen-reader session | egui | partial | Names/roles were added on icon buttons, lists and the Settings rail (`3297d0e`); no screen reader has been run (`A11Y-AUDIT.md` §10; `KI-26`). | An NVDA session covering Scenes/Sources read order, the Settings rail, mixer faders, dock tabs and the 60 fps preview, with a written pass/fail and fixes. | 8–16 |
| U-12 | 125 % geometry and mixed-DPI native children | egui | partial | Main window/dialogs now clamp to the available area (`3297d0e`); 125 % on 1366×768 and mixed-DPI moves for WebView2/VST3 are unverified (`A11Y-AUDIT.md` §10; `KI-21`). | Verified 125/150 % at 1366×768 and a two-monitor mixed-DPI run with browser and VST3 child windows; fix any clipping/scale mismatch. | 8–16 |
| U-13 | Help, update check, tour, troubleshooting, command palette | egui | missing | egui Help menu (`app/src/app.rs:1307-1339`), palette (`palette.rs`), tour/FAQ (`help.rs`). Qt has none; "Open in external browser" is disabled (`Toolbar.qml:428-431`); `ferrous-update-ffi` is not staged. | Help menu with guide link, update check (staged update ABI, signed or hash-pinned), quick tour, troubleshooting FAQ, and `Ctrl+K` search over panels/actions/settings. | 24–40 |
| U-14 | Setup wizard remainder: ingest ranking, upload test, encoder benchmark | egui+OBS | missing | Qt Setup runs auto-tune only (`34c0ad4`, `65980b3`). egui Setup ranks ingest servers, measures upload/latency/jitter and benchmarks encoders (`app/src/setup.rs`), plus a quick auto-configuration wizard (`wizard.rs`). | A first-run wizard that probes hardware/connection, ranks ingest, recommends canvas/output/encoder/bitrate, benchmarks encoders, and applies through the same settings path with cancel/retry. | 20–32 |
| U-15 | Additional themes / light or system palette | egui | different by design | Three palettes are the product decision (`app/src/theme.rs:17-57`; `Theme.qml`). Not a gap; recorded so it is not re-opened. | — | 0 |
| U-16 | OBS import (collection + profile, unsupported items reported) | egui+OBS | done | `2676aa5`, `b8676d4`, `a6ece0a`; one collection per pass and no encoder choice are documented (`KI-10`). | — | 0 |
| U-17 | Setup & Benchmark, Pre-flight and Diagnostics dialogs | egui+OBS | done | `a6ece0a`, `2ff262c`; FFmpeg start gate; consent preview and local-only zip. | — | 0 |

---

## 8. Correctness and robustness

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| C-01 | Device-loss detection and rebuild (M2 stages 1–3) | OBS | done | `9b30ab7`, `5fce990`, `9291077`, merge `44e382c`; render loop rebuild, outputs survive, 2 % warm-baseline gate. | — | 0 |
| C-02 | Device-loss stage 4: epoch/recovery fields in the stats ABI | OBS | partial | Working tree only: `git diff` adds `gpu.{epoch,resets,recovering,cpu_fallback,reason}` to `ferrous_ffi_engine_stats_json` (`crates/ferrous-ffi/src/engine.rs`, `ferrous.h`). Not committed at `44e382c`. | Commit stage 4 with the ABI tests, document the fields in `QT-ENGINE-ABI.md`, and consume them in `StatsBridge`. | 4–8 |
| C-03 | Device-loss stage 5: shell recovery state and verification | OBS | partial | A loss is a transient toast (`Main.qml:431`, `enginebridge.cpp:2343-2346`); the preview re-probes on an epoch change (`enginepreviewsource.cpp:161-181`), so the "preview re-open" half works. There is no persistent `recovering`/`resets`/`cpu_fallback` banner and no end-to-end Qt device-loss verify. | A persistent recovery chip/banner driven by C-02, preview re-open asserted after a forced loss, outputs' new-segment/IDR state visible on the cards, and a verify with `FERROUS_FORCE_DEVICE_LOSS`. | 8–16 |
| C-04 | Output recovery (M3): record/replay restart into a new segment, bounded backoff, forced IDR | OBS | done | `30e6dea`; output 40 + engine 47 + nvenc 51 tests and 4 real-FFmpeg e2e. | — | 0 |
| C-05 | Encoder profiles per output role and restart | OBS | done | `b878947` (record/live/replay profiles, replay GOP cap, shared ring); restart covered by M3. | — | 0 |
| C-06 | Shared-preview ring reclaim timeout | internal | missing | A consumer that acquires a slot and dies without signalling `free_value` can hold all three slots; there is no reclaim timeout (`ui-qt/README.md` "Fixed in `6280c58`" remaining limit). | A bounded lease/reclaim (or a fence wait with a timeout that retires the generation) so a dead consumer cannot stall the ring, plus a fault-injection test. | 8–16 |
| C-07 | HDR / 10-bit end-to-end | OBS | different by design | Out of scope by decision: preview is BGRA8, `RGBA16F` is refused, every output is SDR 8-bit (`KI-04`; `BETA-RELEASE.md` §1.2; P2-3 open). | — | 0 |

---

## 9. Ordered lists

### P0 — blocks a credible OBS replacement

A streamer hits these in the first week. Ordered by dependency: persistence is independent; the two
source rows are one workstream (the catalog cannot ship useful entries without the settings editors).

1. **U-02 — Persist settings and hotkeys.** Every launch starts from defaults; hotkey edits and
   device choices vanish. The stream key policy must be explicit, but scenes/settings must survive.
2. **S-19 — Persist the scene collection.** Scenes, sources, filters and layouts are lost at exit;
   an OBS import is lost too.
3. **S-03 — Source kinds and Add Source.** Only Colour, Test Pattern, Display (monitor 0) and
   Application Audio (empty process) exist in Qt. The source catalog ABI is done
   (`ferrous_source_kinds_json`), but the dialog has not been rebuilt from it yet.
4. **S-04 — Per-source settings and capture enumeration.** No source can choose its monitor, window,
   camera, file, URL, process or plugin; the probe ABI is done (§2.4), the Qt Properties body is not.

**P0 effort: ≈124–218 agent-hours.**

### P1 — expected by most users

Visible missing features with a workaround or a narrow audience. Ordered by typical setup order.

1. **S-10 — Studio mode** (preview/program pair, transition trigger).
2. **S-11 — Canvas editing** (drag, 8 handles, rotate, crop, snapping).
3. **S-12 — Full transform fields** (rotation, scale X/Y, crop, bounds, blend, scale filter).
4. **S-17 — Source order, blend, scale filtering and colour menu.**
5. **S-05 — Source clone/duplicate/copy-paste.**
6. **S-06 — Nested scenes in Add Source/Properties.**
7. **S-07 — Source groups** (core model + compositor + import mapping).
8. **S-09 — Scene-item show/hide transitions.**
9. **S-08 — Scene transition picker** (the shell already plays the stored default fade; it cannot
   choose Cut/Stinger/Matte/Luma or a duration, and per-scene overrides are not editable).
10. **S-02 — Scene duplicate.**
11. **X-02 — VST3 as an audio insert/filter** (the dock is currently a test bench).
12. **A-07 — Filter chains for desktop/mic/extra channels.**
13. **P-02 — Live vertical canvas preview.**
14. **P-03 — Multiview renderer and projector.**
15. **P-04 — Program and source projector windows.**
16. **O-02 — Multi-destination controls and per-destination state.**
17. **O-03 — Stream service catalog, key validation and bitrate ladder.**
18. **O-06 — In-shell virtual camera install/uninstall** (the DLL and the installer registration
    are done; only the shell action and the `installed` readout remain).
19. **R-03 — Studio mode over remote.**
20. **R-04 — Missing remote request families** (transforms, filters, scene items, per-source audio,
    vcam, hotkeys, media transport).
21. **U-03 — Profile and scene-collection library.**
22. **U-05 — Hotkey dispatch tail** (transition, mute, vcam; hold semantics).
23. **U-06 — Settings option pickers** (encoders, devices, presets, targets).
24. **U-07 — Layout presets, named layouts, lock, focus, Simple/Advanced.**
25. **U-08 — Appearance applies live and persists** (scale, high contrast, motion, theme).
26. **U-14 — Setup wizard remainder** (ingest ranking, upload, encoder benchmark).
27. **P-16 — Multiple custom browser docks and their editor.**
28. **P-17 — Soundboard audio playback.**
29. **U-10 — Keyboard access to KDDW dock chrome.**
30. **C-02/C-03 — Device-loss ABI + recovery banner/verification.**
31. **C-06 — Shared-preview ring reclaim timeout.**

**P1 effort: ≈726–1,216 agent-hours** (dominated by groups, canvas, studio and remote families).

### P2 — polish and differentiation

1. **P-05 — Scene templates**; **P-06 — template library**.
2. **P-07 — Scene doctor**; **P-08 — watchdog incidents**; **P-09 — loudness advice**;
   **P-10 — automation**; **P-11 — chat rules**.
3. **P-12 — Recording presets and benchmark.**
4. **P-13 — Link panel and receiver quality/reset.**
5. **P-14 — Stats detail rows**; **P-15 — per-source cost**.
6. **P-18 — Recordings folder and screenshots.**
7. **P-19 — Preview options.**
8. **S-14 — Missing OBS filter families** (sharpen, blur, mask/blend, EQ, expander, …).
9. **S-15 — Filter editor extras** (plugin/VST3 pickers, drag reorder, undo/copy, live preview).
10. **S-16 — Source lock/keep-running/vertical toggles**; **S-18 — source screenshot.**
11. **A-06 — Per-channel loudness**; **A-08 — extra inputs/GoXLR**; **A-09 — mixer groups and
    vertical layout.**
12. **R-02 — `wss://`/TLS**; **R-05 — UUIDs and factual remote answers.**
13. **X-03 — VST3 crash isolation**; **X-04 — native plugin manager**; **X-05/X-06 — OBS plugin
    source UI**; **X-07 — plugin Retry UI.**
14. **U-04 — Apply the migrated layout.**
15. **U-11 — NVDA session**; **U-12 — 125 %/mixed-DPI verification.**
16. **U-13 — Help, update check, tour, troubleshooting, command palette.**
17. **U-15 — additional themes** is **not** work: three palettes are the decision.

**P2 effort: ≈502–844 agent-hours.**

---

## 10. Out of scope by decision

These are recorded so the gap list does not chase decisions already made. They are excluded from
P0/P1/P2 and from the effort totals.

| Decision | What stays out | Evidence |
|---|---|---|
| **HDR / 10-bit** | Preview is BGRA8; `RGBA16F` is refused; every output is SDR 8-bit. P2-3 needs a product spec before code. | `KI-04`; `docs/BETA-RELEASE.md` §1.2; `REBUILD-PROGRESS.md` "Decisions pending". |
| **GPU budget P1-5 / P1-7, and any GPU-busier change** | No new pass, texture or copy without a measured product decision. P1-6 (multiview) and the second vertical ring are therefore *needs-proof*, not free. | `docs/GPU-BUDGET.md` (binding); `REBUILD-PROGRESS.md` "P1-5/P1-7 stay deferred". |
| **Signing and publish path** | The Qt preview ships unsigned by decision; hashes are published instead. No certificate, winget or release-workflow wiring. | `KI-25`; `3242950`; `docs/BETA-RELEASE.md` §4. |
| **Three themes only** | Graphite, Studio Glass and Broadcast. No light/system palette. | `app/src/theme.rs:17-57`; `ui-qt/Theme.qml`; U-15. |
| **Not parity gaps** | Tray icon, OS file drag/drop and image clipboard are absent from **both** shells (tree search in `ui-qt` and `app/src`). They are new features, not parity work. | `QT-UI-INVENTORY.md` §4 (tray/drag/clipboard rows). |

---

## 11. What I could not verify

1. **Runtime behaviour.** No `ferrous_qt.exe` was built or run for this page. "Done" claims rest on
   committed evidence logs (`--verify`, `render_bench`, test names) and code, not on a fresh run.
   S-08's "the engine already fades" is a three-file code-path reading (ScenesPanel →
   `ferrous_scene_set_current` → engine transition start), not an observed fade; the untracked
   `DESIGN-TRANSITIONS.md` reached the same conclusion and flags that `REMOTE-PROTOCOL.md` says the
   opposite.
2. **The tree moved while writing.** At the final check, other agents had uncommitted changes in
   `ui-qt/**`, `crates/**` and `tools/**` and had added `DESIGN-STUDIO-MODE.md` /
   `DESIGN-TRANSITIONS.md`. This page is pinned to `44e382c`; uncommitted work (including a possible
   studio-mode/transition implementation) is not credited, and line numbers in `ui-qt` may drift.
3. **M2 stage 4.** Its ABI fields exist only in the working tree at `44e382c` (`git diff` shows
   `crates/ferrous-ffi/{src/engine.rs,include/ferrous.h,tests/abi.rs}`). It may land, change shape or
   be reverted; C-02 and C-03 are written against that diff.
4. **KDDW upstream limits** (no tab reorder, side bars crash) come from `docs/KNOWN-ISSUES.md` and
   `ui-qt/README.md`; I did not reproduce them against KDDW 2.5.1.
5. **NVDA, 125 % on 1366×768 and mixed-DPI native children** are unverified in the tree itself
   (`A11Y-AUDIT.md` §10; `KI-21`). U-11/U-12 are marked partial for that reason.
6. **OBS behaviour** is taken from the OBS 30/31 feature set as reflected in `REMOTE-PROTOCOL.md`,
   `OBS_PLUGIN_BRIDGE.md` and the core enums. OBS itself was not run.
7. **Effort estimates** are planning ranges for one agent including verification; they are not
   measured. Engine work (groups, filters, studio mode, VST routing, capture enumeration, remote
   families) dominates several ranges and may need a GPU-budget proof first.
8. **Docs that lag the tree.** `PLUGIN-ISOLATION.md` still calls M1/M3 "uncommitted" but
   `159ff4a`/`b2af103`/`30e6dea` are committed; `REBUILD-PROGRESS.md` says M3 is uncommitted in its
   status paragraph but lists `30e6dea` in the table; `KI-26` predates `3297d0e`; and `KI-03` /
   `REMOTE-PROTOCOL.md` call scene switching a cut when the engine runs the collection transition.
   Rows above follow the commits and the code, not the stale prose.
