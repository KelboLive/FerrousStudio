# Parity matrix: Qt shell vs egui 1.1.x and OBS Studio

**Branch:** `ui/modern-shell` · **HEAD:** `a161b18` (2026-12-04) · **Written:** 2026-12-04 at
`44e382c` · **Refreshed:** 2026-12-04 at `a161b18` (§0 lists what moved and why)
**Question answered:** what does the Qt shell (`ui-qt/`) still lack before it can be called a
total replacement for the shipping egui shell (1.1.x) and for OBS Studio's core workflow?

**Method.** Every row was checked against committed `a161b18`: commit log, `app/src`, `ui-qt`,
`crates/*-ffi` headers/READMEs and `docs/`. The original pass was `44e382c`; the refresh re-read
only the rows a commit since then could have changed and re-derived the counts from the tables
below. No build was run, so runtime claims are code/README/committed-evidence claims, not
observations. The branch kept moving during the refresh (it advanced from `06ec059` to `a161b18`
mid-pass) and at the final check other agents had uncommitted work in `crates/**` (source ids, OBS
host), `tools/obs-host` and `ui-qt/**`. Rows are pinned to `a161b18`; **uncommitted work is not
counted as done**. Where a note or a doc contradicted the code, the code path was checked and the
row follows the code (see S-08). Nothing in `ui-qt/**`, `crates/**`, `tools/**` or `installer/**`
was edited to write this page.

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

**93 rows.** 20 are `done`, 31 are `partial`, 40 are `missing`, and 2 are `different by
design`. The remaining work is **≈1,408–2,347 agent-hours**, of which **≈200–324 h is the eight-row
P0**.

The important finding is not "the panels are missing". Most panels exist and are engine-backed. The
first-week blockers are:

1. **Nothing is persisted.** The engine starts from defaults; scenes, settings, hotkeys and the
   chosen theme are lost at exit (`KI-07`, `docs/BETA-RELEASE.md` §1.2). A streamer loses their
   scene collection on the first restart.
2. **Only four source kinds can be added**, and **no source has a settings editor**. Display Capture
   is hard-wired to monitor 0; there is no Window, Game, Camera, Media, Image, Text, Browser, Scene,
   Clone or Link entry (`KI-06`). The engine supports 17 kinds (`crates/ferrous-core/src/scene.rs:9`),
   and the **enumeration ABI is now committed** (`ferrous_capture_monitors_json`/`_windows_json`/
   `_cameras_json` and `ferrous_source_kinds_json`, `f6050e5`), so what remains is the Qt dialog and
   Properties body, not new exports.
3. **Per-source audio is implemented engine-side and the write path is the bug.** Every `SceneItem`
   already carries volume, mute, tracks, monitoring and sync, and the engine creates a channel per
   audio-bearing source. Qt writes the channel only: `sync_sources` re-applies the item every frame
   (track, monitor and delay edits snap back) and fader/mute are never mirrored into the item (lost
   when the collection is re-read); a monitored source also sleeps after ten seconds
   (`docs/DESIGN-AUDIO-PARITY.md` §0). This is a correctness defect in a panel every streamer uses,
   not a missing feature.

**Correction: transitions are not cuts.** The data model already carries both levels: a collection
transition (eight kinds, default **Fade / 300 ms**) and a per-scene override,
`SceneCollection::transition` / `Scene::transition`, `crates/ferrous-core/src/scene.rs:883-923`,
`996-1021`. The engine already plays it on every program change, picking the scene override then the
collection default (`ferrous-engine/src/lib.rs:3856-3905`), and OBS import maps both. Exactly two
pieces are missing: the shell **picker/editor** (S-08, plus the additive `set_program`/state/event
exports it needs) and a **GPU mix pass** — today's playback is a CPU blend with two composes and two
BGRA read-backs per frame, which works but breaks the brief's read-back/wait invariants and is a
`GPU-BUDGET.md` needs-proof item (`docs/DESIGN-TRANSITIONS.md`, 83–113 h for the whole design; the
picker is the first slice). Neither blocks a first-week OBS replacement. The stale "immediate cut"
wording in `KI-03` still needs correcting (the protocol doc was fixed by `517f50e`), with a pixel
test; it is a documentation defect, not a missing feature.

**Documentation correction found while verifying.** `KI-09` groups *templates, scene doctor,
watchdog, loudness advice, automation and chat rules* as "no UI" gaps. That is true, but the
implication that all of them are egui parity is not: only **scene templates** have an egui reference.
The loudness **meter** exists in both shells, but the advice/targets are ABI-only; scene doctor,
watchdog, automation and chat rules are **ABI crates with no shell in either app**. Their rows below
say "crate" and cannot be justified as egui parity. On accessibility, `KI-26` is no longer stale:
`3297d0e` shipped the focus rings, contrast fixes, keyboard lists and dialog clamping, and
`d34f9b2` corrected the row to the tail that remains — U-10..U-12.

### Counts and effort by area

| Area | Rows | done | partial | missing | by design | Effort (agent-h) |
|---|---:|---:|---:|---:|---:|---:|
| 1. Panels and docks | 19 | 1 | 5 | 13 | 0 | 396–654 |
| 2. Scenes, sources, transitions | 19 | 2 | 6 | 11 | 0 | 456–764 |
| 3. Audio | 9 | 1 | 5 | 3 | 0 | 96–158 |
| 4. Outputs | 10 | 6 | 3 | 1 | 0 | 30–50 |
| 5. Remote control | 5 | 1 | 2 | 2 | 0 | 88–144 |
| 6. Plugins | 7 | 1 | 2 | 4 | 0 | 156–259 |
| 7. Settings and UX | 17 | 4 | 7 | 5 | 1 | 176–298 |
| 8. Correctness and robustness | 7 | 4 | 1 | 1 | 1 | 10–20 |
| **Total** | **93** | **20** | **31** | **40** | **2** | **1,408–2,347** |

Arithmetic, so the table can be checked without trusting it:

- Rows: 19 + 19 + 9 + 10 + 5 + 7 + 17 + 7 = **93**. (The old 92 came from omitting O-10, which
  `32b0c39` added; the headline had already been bumped to 93.)
- `done`: 1 + 2 + 1 + 6 + 1 + 1 + 4 + 4 = **20**. `partial`: 5 + 6 + 5 + 3 + 2 + 2 + 7 + 1 = **31**.
  `missing`: 13 + 11 + 3 + 1 + 2 + 4 + 5 + 1 = **40**. `by design`: 0 + 0 + 0 + 0 + 0 + 0 + 1 + 1 =
  **2**.
- Effort: 396–654 + 456–764 + 96–158 + 30–50 + 88–144 + 156–259 + 176–298 + 10–20 =
  **1,408–2,347** agent-hours.

The old subtotals for §2, §3, §4, §5, §6, §7 and §8 were stale: they predated the source-identity
price (`5247061`, +38–54 h on S-04), the audio reclassification (`b5441e6`), the OBS-host design
(`5468ec2`, X-05..X-07 now 56–87 h together), O-06's effort cut to 6–10 and X-05's to 20–32
(`32b0c39`), R-02's TLS half (`cb91799`) and C-02/C-03 (`a73c02c`, `35a2f1e`).

### Changed since `44e382c`

Rows whose status or evidence moved, and the commit that justifies it. `→` is the status after this
refresh. Rows not listed were re-read and left alone.

| Row | What changed | Commit |
|---|---|---|
| C-02 | partial → **done**. The additive `gpu` object (`epoch`, `resets`, `recovering`, `cpu_fallback`, `reason`) is committed with 29 ABI tests and `QT-ENGINE-ABI.md` §2.3. Consuming it in the shell is C-03, not this row. | `a73c02c` |
| C-03 | stays **partial**. Stage 5 is now committed (`35a2f1e`): the `gpu` object drives a recovery banner, the last frame is held 5 s, and an epoch change re-opens the preview on the newest generation with a balanced probe (E_AGAIN 30 s, E_UNSUPPORTED → CPU notice); `--verify` 250–256 and screenshots 117–120 cover banner/cleared/CPU/older-engine. Remaining: a real forced-loss/TDR run (the injection cannot deliver a new generation) and the outputs' new-segment/IDR state on the cards. Effort 8–16 → 2–4. | `35a2f1e` |
| A-01 | done → **partial**. Source fader/mute are never written back to the item, so they are lost when the collection is re-read; device values are not written to settings. | `b5441e6` |
| A-02 | done → **partial**. `sync_sources` re-applies the item's monitor every frame, so a channel edit snaps back; a monitored source still sleeps after `IDLE_GRACE`. | `b5441e6` |
| A-03 | done → **partial**. The source sync offset snaps back for the same reason. | `b5441e6` |
| A-04 | done → **partial**. The source track mask snaps back for the same reason. | `b5441e6` |
| A-06 | stays **partial**; effort 12–20 → 10–16 and the focused-loudness slot is now specified and priced. | `b5441e6` §3.5 |
| R-02 | missing → **partial**. Opt-in `wss://` with operator PEM chain/key over rustls, no plaintext fallback, a real wss-client test; the shell has no certificate UI and there is no firewall guidance. Effort 16–24 → 8–12. | `cb91799` |
| R-03 | stays **missing**, scope cut: preview fields and the `CurrentPreviewSceneChanged` builder exist; the three studio requests still return 506 and need S-10. Effort 20–32 → 8–12. | `e40c7f9` |
| S-03, S-04 | statuses unchanged (partial/missing); the ABI half is now **committed**, not working-tree: four additive exports enumerate monitors, windows, cameras and every creatable source kind with fields. S-04 also carries the stable-identity design (monitor device path/LUID+target, HWND+class+pid, camera device path; effort +38–54 h), because a saved source currently retargets silently. Only the Qt dialog/Properties body is missing. | `f6050e5`, `85846b6`, `5247061` |
| S-05, S-06 | statuses unchanged (missing/partial); nested-item filters, rename retargeting, cycle refusal, depth truncation reporting and clone-removal semantics are fixed or pinned. The Qt context menu and Scene entry are still absent. | `4947bb5`, `11e051e` |
| S-07, S-08, S-10 | statuses unchanged; S-08 now states the two missing pieces (picker, GPU mix pass) instead of implying no transitions exist; design refs added. | `afd63a1`, `517f50e` |
| S-19, U-02, U-03 | stay **missing**; evidence cites the separate-store persistence design. U-02 effort 24–40 → 20–26 so the settings+collection pair matches the design's 36–54 h; the one FFI gap the design found (recording a live audio-device switch in the settings snapshot) is fixed. | `7b89e36`, `a161b18` |
| O-01, C-04 | stay **done**; recovered recordings are joined into one `(joined)` file after the final stop, and the setting is in the schema. | `06ec912`, `d68d542` |
| O-06, X-05 | moved to **partial**/**partial** before this refresh (staged vcam DLL + `regsvr32` in the installer; staged OBS host); commit refs and the remaining Qt action/UI added. The OBS-host authoring design now exists and prices X-05..X-07 at 56–87 h together. | `32b0c39`, `5468ec2` |
| O-10, P-03, P-04 | statuses unchanged; evidence names `ferrous.multiview/2` (v1 documents unchanged) and the projector design; the renderer is still missing. | `317bc9f`, `afd63a1` |
| U-08, U-10, U-11, U-12 | statuses unchanged; evidence cites the UI audit, its 15 fixes (C01–C15, 63–67 h) and the screenshot harness. None of the 15 is implemented. | `6a383ef`, `06ec059` |
| §0 | Counts and subtotals recomputed; §4 is 10 rows and §5 partial is 2. The old 92/23/25/42 and several subtotals were stale. | `32b0c39` (arithmetic) |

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
| P-02 | Live vertical canvas preview | egui | done | `ui-qt/VerticalPanel.qml` draws `VerticalTextureItem` over the placement editor; `"vertical"` is a shared-preview target of the vertical renderer (ring allocated at the vertical canvas size, published only while the dock is visible, 30 fps, zero-copy BGRA texture + fence), and the schematic remains the fallback with the reason shown. Stream start now carries the live destinations and the Controls dock has a Vertical tally key. Measured: static 8.8 % 3D with the dock visible vs 8.8 % closed, animated 0.76 ms/frame, dock hidden 0.0 % (`tools/vertical-cost.ps1`, `docs/GPU-BUDGET.md`). | - | 0 |
| P-03 | Multiview renderer and multiview projector window | egui+OBS | missing | `MultiviewPanel.qml:13-15` "P1-6 renderer ... does not exist yet"; geometry ABI `1959504`. No `QQuickWindow`/projector code in `ui-qt` (tree search for `Projector`/`Screen` finds only config fields). The **config** half is done (`317bc9f`): `ferrous.multiview/2` (`crates/ferrous-multiview-ffi`) adds `output` and display-indexed projector windows `{display, fullscreen, label, tiles}`, keeps `/1` working and validates display indexes against the shell's count (O-10). `DESIGN-PROJECTOR.md` is the renderer plan and prices P-03+P-04 together at 114–148 h. | The P1-6 auxiliary pass consumes the same `ferrous.multiview` geometry, draws real scene textures per tile, opens a display-picked fullscreen/windowed multiview projector, with render-bench numbers and a `GPU-BUDGET.md` classification. | 60–110 |
| P-04 | Program and source projector windows | egui+OBS | missing | egui has two viewports (`app/src/app.rs:2233-2409`); `ui-qt` has none (no second `Window`, no `Screen` assignment). The projector *config* exists in `ferrous.multiview/2` (`317bc9f`) and `DESIGN-PROJECTOR.md` specifies the target/window model, but there is no renderer or window code. | A `QQuickWindow` per projector on a chosen screen, double-click fullscreen, Esc/double-click exit, cursor hidden, live texture via the shared-preview path (or a dedicated ring), and a re-open path after a device rebuild. | 40–60 |
| P-05 | Scene templates in the Scenes dock | egui | missing | egui has six templates (`app/src/app.rs:132-169`, `6758-6815`); Qt adds a blank scene only (`ScenesPanel.qml:81-86`). | The Scenes "+" offers Blank/Screen/Chatting/Gameplay/Tutorial/Starting soon and creates the documented sources, then places them once native sizes arrive. | 16–24 |
| P-06 | Template library: save/apply/merge a scene | crate | missing | `crates/ferrous-templates-ffi/README.md` (`0ec7515`); not staged by `tools/package-qt.ps1` (grep: no `templates_ffi`). | A Templates panel/dialog listing the store, "Save scene as template", "Apply" with fresh ids and nested-scene rewrite, "Merge collection" with a report, and a staging assert. | 20–32 |
| P-07 | Scene doctor (collection validation/repair) | crate | missing | `crates/ferrous-scenecheck-ffi` (`54983b4`); not staged; no panel in `ui-qt`. No egui UI either (grep `scenecheck`/`doctor` in `app/src`: none). | A "Check scene collection" panel with codes/severities/paths, an opt-in id-preserving repair preview, apply, and a read-back; staging + verify evidence. | 16–24 |
| P-08 | Watchdog incident panel | crate | missing | `crates/ferrous-watchdog-ffi` (`4b5a20e`); not staged; no panel. No egui UI. | Per-kind incident rows (fps, bitrate, reconnect, encoder drops, GPU stalls, render overrun) with hysteresis state and advice-only text; explicitly no automatic action. | 20–32 |
| P-09 | Loudness gain advice and −14/−16/−23 LUFS targets | crate | missing | Meter is live (`6faf7ef`, `39c8913`, `6bcce9b`); `crates/ferrous-loudness-ffi` (`aba6b32`) provides advice and is not staged; no advice row in `MixerPanel.qml`. | A mixer/Properties block that shows target, integrated LUFS, true peak and the crate's ceiling-clamped gain advice, plus a one-click "apply to master" that goes through the existing fader path. | 8–12 |
| P-10 | Automation rules (timed/event triggers) | crate | missing | `crates/ferrous-automation-ffi` (`6f94cc7`); not staged; no panel. No egui UI. | A rules list (every, daily, on_output, on_scene, on_startup, on_watchdog), enable/disable, cooldown state, action picker and a confirmation for destructive actions; persistence of the returned state document. | 24–40 |
| P-11 | Chat rules, commands and gift triggers | crate | missing | `crates/ferrous-chatrules-ffi` (`e4e6911`); not staged. The Qt chat dock is a read-only feed (`ui-qt/TikTokChatDock.qml`); no rule UI. No egui UI. | A moderation/commands panel over the TikTok room feed: filters, allowlists, caps, cooldowns, gift triggers, replies/actions, with a deterministic preview of a message. | 24–40 |
| P-12 | Recording presets and the speed/quality benchmark | egui | missing | egui window at `app/src/presets_ui.rs:1`, `139`; entry `Settings → Recording → Presets & benchmark` (`settings_ui.rs:133`). The config schema excludes `recording_presets` with "Managed by the Recording presets window" (`schema.rs:245`), and Qt has no such window (grep `benchmark` in `ui-qt`: no consumer). | A window that lists built-in/user recording presets, applies one to `record.*`, and runs the same encoder speed/quality comparison (or an FFI over `ferrous-bench`) with progress, cancel and an apply step. | 24–40 |
| P-13 | Link output panel and receiver quality/reset | egui | partial | Qt now has `ui-qt/LinkPanel.qml` as the closed `link` dock beside Stats (layout schema v11, View → Ferrous Link dock): senders from `ferrous_outputs_get_json`'s `link` entries joined with `settings.links` for target/codec/fps, and the additive `role:"receiver"` entries with jitter p95/std, loss/late per mille, decode p50/p95/p99, reordered, `window_ms` and `samples`, plus a per-receiver **Reset** through `EngineBridge::linkQualityReset` → `ferrous_link_quality_reset` (optional export, resolved in the symbol table). Zero samples renders "no data / waiting for frames"; hidden or stopped receivers drop out; health is a documented loss/late/decode-p95 band (`ui-qt/README.md` "Ferrous Link panel", `KI-31`). Files: `ui-qt/LinkPanel.qml`, `statsbridge.{h,cpp}`, `enginebridge.{h,cpp}`, `Main.qml`, `docklayoutcontroller.cpp`, `CMakeLists.txt`; screenshots `271–276-link-*` in `--verify`. **Remaining:** no live "connected/fps/Mbps/latency/RTT" line for a selected receiver (`LinkQuality` carries no RTT), and the Settings Link list is still the generic `SettingsListField`, not the curated egui Link tab. | A selected-receiver line (state/fps/Mbps/latency, plus RTT if the engine exposes it) and the curated Link output editor (settings or a dedicated panel) matching egui's tab, with reset confirmed by a read-back. | 8–12 |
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
| S-03 | Source kinds and the Add Source dialog | egui+OBS | partial | Qt offers four kinds: Color, Test Pattern, Display Capture (monitor 0, cursor), Application Audio (empty process) (`SourcesPanel.qml:330-338`, `enginebridge.cpp:1735-1748`). The **ABI half is done** (`f6050e5`): `ferrous_source_kinds_json` derives every `SourceConfig` variant the platform can create from `ferrous-core` and returns its label, complete default config and editable fields, so the Qt list can be generated instead of hand-written; the Qt dialog itself is unchanged and still offers four. egui offers 14 built-ins plus plugin/OBS types, recent sources, tiles and "add existing source" (`app/src/add_source.rs:34-108`, `200-268`). `KI-06`. | The full catalog with per-kind creation defaults, a recent list, an existing-source picker (live reference), and an inline "needs a device/window/file" state instead of creating a broken source. Ship with S-04. | 24–40 |
| S-04 | Per-source settings editors and capture enumeration | egui+OBS | missing | `PropertiesPanel.qml:237-297` exposes X, Y, uniform scale and opacity only. egui has per-kind editors (monitor, window title, game program, camera, media file, text/font/outline, browser URL/CSS, app process, Link sender/PIN, clone target, nested scene, plugin settings) (`app/src/app.rs:5101-5184`). The **ABI half is done** (`f6050e5`): `ferrous_capture_monitors_json` (index/stable id/friendly+device name/geometry/DPI/primary/refresh + ready `display_capture` source), `ferrous_capture_windows_json` (bounded 400: hwnd/title/class/pid/process + `window_capture` source), `ferrous_capture_cameras_json` (friendly-name ids the media path matches), and `ferrous_source_kinds_json` (fields/options/ranges per kind); see `docs/QT-ENGINE-ABI.md` §2.4. `DESIGN-SOURCE-EDITOR.md` is the shell plan (95–149 h for all 17 kinds). `DESIGN-STABLE-SOURCE-IDS.md` (`5247061`) adds the identity half (+38–54 h): optional monitor device path/LUID+target/device name, HWND validated by class+pid, and an MF device path next to the legacy mirror, resolved id → legacy → refuse (never falling back from a present id that misses) and dual-written at pick/apply, no schema bump. It also corrects KI-27's workaround (there is no pre-flight check for capture sources) and records that both display paths fall back to the primary display on an out-of-range index; KI-28 (an edit reopens the capture device) stays open. The Qt editor still exposes only transform fields. | A `Loader`-style Properties body per kind, backed by the capture-probe ABI (monitors, windows, cameras, audio processes, fonts; the last two still lack lists) and file pickers; edits go through `ferrous_source_update_json`'s `source` replacement and are verified by read-back, with the stable id written next to the legacy mirror at pick time. | 98–164 |
| S-05 | Source clone, duplicate and copy/paste | egui+OBS | missing | egui has Copy/Paste (reference), Paste (duplicate), "Duplicate (as a clone)" and filter copy/paste (`app/src/app.rs:8024-8068`). Qt has no context menu on `SourceRow` (only visibility and drag reorder). The engine's clone semantics are now pinned (`4947bb5`): removing an original keeps the clone's id, retargets nothing, draws nothing and the scene doctor reports `clone_source_missing` (`docs/DESIGN-SCENE-GROUPS.md` §1.7), so the UI can implement copy/paste without guessing. | Context menu with Copy, Paste reference (`Clone`), Paste duplicate (fresh source), Copy/Paste filters, and Clone target remapping; disabled states and labels match egui. | 8–12 |
| S-06 | Nested scenes as a source | egui+OBS | partial | Engine/core support `SourceConfig::Scene` (`scene.rs:97`) and the FFI accepts it through `add_json` (`ferrous.h:1240-1252`). Qt's Add Source has no Scene entry; imported nested scenes display as `scene` (`enginebridge.cpp:1817`). Engine-side defects are fixed in `4947bb5`: a nested item's filters now draw (CPU chain, no extra GPU pass), `ferrous_scene_rename` rewrites every name-keyed nested reference in one mutation and refuses a duplicate name, `add_json`/`update_json` refuse cycles with the path (`would_cycle`), a depth-cap truncation is reported once via an engine event, and clone-target removal is pinned. Deliberately left by that commit: egui's Add Source is not wired to `would_cycle`, Qt has no row badges, and Link target names are not rewritten by a collection rename (`docs/DESIGN-SCENE-GROUPS.md` §1.7). The scene doctor keeps reporting `scene_cycle`/`nested_scene_missing`/`clone_source_missing`. | "Scene" in Add Source with a scene picker, cycle refusal, and a Properties row that can switch the nested scene; imported cycles keep the scene-doctor report. | 12–20 |
| S-07 | Source groups | egui+OBS | missing | No `Group` variant in `SourceConfig` (`scene.rs:9-144`); OBS import maps groups to nested scenes (`import_obs.rs:448-476`). No group UI in `ui-qt` (grep `Group` in `SourcesPanel.qml`: none). `DESIGN-SCENE-GROUPS.md` (`11e051e`) is the plan (model, compositor, audio summing, import mapping) and its effort is consistent with this row. | A group item in the core model (children, group transform, visibility/lock propagation, audio summing rule), compositor support, mixer behaviour, and an OBS import mapping that preserves groups. | 60–110 |
| S-08 | Scene transitions and per-scene overrides | egui+OBS | partial | The data model already carries both levels: `TransitionKind` has all eight OBS kinds, the collection JSON holds `transition` plus a per-scene override (`crates/ferrous-core/src/scene.rs:883-923`, `996-1021`, default Fade/300 ms), and OBS import maps both (`crates/ferrous-core/src/import_obs.rs:349-414`, `592-605`). The engine already plays them on every program change, scene override first (`ferrous-engine/src/lib.rs:3856-3905`). Exactly two pieces are missing. **(1) The Qt picker/editor**: no way to choose kind/duration or edit a per-scene override (`ScenesPanel.qml:71-79` only calls `set_current`), and the ABI has no `set_program` with a transition, no transition state and no transition events. **(2) The GPU mix pass**: playback today is a CPU blend — two composes, two BGRA read-backs and a full-frame blend per frame, plus a third compose for encoders — which works but breaks the brief's read-back/wait invariants; replacing it is a new pass and needs a `GPU-BUDGET.md` decision (`docs/DESIGN-TRANSITIONS.md`, 83–113 h for the whole design; the picker is the first slice). This corrects the older "immediate cut" wording. | A transition picker (Cut/Fade/Fade-to-colour/Swipe/Slide/Stinger/Matte/Luma) with duration/matte/stinger fields, per-scene override, write through `set_collection`, and a recorded pixel/behaviour verify (including the CPU-blend and fast-path cost while a transition runs). | 20–32 |
| S-09 | Scene-item show/hide transitions | egui+OBS | missing | Core has `show_transition`/`hide_transition` (`scene.rs:622-624`); egui edits them (`app/src/app.rs:7953-7993`); `ItemPatch` does not accept them yet (`crates/ferrous-ffi/src/scenes.rs:47-52`, `200-201`). | Two optional fields in the item patch + Properties rows and presets (None/Fade/Slide×4, 250/500/800/1200 ms), with a verify that a hidden source fades out. | 12–20 |
| S-10 | Studio mode: private preview scene + program | egui+OBS | missing | egui has the full layout (`app/src/app.rs:5529-5601`, `7024`) and the engine has `set_studio_scene`/`studio_preview` (`ferrous-engine/src/lib.rs:1984-2014`). `ferrous-ffi` exposes neither (grep `studio` in `ferrous.h`: none); Qt says "no preview/program pair" (`REMOTE-PROTOCOL.md` §1.7). `DESIGN-STUDIO-MODE.md` prices the build at 76–100 h, including the multi-target ring it shares with the projector rows (paid once, not twice); `e40c7f9` already added the remote preview fields and the `CurrentPreviewSceneChanged` builder, but the three studio requests still return 506. | Preview/program API in the FFI, a second preview texture (or ring), Preview–Transition–Program layout, scene edit target = preview, "Transition" pushes to program, and remote/studio events agree. | 50–80 |
| S-11 | Canvas editing: drag, 8 resize handles, rotate, crop, snapping | egui+OBS | missing | egui implements it (`app/src/app.rs:5865-6110`); Qt's Preview is output-only (`KI-03`, `ui-qt/README.md`). Properties edits numbers only. | Pointer hit-testing and handles in `PreviewPanel`, Alt-crop, Shift/Alt modifiers, snap guides, cursor changes, undo/commit semantics, and keyboard arrow nudging; parity with `Transform::apply_drag` (`scene.rs:417-500`). | 60–90 |
| S-12 | Full transform fields: rotation, scale X/Y, crop, blend, scale filter, bounds | egui+OBS | partial | Qt exposes X, Y, uniform scale, opacity (`PropertiesPanel.qml:237-297`). The model and patch accept `scale_x/scale_y/rotation/crop/blend/scale_filter` (`scene.rs:192-213`; `ferrous.h:1260-1263`). | Fields for scale X/Y (link toggle), rotation, crop L/T/R/B, bounding box, blending mode and scale filtering, with reset-per-field and a `source_update_json` round-trip test. | 10–16 |
| S-13 | Filters panel and every implemented filter type | egui+OBS | done | `9251107`; schema `bb86d17`; 6 video + 7 audio kinds; generated editors (`FiltersPanel.qml`, `FilterParamRow.qml`); Apply/Revert/presets verified. | — | 0 |
| S-14 | OBS filter families not implemented at all | OBS | missing | Video: only chroma key, colour correction, scroll, LUT, background removal, plugin (`crates/ferrous-core/src/filters.rs:121-171`). Audio: only gain, noise suppression, gate, compressor, limiter, plugin, VST3 (`filters.rs:10-48`). No sharpen, blur, image mask/blend, colour key as a distinct filter, 3-band EQ, expander, upward compressor or invert polarity in the core enums. | Engine passes + schema entries + panel editors for the missing OBS families that the product wants; each with parity/GPU evidence. Mask/blend can reuse the matte machinery, but it is engine work first. | 40–80 |
| S-15 | Filter editor extras: plugin/VST3 pickers, drag reorder, undo, live preview | egui+OBS | partial | Qt edits chains and presets, but the README lists no plugin/VST3 picker, reorder is buttons only, no undo/copy, and a drag commits on release so the picture updates only on Apply (`ui-qt/README.md` "Left for filters"). | A plugin/VST3 picker for filter kinds, drag reordering, undo/redo and copy/paste of filters between sources, and a non-destructive live preview while dragging. | 16–24 |
| S-16 | Source lock, keep-running and per-item vertical toggles | egui | partial | The engine patch supports `locked`/`keep_running` (`ferrous.h:1258-1263`); `SourceRow.qml` displays `locked` but has no lock action (only visibility + drag), and no keep-running action. Vertical visibility is editable only in the Vertical dock. | Row toggles and context items for lock, keep-running, and the per-item vertical flag, all through one partial patch and a read-back. | 6–10 |
| S-17 | Source order, blend mode, scale filtering and colour | egui+OBS | missing | egui has Raise/Lower, Order, Blend, Scale Filtering, Set Color (`app/src/app.rs:7862-7952`, `8004-8022`). Qt can only drag-reorder (`SourcesPanel.qml:273-278`); no colour/blend/scale-filter UI. | Context menu with Bring to Front/Up/Down/Send to Back, Blend (7 modes), Scale Filter (6), Set Color/Reset, all through `source_update_json`/`move`. | 12–20 |
| S-18 | Source screenshot | egui | missing | egui `SourceAction::Screenshot` (`app/src/app.rs:2363-2391`, `7905`); no Qt action and no `Engine::source_view` FFI export (grep `source_view` in `ferrous.h`: none). | A source-view export (or a dedicated capture call) and a Save dialog that writes the source's current picture as PNG. | 8–12 |
| S-19 | Persist the scene collection across runs | egui+OBS | missing | `KI-07`; `docs/BETA-RELEASE.md` §1.2 line 69: "The engine starts from defaults and nothing writes settings or scenes back". No `collections/`/`active.json` handling in `ui-qt` (grep `collection.json`: only verify fixtures). `DESIGN-PERSISTENCE.md` (`7b89e36`) chooses the model: a **separate Qt store** under `%APPDATA%\Ferrous\Ferrous Studio Qt Shell`, seeded once by the migration wizard, never writing the classic store; the shell pair is 36–54 h; the one FFI gap the design found (recording a live audio-device switch) is fixed in `a161b18`. | Shell-owned atomic save/load of the collection (and backup) on change/exit and at startup, with the library naming in U-03; OBS import and migration land in the same store. | 16–28 |

---

## 3. Audio

Audio is deep but not finished. Channels, solo, master gain, monitoring, delay, six track sends,
devices and EBU R128 meters are live, and **per-source audio already exists engine-side**: every
`SceneItem` carries volume, mute, tracks, monitoring and sync, the engine creates one channel per
audio-bearing source, and OBS import maps all six fields (`DESIGN-AUDIO-PARITY.md` §1.2–1.3). The
bug is the **write path**: Qt edits the channel only, so `sync_sources` re-applies the item every
frame (track, monitor and delay snap back), fader/mute are never mirrored into the item (lost when
the collection is re-read), and a monitored source sleeps after `IDLE_GRACE`. Balance does not exist
anywhere. The target model is "a source *is* a channel" — one gain node per source, mirrored into the
item with a change guard, plus an OBS Advanced-Audio Sources tab. `DESIGN-AUDIO-PARITY.md` prices
A-01..A-05 together at **50–78 h** (plus 10–16 for the optional focused loudness), which is how the
row efforts below are apportioned.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| A-01 | Mixer channels, faders, meters, mute, solo, master fader — and the per-source write path | OBS | partial | `6bcce9b`, `6fe952c`; `MixerPanel.qml`, `ChannelStrip.qml`; `ferrous_audio_set_solo`/`_master_volume` in `ferrous.h:631-646`. The channel path works, but source strips call the channel only (`mixerbridge.cpp:1067-1119`, `1157-1171`), so fader/mute are lost when the collection is re-read; device faders are not written to `audio.*_volume` either (that half is U-02). Per-source audio is implemented engine-side (`scene.rs:596-614`; one channel per source, `lib.rs:6213-6222`). This row carries the engine change guard, the `ItemPatch` audio fields, `ferrous_source_audio_json`, the strip routing, the Sources tab and balance. | A source *is* a channel: strip and row edits commit to `audio_volume`/`audio_muted`, the item is applied with a change guard so neither writer fights, and a stable Sources tab lists every audio-capable item. Evidence A1/A2/A6/A8/A10 in the design. | 34–52 |
| A-02 | Monitoring off / monitor-only / monitor+output | OBS | partial | `ferrous.h:611-617`; `ChannelStrip.qml:324-333` cycles the three modes, but `sync_sources` re-applies `audio_monitor` from the item every frame (`lib.rs:6254-6262`), so a strip edit snaps back, and a monitored source sleeps after `IDLE_GRACE` because `needed` ignores monitoring (`lib.rs:6135-6141`). | Monitor is committed through the item, `needed` keeps a monitored source alive off-canvas, and the monitor-only path is silent on every track (design A4/A5). | 4–6 |
| A-03 | Sync offset (delay) | OBS | partial | `ferrous_audio_set_delay_ms` (`ferrous.h:625`); `ChannelStrip.qml:404-417` (−/+10 ms, reset, 0–5000). On a source strip the value is re-applied from `audio_sync_ms` every frame, so it snaps back; negative offsets (OBS allows them) are clamped on import and remain unsupported. | Source sync offset is written to the item and survives a re-read; ±10 ms, 0–5000, read-back, with the delay audible only on that source (design A3). | 2–4 |
| A-04 | Per-track routing (tracks 1–6) | OBS | partial | `ferrous.h:603-608`; `ChannelStrip.qml:385-395` track menu; schema `record.audio_tracks` is a multiselect. A source strip's mask is re-applied from `audio_tracks` every frame, so it snaps back. | Tracks are committed through the item and exposed as the OBS 1–6 matrix in the Sources tab, with a round-trip (design A6). | 2–4 |
| A-05 | EBU R128 loudness meter (integrated/true peak/LRA) | OBS | done | `6faf7ef`, `39c8913`, `6bcce9b`; `ferrous.h:538-568`; `MixerPanel` master block. | — | 0 |
| A-06 | Loudness per channel, not per track | egui | partial | The ABI exposes loudness per track (`ferrous.h:538-543`); a strip shows the lowest track it feeds (`KI-11`). `DESIGN-AUDIO-PARITY.md` §3.5 specifies the cheap answer: one `loudness_slot` per channel, `ferrous_audio_loudness_focus`, one extra 3.84 kB copy per tick, measured with `loudness_meter_cost` (+10–16 h). | Either that focused slot (measured against the mix thread) or a UI that groups strips by track and never implies per-channel truth. | 10–16 |
| A-07 | Filter chains for desktop, mic and extra mixer channels | OBS | missing | `FiltersPanel` edits the selected **scene source** only (`FiltersPanel.qml:19-70`; `filtersbridge` reads `engineBridge.collectionJson`). The desktop/mic channel filter chains exist in settings (`AudioSettings::desktop_filters`/`mic_filters`) but have no Qt editor. | Select a mixer channel and edit its audio chain (same schema/panel), with Apply through the channel API or settings patch and a read-back; covers extra inputs too. | 12–20 |
| A-08 | Extra audio inputs and GoXLR auto-setup | egui | missing | egui detects a GoXLR and builds its channels (`app/src/app.rs:778`, `settings_ui.rs:935-974`); Qt has no detection/setup (grep `goxlr` in `ui-qt`: none). Extra inputs are only engine settings. | A "Devices / extra inputs" panel that detects GoXLR, proposes its playback/mic channels with groups, lets the user add/remove extra inputs, and writes `audio.extra_inputs`. | 16–28 |
| A-09 | Mixer groups and vertical strip layout | egui | missing | egui collapses groups and has a vertical mixer (`app/src/mixer.rs` group headers; `UiSettings.mixer_vertical`/`mixer_collapsed_groups`, `settings.rs:734-784`). `MixerPanel.qml` has neither (grep `group`/`vertical` only finds alignment). | Group headers with combined peak/mute and collapse state, plus a vertical layout toggle that survives restart. | 16–28 |

---

## 4. Outputs

Record/stream/replay/vcam and the output lifecycle were closed by `01aa5e0`/`cddb59c`. M3 adds the
device-loss half: a recording restarts into a new segment (`30e6dea`), and a final stop joins the
segments into one `(joined)` file without touching the originals (`06ec912`), with the setting
exposed in Settings (`d68d542`). What remains is destination management, service validation,
in-shell vcam registration and the setup wizard.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| O-01 | Record/stream/replay/vcam cards, pending state, bytes, stop completion | egui+OBS | done | `01aa5e0`, `cddb59c`; `controlsbridge.cpp`; `ferrous.h:987-1047`. A recording that survived a device loss ends as one file: `06ec912` joins the base and every `(recovered)` segment into `(joined)` with the concat demuxer, `-c copy`, a per-segment compatibility probe and originals kept; `record.join_recovered_segments` (default true) is rendered by the Settings schema (`d68d542`). | — | 0 |
| O-02 | Multi-destination controls and per-destination state | OBS | partial | The engine accepts `destinations` (`ferrous.h:987-993`) and Settings can edit the generic list (`schema.rs:584-588`), so a saved-settings start (`{}`) can use them. The Controls **custom server + key** path sends `{"main":[…],"destinations":{}}` (`enginebridge.cpp:779-783`); the card has no per-destination add/remove/start/stop/status controls (only the Stats table reports them). | Stream card support for named destinations (add/remove, per-destination enable, canvas, encoder/bitrate, start/stop, live/reconnecting/error), with one report per destination. | 12–20 |
| O-03 | Stream service catalog, key validation, bitrate ladder | OBS | missing | `crates/ferrous-streamservices-ffi` (`140bf6b`) is not staged; Settings' Service is a text field; Pre-flight only proves a TCP connect (`KI-16`). | Service picker (Twitch/YouTube/Kick/TikTok/Facebook/custom) that fills server/ingest and validates key shape, plus a resolution/fps bitrate ladder with warnings; staged and verified offline. | 12–20 |
| O-04 | Replay buffer, save, vertical twin | OBS | done | `controlsbridge` replay card; `ferrous.h:1009-1030`; `replay.vertical_too` in schema; `cddb59c`. | — | 0 |
| O-05 | Virtual camera start/stop and status | OBS | done | `ferrous.h:1039-1047`; `controlsbridge.cpp:882-911`; `5974399`/`bc59b59` fixes. | — | 0 |
| O-06 | Virtual camera install/uninstall | OBS | partial | Staged and registered (`32b0c39`): `tools/package-qt.ps1` builds `ferrous-vcam-source` on demand and copies `target\release\ferrous_vcam_source.dll` beside the shell as `ferrous_vcam.dll` (asserted); `installer/FerrousQt.iss` runs `regsvr32 /s "<app>\ferrous_vcam.dll"` after the copy and `/u` on uninstall. That is the same machine-wide registration (HKLM CLSID `{93AC3189-…}`) the egui app makes from Tools → Install Virtual Camera (`crates/ferrous-vcam-source/src/source.rs:916-997`, `crates/ferrous-vcam/src/win.rs:151-183`); a per-user setup does it with one `ShellExecute("runas")` prompt. **Remaining gap:** the shell itself has no install/uninstall action or `installed` readout (`ferrous-ffi` exposes no `vcam_install`; egui reads `ferrous_vcam::win::installed()`), so a camera removed outside the installer must be re-registered by hand. | An in-shell camera row that shows registered/unregistered, installs and uninstalls through a new FFI export (or a shell-side helper) with one elevation, and is covered by the vcam e2e path. | 6–10 |
| O-07 | Vertical canvas output | egui | done | `776cd2a`, `f536e7f`; per-scene placements persist and a destination can use the vertical canvas (`StreamDestination::canvas`). The **live preview** is P-02. | — | 0 |
| O-08 | Recording format, audio codec, multi-track audio, output size | OBS | done | Settings schema fields `record.format`, `record.audio_codec`, `record.audio_tracks`, `record.output_size` (`schema.rs:603-652`) feed the engine's recording settings; encoder profiles per role are `b878947`. | — | 0 |
| O-09 | Stream reconnect and partial-start reporting | OBS | done | Engine reconnect; `cddb59c` returns one report per destination while keeping a partial start `RUNNING`; `KNOWN-ISSUES.md` §3. | — | 0 |
| O-10 | Multiview/projector configuration (`ferrous.multiview/2`) | crate | partial | `crates/ferrous-multiview-ffi` (`317bc9f`): schema v2 adds `output` and projector windows `{display, fullscreen, label, tiles}`; v1 documents are still accepted with v1 semantics and upgrade explicitly; display indexes are checked against the shell's `screenCount`; 8-projector cap. **Renderer missing**: no flattened-grid compose, no projector window, no per-target ring, no `ferrous_multiview_*`/`ferrous_projector_*` in `ferrous-ffi`. | P-03/P-04's renderer opens the configured windows and composes the flattened grid from the same JSON, with `GPU-BUDGET.md` numbers. | 0 (config; renderer counted in P-03/P-04) |

---

## 5. Remote control

The v5 server answers 36 request types with the same codes and fields as the egui dispatcher
(`c182c84`, `7f9aa2b`, `2d4deb3`). TLS is now opt-in on the listener (`cb91799`); what remains is
the shell certificate UI, studio mode and the request families in `docs/REMOTE-PROTOCOL.md`.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| R-01 | obs-websocket v5 server: 36 requests, auth, events, batch | OBS | done | `2d4deb3`, `c182c84`; `REMOTE-PROTOCOL.md` §2; verify 194–203. | — | 0 |
| R-02 | `wss://` / TLS listener and certificate | OBS | partial | The listener is done (`cb91799`): an optional `tls {cert_pem, key_pem}` in the start JSON loads a PEM chain/key over rustls 1.2/1.3 **before** the bind, refuses to start on any error (no silent plaintext fallback), reports `tls` in the status, and has a real wss-client test; plain `ws://` stays the default. **Shell half missing**: `ui-qt` has no consumer for `tls` (grep), so there is no certificate picker, no expiry/rotation display and no firewall guidance; the operator edits the start JSON. | A Settings/Multi-destination block that picks a certificate/key, shows scheme and expiry, refuses plaintext on the TLS port, and warns about the LAN firewall rule; verified with a real client handshake. | 8–12 |
| R-03 | Studio mode over remote | OBS | missing | Preview-scene and transition requests are 506; `SetStudioModeEnabled(true)` is 205; `GetStudioModeEnabled` is always false (`REMOTE-PROTOCOL.md` §2.4, §6; `KI-18`, which still says 205 for the three). Depends on S-10. The remote half is partly built (`e40c7f9`): `GetSceneList`/`GetCurrentProgramScene` carry `currentPreviewSceneName`/`Index`, the `CurrentPreviewSceneChanged` builder and tracker exist, and the 506 comment names the wait; the three requests and the state itself still do not exist. | `GetStudioModeEnabled` truthful, preview set/get, transition trigger, `StudioModeStateChanged`, and an event on the program change; verified with a real client. | 8–12 |
| R-04 | Missing request families: filters, transforms, media transport, scene items, per-source audio, vcam, hotkeys, groups, transitions | OBS | missing | `REMOTE-PROTOCOL.md` §6 lists each family and its example types; filters/transforms/media/scene-item creation/order/per-source audio/vcam/hotkeys return 204. `DESIGN-AUDIO-PARITY.md` §5.5 maps the four per-source audio requests onto the item fields once the audio write path lands, so that family should follow A-01..A-06 rather than invent a second store. | Implement the families clients actually use, in dependency order: transforms + scene-item order, filters, per-source audio (tracks/balance/sync/monitor), vcam, hotkeys, media transport, then groups/transitions. Each answer must be a real value, not a constant. | 60–100 |
| R-05 | UUID addressing and factual answers | OBS | partial | Names only; `sceneUuid` is synthetic; `GetStats`/`GetVersion`/`outputBytes`/`outputPaused`/`Toggle*` are documented constants or predictions (`REMOTE-PROTOCOL.md` §5.2; `KNOWN-ISSUES.md` §3). | Stable UUIDs (or a documented name-only compatibility mode), real stats/bytes/paused/congestion values, and `Toggle*` returning the observed state after the transition. | 12–20 |

---

## 6. Plugins

The OBS plugin host is already out-of-process (`crates/ferrous-obs` spawns
`ferrous-obs-host.exe`) and ships in the Qt payload (`32b0c39`); M1 recovery is committed. VST3 has
a full editor but no audio path. Native and OBS plugin sources have no UI.
`DESIGN-OBS-PLUGIN-HOST-QT.md` (`5468ec2`) is the authoring plan (56–87 h for X-05..X-07): one
additive `ferrous_obs_source_types_json`, creation/settings on the existing ABI, an additive
`Create{name}` host request, and a mandatory `Host::request` serialisation fix before any new FFI
call (two callers can currently swap replies).

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| X-01 | VST3 scan, load, parameters, programs, state, embedded editor | egui/OBS | done | `5377228`, `b23b901`, `108dc7b`; `Vst3Bridge`/`Vst3EditorHost`; verify 45–52. | — | 0 |
| X-02 | VST3 as an audio insert/filter | OBS | missing | The core has `AudioFilter::Vst3` (`crates/ferrous-core/src/filters.rs:40-48`), but the VST3 dock is a test bench with no routing (`KI-13`) and the Filters panel has no plugin picker (`ui-qt/README.md` "Left for filters"). | A picker that adds a VST3 filter to a channel/source chain, state save/load through the chain, editor opening from the filter row, and measured audio continuity (no dropouts) with the plugin in the chain. | 40–60 |
| X-03 | VST3 crash isolation | OBS | missing | Plugin code runs in-process; a crashing plugin takes the shell (`ui-qt/README.md` "Crash isolation"; `KI-13`). | A helper process (or hard isolation) for VST3 with the same editor/host bridge, restart/backoff, and a "plugin crashed, chain bypassed" state. | 40–80 |
| X-04 | Native Ferrous plugin sources UI and manager | egui | missing | egui lists plugin sources in Add Source (`app/src/add_source.rs:224-268`); Qt's Add Source has none and there is no plugin list/manager. Engine discovery exists (`041e34a`). | Plugin manager (discovered DLLs, versions, load errors, enable/disable) and plugin kinds in Add Source with their settings editor. | 20–32 |
| X-05 | OBS plugin host (out-of-process, OBS 30–32) | OBS | partial | The host exists (`PLUGIN-ISOLATION.md` premise; `crates/ferrous-obs/src/lib.rs`), and imported `obs_plugin` sources can run when it is found. It ships since `32b0c39`: `tools/package-qt.ps1` copies `target\release\ferrous-obs-host.exe` into the payload root beside `ferrous_qt.exe` (asserted), which is where `host_path()` and pre-flight look (`crates/ferrous-obs/src/lib.rs:31-44`, `ferrous-preflight-ffi/src/checks.rs:913-933`). **2026-12-04 `feat/obs-ui`**: the shell now adds a plugin source (type list), shows host state (state/reason/message/host path/OBS version) and the M1 status chip, and edits the live tree — see X-06. It still needs OBS Studio 30-32 installed for its `libobs`, and nothing here was run against a real host. | Fix the request serialisation and directory scans, then add a plugin source browser with OBS types and per-source settings, and show starting/running/backoff/failed in the Sources row; the host binary is already staged. | 24–36 |
| X-06 | Add/settings for OBS plugin sources | OBS | partial | **2026-12-04 `feat/obs-ui`**: Add Source's Plugins section is shown; *OBS Plugin Source* opens the type picker, which is grouped from `ferrous_obs_source_types_json` (Video/Audio sections, `duplicate_name` ids, host/OBS version, state/reason, Refresh that calls `..._refresh`), and a pick creates `{"kind":"obs_plugin","type_id":…,"name":…,"settings":"{}"}` (settings is a JSON *string* in `SourceConfig`). The Source tab is `ObsPropertyForm.qml`, driven by `ferrous_obs_properties_json`: every node kind (`bool int float text path list color button font group other`) with `visible`/`enabled`/`readonly`/`description`/`range`, one-changed-key writes through `ferrous_source_update_json`, and `ferrous_obs_click_property` for buttons (its reply replaces the tree). Both calls run on the worker with one in-flight request per item (a superseding request drops the older reply). The row chip classifies the M1 text (`starting`/`restarting N/5`/`failed`/`silent`) and `not_running` shows a banner with Retry (`ferrous_source_retry`). Verified offline with fixtures: `ui-qt/Main.qml` cases 312–329, screenshots `obs-01…12` in three themes, zero QML warnings. `ui-qt/README.md` "OBS plugin sources". Not proven here: a real OBS 30–32 host (this machine has none), so the live tree, a real button and a real restart are still untested. The native `plugin` kind stays disabled (no `ferrous_plugin_sources_json`). | Add Source lists OBS plugin types (loading/empty states), creates `{"kind":"obs_plugin","type_id":…}` with settings from the host, and edits them in Properties. | 24–38 |
| X-07 | Plugin recovery: bounded retry + Retry UI | OBS | partial | M1 is done (`159ff4a`, `b2af103`): 0.5/1/2/4/8 s, 5 attempts, 30 s forgiveness, last frame then slate. `feat/obs-ui` adds the UI half: `sourceStates[].statusKind`/`canRetry` classify the engine's text (`starting`, `restarting N/5`, `failed`, `silent`, `start_error`), the Sources chip shows it, and the OBS form's banner has a Retry that calls `ferrous_source_retry` (the export took no caller before). Pinned by `ui-qt/Main.qml` cases 320/326/329 with a fixture tree; the export is called (`retry code: 0`) and the text strings are asserted. Still missing: the same evidence against a real host that actually restarts (no supported OBS on this machine). | A source status chip (attempt N/5, next retry, failed) and a Retry button that calls `ferrous_source_retry`, with the same evidence as the M1 e2e. | 8–13 |

---

## 7. Settings and UX

The Settings window itself is strong: 8 schema tabs plus Hotkeys and Remote, search, validation,
presets, masked secrets. The gaps are storage, library/layout management, pickers, the accessibility
tail and the setup wizard. The visual layer has its own measured plan: `docs/UI-REFRESH.md`
(`6a383ef`) records 8 systemic causes and 15 prioritised fixes (C01–C15, 63–67 h) and
`tools/ui-snapshot.ps1` (`06ec059`) supplies the before/after screenshots and pixel diffs. None of
the 15 fixes is implemented yet, so the UX rows below cite it as the plan, not as done.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| U-01 | Settings window: 8 tabs, search, live validation, presets, masked secrets | egui+OBS | done | `42cb817`, `0d95bc4`, `2a2f5e0`; `SettingsDialog.qml`; verify cases. | — | 0 |
| U-02 | Persist settings and hotkeys across runs | egui+OBS | missing | `KI-07`; `BETA-RELEASE.md` §1.2 line 69. The shell applies settings to the engine and writes only a temp copy (`enginebridge.cpp:1522-1533`); hotkeys come from the live engine document (`hotkeysbridge.cpp:1097`), so they reset with it. `DESIGN-PERSISTENCE.md` (`7b89e36`) chooses a separate Qt profile store seeded once by the wizard; settings + collection together are 36–54 h, and `ferrous_audio_set_device` now records the chosen device in the settings snapshot (`a161b18`), closing the one FFI gap the design found. | Atomic profile save/load in the shell (or a new config ABI) covering settings, hotkeys, audio device choices and **non-secret** fields, with an explicit policy for the stream key; load happens before the engine start; verify restart. | 20–26 |
| U-03 | Profile and scene-collection library | egui+OBS | missing | egui has profiles/collections, rename/duplicate/delete and an active pointer (`crates/ferrous-core/src/library.rs`, `app/src/app.rs:2761-2885`). The Qt toolbar has no Project menu (`Toolbar.qml:313-425`). `DESIGN-PERSISTENCE.md` fixes the store model (separate Qt folder, `active` pair, atomic writes with `.bak`, no inter-process lock); this row is the menu and the lifecycle on top of it. | Project menu with profile/collection lists, new/rename/duplicate/delete, unsaved-changes prompt, import/export, and the active pair restored at launch. | 16–24 |
| U-04 | First-run migration | egui | partial | `af60515`; settings + collection import, but the dock layout is **reported, not applied** (`FirstRunDialog.qml:688-690`; `KI-08`). | Apply the `ferrous.layout.plan/1` to KDDW with validation/rollback, or explicitly drop the plan from the consent UI; verify a restored classic layout. | 8–12 |
| U-05 | Global hotkeys | egui+OBS | partial | Capture/registration/dispatch are done (`ff220f5`, `1daf3a8`: `HotkeyListField`, chord capture, conflicts). `transition` and `toggle_mute` fall through as "not run" and there is no vcam action (`hotkeysbridge.cpp:1526-1669`; `KI-22`). `RegisterHotKey` has no key-up, so Hold pads are one-shot. | Dispatch every catalog action the engine can do (transition after S-10, mute through the mixer, vcam start/stop), document/implement hold via a low-level hook or remove the promise, and snapshot/restore hotkeys after U-02. | 8–16 |
| U-06 | Option pickers for encoders, devices, presets and hotkey targets | egui+OBS | partial | `options_source` is not enumerated (`REBUILD-PROGRESS.md` "Settings schema gaps"; `KI-23`): encoder/preset/hotkey-target/device fields are typed. Path fields guess file vs folder; Link `target`/`codec` are JSON. | An options call (engine probe + config service) that returns encoder, preset, device, scene and action choices; the window renders real dropdowns; path fields carry an explicit file/folder role. | 20–40 |
| U-07 | Layout presets, named layouts, lock, focus mode, Simple/Advanced | egui | missing | egui has five presets, named layouts, lock and focus (`layout.rs:107-127`; `app/src/app.rs:1247-1261`, `5288-5312`). Qt has one layout with Save/Restore/Reset (`Toolbar.qml:438-465`); no Simple mode, no lock, no focus, no presets (grep `Simple`/`lockLayout` in `ui-qt`: none). | Presets (Ferrous/Classic/Analytics/Vertical), named layouts, lock, focus mode, and a Simple/Advanced switch that parks the advanced layout; envelope schema bump and verify each. | 24–40 |
| U-08 | Appearance: theme, glass, UI scale, high contrast, motion — apply live and persist | egui | partial | Toolbar switches the three palettes and glass for the session (`Toolbar.qml:232-252`); `Theme.highContrast` is never assigned, no `uiScale` consumer exists, and no theme/glass value is stored (grep `QSettings`/theme: no theme write). Settings `ui.theme`, `ui.glass`, `ui.ui_scale`, `ui.high_contrast`, `ui.motion` are saved to the engine but do not drive the shell. `UI-REFRESH.md` C01/C02/C15 is the token/type/state plan for the visual half (87.6 % of literal font sizes are 8–10 px; two control languages; five meanings for accent), but no token or state fix has landed. | A single appearance source that reads the settings document at launch and applies theme/glass/scale/high-contrast/reduced-motion live, with persistence and a verify at 100/125/150 %. | 8–16 |
| U-09 | Accessibility P1: focus rings, contrast, integer font sizes, keyboard lists, dialog clamping | egui | done | `3297d0e`; `A11Y-AUDIT.md` P1 list; verify a11y cases. | — | 0 |
| U-10 | KDDW dock chrome from the keyboard | OBS | partial | KDDW 2.5.1 title-bar buttons are `Rectangle`+`MouseArea` and mouse-only (`A11Y-AUDIT.md` §1.5). `Ctrl+W`/`Ctrl+Shift+W` and View menu items exist (`Toolbar.qml:416-424`), but the X/float/maximise buttons remain unreachable. `UI-REFRESH.md` §1.3 shows the 30 px bar is external (`TitleBar.qml`, no `ViewFactory::titleBarFilename()` setter), so its fix (C03) can only remove the duplicate in-panel header; keyboard reach needs a `ViewFactory` subclass or the in-app dock menu. | A patched KDDW title bar (tab stops, `Accessible.name`, Enter/Space) or a fully equivalent in-app dock menu with per-dock focus; tracked against the KDDW override. | 12–20 |
| U-11 | NVDA / screen-reader session | egui | partial | Names/roles were added on icon buttons, lists and the Settings rail (`3297d0e`); no screen reader has been run (`A11Y-AUDIT.md` §10; `KI-26` now says exactly this). `UI-REFRESH.md` Phase 3 prices the pass at 8–12 h and `tools/ui-snapshot.ps1` (`06ec059`) captures the before/after states. | An NVDA session covering Scenes/Sources read order, the Settings rail, mixer faders, dock tabs and the 60 fps preview, with a written pass/fail and fixes. | 8–16 |
| U-12 | 125 % geometry and mixed-DPI native children | egui | partial | Main window/dialogs now clamp to the available area (`3297d0e`); 125 % on 1366×768 and mixed-DPI moves for WebView2/VST3 are unverified (`A11Y-AUDIT.md` §10; `KI-26`). `UI-REFRESH.md` Phase 3 is the same 8–12 h pass, with the 1092×614 dock split, Settings footer and mixer called out. | Verified 125/150 % at 1366×768 and a two-monitor mixed-DPI run with browser and VST3 child windows; fix any clipping/scale mismatch. | 8–16 |
| U-13 | Help, update check, tour, troubleshooting, command palette | egui | missing | egui Help menu (`app/src/app.rs:1307-1339`), palette (`palette.rs`), tour/FAQ (`help.rs`). Qt has none; "Open in external browser" is disabled (`Toolbar.qml:428-431`); `ferrous-update-ffi` is not staged. | Help menu with guide link, update check (staged update ABI, signed or hash-pinned), quick tour, troubleshooting FAQ, and `Ctrl+K` search over panels/actions/settings. | 24–40 |
| U-14 | Setup wizard remainder: ingest ranking, upload test, encoder benchmark | egui+OBS | missing | Qt Setup runs auto-tune only (`34c0ad4`, `65980b3`). egui Setup ranks ingest servers, measures upload/latency/jitter and benchmarks encoders (`app/src/setup.rs`), plus a quick auto-configuration wizard (`wizard.rs`). | A first-run wizard that probes hardware/connection, ranks ingest, recommends canvas/output/encoder/bitrate, benchmarks encoders, and applies through the same settings path with cancel/retry. | 20–32 |
| U-15 | Additional themes / light or system palette | egui | different by design | Three palettes are the product decision (`app/src/theme.rs:17-57`; `Theme.qml`). Not a gap; recorded so it is not re-opened. | — | 0 |
| U-16 | OBS import (collection + profile, unsupported items reported) | egui+OBS | done | `2676aa5`, `b8676d4`, `a6ece0a`; one collection per pass and no encoder choice are documented (`KI-10`). | — | 0 |
| U-17 | Setup & Benchmark, Pre-flight and Diagnostics dialogs | egui+OBS | done | `a6ece0a`, `2ff262c`; FFmpeg start gate; consent preview and local-only zip. | — | 0 |

---

## 8. Correctness and robustness

M2 is nearly closed: stages 1–5 are committed; only a real forced-loss run remains. M3 is done,
including the recording join.

| ID | Feature | Ref | Status | Evidence (verified) | "Done" means | Effort |
|---|---|---|---|---|---|---|
| C-01 | Device-loss detection and rebuild (M2 stages 1–3) | OBS | done | `9b30ab7`, `5fce990`, `9291077`, merge `44e382c`; render loop rebuild, outputs survive, 2 % warm-baseline gate. | — | 0 |
| C-02 | Device-loss stage 4: epoch/recovery fields in the stats ABI | OBS | done | `a73c02c`: `ferrous_engine_stats_json` gains the additive `gpu` object (`epoch`, `resets`, `recovering`, `cpu_fallback`, `reason`), read from the existing `EngineStatus`; no new export and no ABI bump, 34 lib + 29 ABI tests, `QT-ENGINE-ABI.md` §2.3. Consuming it is C-03, not this row. | — | 0 |
| C-03 | Device-loss stage 5: shell recovery state and verification | OBS | partial | `35a2f1e` commits stage 5: EngineBridge reads the stage-4 `gpu` object once (six properties, no new timer), the media banner gains a GPU row (`GPU reset — recovering`, reason and epoch on the right), the last engine frame is held 5 s and Start stays enabled; on an epoch change the preview records the dead generation, acquires nothing while recovering, then does one balanced acquire+release probe of the newest generation (`E_AGAIN` retried 30 s, `E_UNSUPPORTED` → the existing CPU notice). `--verify` 250–256 and screenshots 117–120 cover banner/cleared/CPU-fallback/older-engine. **Remaining:** the injection cannot deliver a *new* ring generation, so a real `FERROUS_FORCE_DEVICE_LOSS`/TDR run is still needed, and the output cards do not yet show the new-segment/IDR state. | A persistent recovery chip/banner driven by C-02, preview re-open asserted after a forced loss, outputs' new-segment/IDR state visible on the cards, and a verify with `FERROUS_FORCE_DEVICE_LOSS`. | 2–4 |
| C-04 | Output recovery (M3): record/replay restart into a new segment, bounded backoff, forced IDR, one joined file | OBS | done | `30e6dea`: output 40 + engine 47 + nvenc 51 tests and 4 real-FFmpeg e2e. `06ec912` adds the join on the final stop: `(joined)` is written with the concat demuxer and `-c copy`, every segment is probed first, a mismatch refuses the whole join, and the originals stay byte-identical; 6 join + 7 e2e tests. Setting `record.join_recovered_segments`, default true (`d68d542`); the replay ring is never joined. | — | 0 |
| C-05 | Encoder profiles per output role and restart | OBS | done | `b878947` (record/live/replay profiles, replay GOP cap, shared ring); restart covered by M3. | — | 0 |
| C-06 | Shared-preview ring reclaim timeout | internal | missing | A consumer that acquires a slot and dies without signalling `free_value` can hold all three slots; there is no reclaim timeout (`ui-qt/README.md` "Fixed in `6280c58`" remaining limit). | A bounded lease/reclaim (or a fence wait with a timeout that retires the generation) so a dead consumer cannot stall the ring, plus a fault-injection test. | 8–16 |
| C-07 | HDR / 10-bit end-to-end | OBS | different by design | Out of scope by decision: preview is BGRA8, `RGBA16F` is refused, every output is SDR 8-bit (`KI-04`; `BETA-RELEASE.md` §1.2; P2-3 open). | — | 0 |

---

## 9. Ordered lists

### P0 — blocks a credible OBS replacement

A streamer hits these in the first week. The first two workstreams are the same blockers the
original page found; the third is the correction the audio design forced. Studio mode and
projectors are **not** in P0: they are features a subset of users enables, the engine already fades
every scene change, and both need a GPU multi-target ring (counted in the P1 rows). They remain
P1 #1/#14/#15, so the top of P1 is the professional tier.

1. **U-02 + S-19 — Persist settings, hotkeys and the scene collection.** Every launch starts from
   defaults; hotkey edits, device choices, scenes, sources, filters and layouts vanish, and an OBS
   import is lost too. One store, one lifecycle: `DESIGN-PERSISTENCE.md` chooses a **separate Qt
   store** seeded once by the wizard, never writing the classic store (36–54 h; the one FFI gap it
   found, recording a live audio-device switch, is fixed in `a161b18`). The stream-key policy must
   be explicit; non-secret fields must survive.
2. **S-03 + S-04 — Source catalog and per-kind settings editor.** Only Colour, Test Pattern,
   Display (monitor 0) and Application Audio (empty process) can be added, and no source can choose
   its monitor, window, camera, file, URL, process or plugin. The ABI is now **committed**
   (`f6050e5`: monitors/windows/cameras plus a 17-kind catalog with fields); the Qt dialog and
   Properties body are the only missing half (`DESIGN-SOURCE-EDITOR.md`, 95–149 h, plus the
   stable-identity design at 38–54 h; the pair prices at 122–204 h).
3. **A-01..A-04 — The per-source audio write path.** Per-source audio exists engine-side, but Qt
   writes the channel only: track/monitor/delay snap back, fader/mute never reach the item, and a
   monitored source sleeps. Persistence (1) makes this worse, because the saved collection would
   carry values the shell never wrote. Fix: change-guarded item mirror, `ItemPatch` audio fields,
   `ferrous_source_audio_json`, strip routing, a stable Sources tab and balance
   (`DESIGN-AUDIO-PARITY.md`, 50–78 h for A-01..A-05; the P0 count is the 42–66 h of A-01..A-04,
   and A-06 is a separate optional 10–16 h in P2).

**P0 effort: 20–26 (U-02) + 16–28 (S-19) + 24–40 (S-03) + 98–164 (S-04) + 34–52 (A-01) + 4–6 (A-02)
+ 2–4 (A-03) + 2–4 (A-04) = ≈200–324 agent-hours.**

### P1 — expected by most users

Visible missing features with a workaround or a narrow audience. Ordered by typical setup order.

1. **S-10 — Studio mode** (preview/program pair, transition trigger; `DESIGN-STUDIO-MODE.md`,
   76–100 h including the ring shared with P-03/P-04).
2. **S-11 — Canvas editing** (drag, 8 handles, rotate, crop, snapping).
3. **S-12 — Full transform fields** (rotation, scale X/Y, crop, bounds, blend, scale filter).
4. **S-17 — Source order, blend, scale filtering and colour menu.**
5. **S-05 — Source clone/duplicate/copy-paste.**
6. **S-06 — Nested scenes in Add Source/Properties.**
7. **S-07 — Source groups** (core model + compositor + import mapping).
8. **S-09 — Scene-item show/hide transitions.**
9. **S-08 — Scene transition picker** (the data model carries collection and per-scene transitions
   and the engine already plays them; the shell cannot choose Cut/Stinger/Matte/Luma or a duration
   and cannot edit a per-scene override. The GPU mix pass is a separate needs-proof item, not in
   this list).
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
19. **R-03 — Studio mode over remote** (preview fields and the event builder are in `e40c7f9`; the
    three requests still 506 until S-10 lands).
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
30. **C-03 — Device-loss recovery banner and forced-loss verification** (C-02, the stats ABI, is
    done; stage 5 is in the working tree).
31. **C-06 — Shared-preview ring reclaim timeout.**

**P1 effort: ≈704–1,176 agent-hours** (dominated by groups, canvas, studio and remote families;
R-03's cut to 8–12 h, C-02's commit and C-03's remaining 2–4 h are reflected).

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

**P2 effort: ≈504–847 agent-hours** (R-02's TLS half, A-06's focused-slot price and the OBS-host
design's 56–87 h for X-05..X-07 included).

---

## 10. Out of scope by decision

These are recorded so the gap list does not chase decisions already made. They are excluded from
P0/P1/P2 and from the effort totals.

| Decision | What stays out | Evidence |
|---|---|---|
| **HDR / 10-bit** | Preview is BGRA8; `RGBA16F` is refused; every output is SDR 8-bit. P2-3 needs a product spec before code. | `KI-04`; `docs/BETA-RELEASE.md` §1.2; `REBUILD-PROGRESS.md` "Decisions pending". |
| **GPU budget P1-5 / P1-7, and any GPU-busier change** | No new pass, texture or copy without a measured product decision. P1-6 (multiview/projector), the second vertical ring and the transition mix pass are therefore *needs-proof*, not free. | `docs/GPU-BUDGET.md` (binding); `REBUILD-PROGRESS.md` "P1-5/P1-7 stay deferred"; `DESIGN-TRANSITIONS.md` §11. |
| **Signing and publish path** | The Qt preview ships unsigned by decision; hashes are published instead. No certificate, winget or release-workflow wiring. | `KI-25`; `3242950`; `docs/BETA-RELEASE.md` §4. |
| **Three themes only** | Graphite, Studio Glass and Broadcast. No light/system palette. | `app/src/theme.rs:17-57`; `ui-qt/Theme.qml`; U-15. |
| **Not parity gaps** | Tray icon, OS file drag/drop and image clipboard are absent from **both** shells (tree search in `ui-qt` and `app/src`). They are new features, not parity work. | `QT-UI-INVENTORY.md` §4 (tray/drag/clipboard rows). |

---

## 11. What I could not verify

1. **Runtime behaviour.** No `ferrous_qt.exe` was built or run for this page. "Done" claims rest on
   committed evidence logs (`--verify`, `render_bench`, test names) and code, not on a fresh run.
   S-08's "the engine already fades" is a three-file code-path reading (ScenesPanel →
   `ferrous_scene_set_current` → engine transition start), not an observed fade; the committed
   `DESIGN-TRANSITIONS.md` (`afd63a1`) reached the same conclusion and flags that `KI-03` still says
   the opposite.
2. **The branch advanced during the refresh.** It moved `06ec059` → `35a2f1e` → `5468ec2` →
   `5247061` → `a161b18` while this page was being edited, and other agents still had uncommitted
   work in `crates/**` (stable source ids, OBS host), `tools/obs-host` and `ui-qt/**`. The page is
   pinned to `a161b18`; uncommitted work is not credited, and line numbers in `ui-qt` may drift.
3. **M2 stages 4 and 5 are committed.** `a73c02c` lands the `gpu` stats object with ABI tests;
   `35a2f1e` consumes it and re-opens the preview. The one thing neither proves is a real ring
   generation change: C-03's `FERROUS_FORCE_DEVICE_LOSS`/TDR run is still outstanding.
4. **KDDW upstream limits** (no tab reorder, side bars crash) come from `docs/KNOWN-ISSUES.md` and
   `ui-qt/README.md`; I did not reproduce them against KDDW 2.5.1.
5. **NVDA, 125 % on 1366×768 and mixed-DPI native children** are unverified in the tree itself
   (`A11Y-AUDIT.md` §10; `KI-26`). U-11/U-12 are marked partial for that reason.
6. **OBS behaviour** is taken from the OBS 30/31 feature set as reflected in `REMOTE-PROTOCOL.md`,
   `OBS_PLUGIN_BRIDGE.md` and the core enums. OBS itself was not run.
7. **Effort estimates** are planning ranges for one agent including verification; they are not
   measured. Engine work (groups, filters, studio mode, VST routing, the audio write path, remote
   families) dominates several ranges and may need a GPU-budget proof first.
8. **Docs that lag the tree.** `PLUGIN-ISOLATION.md` labels the join "uncommitted" although
   `06ec912` is committed; `REBUILD-PROGRESS.md` still calls stage 4 "pending commit" and stage 5
   "remains", and M3 "uncommitted", while listing `30e6dea` and `a73c02c` elsewhere; `KI-03` still
   calls scene switching a cut (the protocol doc was fixed by `517f50e`); `KI-18` says the three
   studio requests return 205 when they are 506; `KI-26` has been corrected by `d34f9b2`. Rows
   above follow the commits and the code, not the stale prose.
