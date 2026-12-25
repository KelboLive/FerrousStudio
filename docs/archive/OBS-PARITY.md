# OBS parity: what the Qt beta actually offers

**Branch:** `ui/modern-shell` · **Checked:** 2026-12-04 against the working tree · **No build or run**
**Question:** a streamer who knows OBS Studio opens `ferrous_qt.exe` — which OBS feature works, which
is partial, and which is simply not there?

## How this was checked

Every row was read out of the tree: the Qt panels named in the row, the Rust model and FFI behind
them, and the docs where the doc is the authority. Nothing was built or launched, so a "works" row
means "the code path and its consumer exist here", not "I watched it work". Where the tree and an
older tester document disagree, the row follows the tree and the note says what the doc still claims;
that is the only way this page can be useful before the next doc sweep.

**Authorities**

- **Deliberate absence:** [BETA-RELEASE.md](BETA-RELEASE.md) §1.2. Nothing here is a bug if §1.2
  defers it.
- **What ships:** BETA-RELEASE §1.1, including its `branch` markers. Two rows were still marked
  `branch` at the last edit (`feat/source-editor`, `feat/obs-properties`); this tree has them.
- **Tester-facing copy:** [KNOWN-ISSUES.md](../KNOWN-ISSUES.md) was audited against this tree on
  2026-12-05 and corrected (F-09/F-10, and KI-03/05/06/07/26/27/31). Rows below cite the code; if a
  document still says "four source kinds" or "nothing persists", it predates that audit.
- **[PARITY-MATRIX.md](PARITY-MATRIX.md)** is pinned to `a161b18` and is stale for S-03, S-04, S-07,
  S-08, S-12, S-19 and A-01. Use it for design and effort, not for status.

**Status vocabulary**

| Status | Meaning |
|---|---|
| **works** | Both the model/ABI and a Qt control exist. The evidence names them. |
| **partial** | A usable path exists, but a named part of the OBS feature is missing or limited. |
| **missing** | No Qt path was found. The evidence names where it would have to be. |

---

## 1. Sources

Ferrous's catalog has **18 kinds**: Display Capture, Display Capture (DXGI, prototype), Window
Capture, Game Capture, Video Capture Device, Application Audio, Image, Media, Text, Color, Test
Pattern, Scene, Source Clone, Group, Plugin Source, OBS Plugin Source, Browser, Ferrous Link
(`crates/ferrous-ffi/src/capture.rs:685-928`). Add Source is generated from that catalog, grouped and
searchable (`ui-qt/AddSourceMenu.qml:52-85`). The native **Plugin Source** stays disabled because the
plugin list export does not exist (`ui-qt/enginebridge.cpp:2852-2853`); **OBS Plugin Source** needs
OBS 30–32 plus `ferrous-obs-host.exe` (KI-30).

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Add source kinds (~13 in OBS) | works | `crates/ferrous-ffi/src/capture.rs:685-928`; `ui-qt/AddSourceMenu.qml:52-85` | 18 kinds in the menu, 17 enabled; pick-first kinds open the generated editor and require the device/file pick first. Native Plugin Source is disabled; OBS Plugin Source additionally needs OBS + host. |
| Duplicate source | missing | `ui-qt/SourcesPanel.qml:644-716` (row menu: group/ungroup/new group/collapse only) | No Qt action. The ABI can add a full item including filter chains (`crates/ferrous-ffi/src/scenes.rs:327`), so this is a shell gap, not a model gap. |
| Rename source | works | `ui-qt/SourcesPanel.qml:406-420`; `ui-qt/SourcesPanel.qml:155-158` (F2/Return) | Inline dialog; id, scene and transform are untouched. |
| Delete source | works | `ui-qt/SourcesPanel.qml:159-161, 395-404` | Deleting a group removes its members (engine rule), and the confirmation is the rail tooltip. |
| Reorder / raise / lower | works | `ui-qt/SourcesPanel.qml:285-307`; `ui-qt/SourceRow.qml:226-255` | Drag reorders and drops into groups. There is no "Bring to front / Send to back" menu item; order is the list only. |
| Group / ungroup | works | `ui-qt/SourcesPanel.qml:240-269, 285-307`; `crates/ferrous-core/src/groups.rs:1-30`; `docs/SCENE-GROUPS-QT-STATUS.md` | Ctrl+click multi-select, Ctrl+G / Ctrl+Shift+G, drop onto a group, nested groups. v1 limits: a group has position + uniform scale only; no group rotation, crop, opacity, blend or filters. BETA-RELEASE §1.2 line 60 still says groups are not implemented — that row is stale. |
| Lock source | works | `ui-qt/SourceRow.qml:155-181`; `ui-qt/SourcesPanel.qml:525` | A locked row cannot be dragged; it stays selectable so it can be unlocked. |
| Visibility | works | `ui-qt/SourceRow.qml:183-203`; `ui-qt/SourcesPanel.qml:162-164, 526-527` | Eye toggle and Space. A member hidden only by its group is dimmed, and the row says "hidden by its group". |
| Per-source properties | works | `ui-qt/SourceEditor.qml:5-8, 85-120`; `ui-qt/SourcePicker.qml:5-13, 106`; BETA-RELEASE §1.1 "Scenes / Sources / Properties" (`branch`) | The editor is generated from the catalog's `fields`, with monitor/window/camera/audio/scene/collection/file pickers and stable ids. Editing an address reopens the capture (KI-28). |
| Copy / paste filters between sources | missing | `ui-qt/FiltersPanel.qml:64-72` (presets are the only reuse) | No copy/paste action in the Sources row menu or the Filters panel. Loading a saved preset is the closest workflow. |

**1. Sources: 8 works, 0 partial, 2 missing.**

---

## 2. Transform

The model carries the full OBS transform: `x`, `y`, `scale_x`, `scale_y`, `crop`, `opacity`,
`rotation`, `scale_filter` and `blend` (`crates/ferrous-core/src/scene.rs:222-242`), and the FFI
accepts every one of them through `source_update_json` (`crates/ferrous-ffi/src/scenes.rs:188-244`).
The Properties Transform tab exposes **four** controls: X, Y, uniform Scale and Opacity
(`ui-qt/PropertiesPanel.qml:379-463`). The rest are modelled and settable, but the panel does not
show them.

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Move (X/Y) | works | `ui-qt/PropertiesPanel.qml:402-432` | Numeric rows with a scrub chip; writes are debounced 140 ms. No pointer move — see direct manipulation. |
| Scale | partial | `ui-qt/PropertiesPanel.qml:434-447`; `crates/ferrous-core/src/scene.rs:225-226`; `crates/ferrous-ffi/src/scenes.rs:194-195` | One uniform scale slider. The model and ABI have separate X/Y scale; the panel does not expose them or a link toggle. |
| Rotate | partial | `crates/ferrous-core/src/scene.rs:233-235`; `crates/ferrous-ffi/src/scenes.rs:198, 223-225` | Model has rotation and the ABI writes it; the Transform tab has no rotation row. |
| Crop per edge | partial | `crates/ferrous-core/src/scene.rs:227-229`; `crates/ferrous-ffi/src/scenes.rs:196, 234-235` | Model has `[left, top, right, bottom]` and the ABI patches it; the panel has no crop fields. |
| Opacity | works | `ui-qt/PropertiesPanel.qml:449-463` | Disabled for groups with the engine's own reason in the tooltip. |
| Bounding box + 3×3 alignment | partial | `crates/ferrous-core/src/scene.rs:740-822`; `crates/ferrous-core/src/import_obs.rs:581`; `crates/ferrous-ffi/src/scenes.rs:336`; `app/src/app/mod.rs:1349-1356` | OBS bounds and alignment are imported as `pending_layout`; the engine resolves them once the source size is known, but only the egui shell does that. The Qt item patch has no bounds/alignment field and a newly added item starts with `pending_layout: None`, so an imported layout can keep its stored data but cannot be edited or resolved here. |
| Flip | missing | `crates/ferrous-core/src/scene.rs:222-242` (no flip field) | OBS flips with negative scale. The ABI accepts a negative `scale_x/scale_y`, but no Qt control writes one and there is no flip action. |
| Reset | works | `ui-qt/PropertiesPanel.qml:530-534` | Resets X, Y, uniform scale and opacity to 0/0/1/1. It does not clear rotation or crop because those are not editable here. |
| Scale filtering | partial | `crates/ferrous-core/src/scene.rs:236-241, 251-265`; `crates/ferrous-ffi/src/scenes.rs:199, 237-238` | Six modes (Default/Point/Bilinear/Bicubic/Lanczos/Area) exist in the model and ABI; no panel control. |
| Blending | partial | `crates/ferrous-core/src/scene.rs:239-241, 302-313`; `crates/ferrous-ffi/src/scenes.rs:200, 240-241` | Seven modes exist in the model and ABI; no panel control. |
| Snapping / guides | missing | `ui-qt/PreviewPanel.qml:6-9` (preview is a texture, no canvas interaction) | There is no canvas hit-testing, so no snap targets or guide lines. |
| Direct manipulation in the preview | missing | `ui-qt/PreviewPanel.qml:6-9`; KNOWN-ISSUES KI-03 | The preview is output only. Move and scale from Properties; no drag, resize handles, rotate handle or Alt-crop. |

**2. Transform: 3 works, 6 partial, 3 missing.**

---

## 3. Filters

The Filters tab is generated from `ferrous.filters.schema/1`: the Add menu only offers kinds the
renderer/audio chain really implements (`ui-qt/FiltersPanel.qml:35-63`; `ui-qt/filtersbridge.cpp:361-391`).
Chains are edited locally and written in one update on Apply (`ui-qt/FiltersPanel.qml:540-568`).

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Filter chain (list, add, remove) | works | `ui-qt/FiltersPanel.qml:35-63, 336-459` | Video and audio chains are separate, switched by Video/Audio. A chain cap is shown and enforced. |
| Reorder filters | works | `ui-qt/FiltersPanel.qml:405-431` | Up/down buttons, not drag. There is no undo. |
| Enable/disable each filter | works | `ui-qt/FiltersPanel.qml:369-377` | On/Off per row, written with the chain. |
| Per-filter parameters | works | `ui-qt/FiltersPanel.qml:447-459`; `ui-qt/FilterParamRow.qml` | Fields are generated from the schema, including an Advanced section and inline validation. |
| Presets | works | `ui-qt/FiltersPanel.qml:64-72, 589-683` | Save as/Load/Delete plus Import…/Export… to JSON. Applies per media type. |
| Video filter selection | partial | `crates/ferrous-core/src/filters.rs:121-161` | 6 implemented kinds: Chroma Key, Color Correction, Scroll, Apply LUT, Background Removal, Plugin Filter. No sharpen, blur, image mask/blend, colour key as its own kind or OBS's other families (PARITY-MATRIX S-14). |
| Audio filter selection | partial | `crates/ferrous-core/src/filters.rs:10-49` | 7 kinds: Gain, Noise Suppression, Noise Gate, Compressor, Limiter, Plugin Filter, VST3. No 3-band EQ, expander, upward compressor or polarity invert. |
| Audio filters on a source | works | `ui-qt/FiltersPanel.qml:113-122`; `crates/ferrous-engine/src/lib.rs:6666-6667` | The selected source's `audio_filters` chain is applied to its live channel. |
| Plugin / VST3 filter picker | partial | `crates/ferrous-filters-ffi/src/table.rs:309-332, 404-432` | Both kinds can be added and their plugin id / bundle path / class id typed, but there is no picker from the plugin or VST3 scan list (KI-13, PARITY-MATRIX S-15). |

**3. Filters: 6 works, 3 partial, 0 missing.**

---

## 4. Transitions

The engine has all eight OBS kinds (`crates/ferrous-core/src/scene.rs:925-1034`) and the editor offers
them with the parameters each kind needs (`ui-qt/TransitionEditor.qml:35-54, 157-180`). A collection
default is edited in Settings; a per-scene override is edited from the scene's context menu.

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Transition kinds | works | `ui-qt/TransitionEditor.qml:35-44`; `crates/ferrous-core/src/scene.rs:925-1034`; BETA-RELEASE §1.1 "Transitions" | Cut, Fade, Fade to Color, Swipe, Slide, Stinger, Track Matte, Luma Wipe. Swipe/slide have four directions; luma has 17 built-in maps, an optional image, softness and invert. |
| Duration | works | `ui-qt/TransitionEditor.qml:302-333` | 0–5000 ms, 50 ms steps; 0 cuts immediately. Cut hides the duration row. |
| Stinger: video path and cut point | works | `ui-qt/TransitionEditor.qml:408-476`; `crates/ferrous-core/src/scene.rs:941-944` | Path with a file browser and a 0–5000 ms cut point. WebM with alpha is the recommended input. |
| Stinger: audio track / audio fade | missing | `crates/ferrous-core/src/scene.rs:941-944` | The stinger is `{ path, cut_point_ms }` only — no audio track, audio fade style or hardware-decode switch. |
| Per-scene default / override | works | `ui-qt/SceneTransitionDialog.qml:28-58`; `ui-qt/ScenesPanel.qml:148-155`; `ui-qt/SettingsDialog.qml:877-884`; `crates/ferrous-core/src/scene.rs:843-844, 1060-1062` | "Use collection default" deletes the per-scene key; the default is edited in Settings → Scene transition. |
| Preview the transition | missing | `ui-qt/TransitionEditor.qml:1-20` (editor only); `ui-qt/SceneTransitionDialog.qml:82-87` | No "Preview Transition" button and no preview surface. The next scene switch is the first time you see it. |
| Per-source show/hide transitions | partial | `crates/ferrous-core/src/scene.rs:654-658`; `crates/ferrous-ffi/src/scenes.rs:50-83` | `show_transition`/`hide_transition` exist in the core model, but the item patch has no such fields and there is no Properties UI, so they cannot be set in this shell. |

**4. Transitions: 4 works, 1 partial, 2 missing.**

---

## 5. Audio

The mixer is engine-backed: one channel per mixer channel/source, peak + RMS + hold meters, solo,
monitor, six track sends, delay, master gain and EBU R128 loudness (`ui-qt/MixerPanel.qml`;
`ui-qt/ChannelStrip.qml`). The engine applies the item's audio block only when it changes, so a
strip edit is no longer overwritten every frame (`crates/ferrous-engine/src/lib.rs:6666-6674`).

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Mixer channels | works | `ui-qt/MixerPanel.qml:146-198` | Engine snapshot; one strip per channel, 30 Hz meters focused / 10 Hz unfocused. |
| Faders | works | `ui-qt/MixerPanel.qml:267-299`; `ui-qt/ChannelStrip.qml` | Per-channel and master (post-mix), −60…+6 dB, committed on release. |
| Mute / solo | works | `ui-qt/MixerPanel.qml:186-189`; `ui-qt/ChannelStrip.qml:296-333` | Solo is global per-channel; mute still wins. |
| Meters | works | `ui-qt/MixerPanel.qml:301-346, 385-474`; `ui-qt/ChannelStrip.qml` | Stereo peak, RMS, peak-hold, plus integrated LUFS / true peak / LRA on master. Loudness is per track, not per channel (KI-11). |
| Monitor (off / monitor only / +output) | works | `ui-qt/ChannelStrip.qml:335-352` | Cycles the three OBS modes; a monitored source is kept awake off-canvas (`crates/ferrous-engine/src/lib.rs:6543-6552`). |
| Sync offset | partial | `ui-qt/ChannelStrip.qml:420-436`; `crates/ferrous-core/src/scene.rs:645-647`; `crates/ferrous-ffi/src/scenes.rs:134-139` | Right-click −/+10 ms, 0–5000, reset. No negative offset (OBS allows one), and it is in a context menu rather than an Advanced Audio table. |
| Ducking | partial | `crates/ferrous-core/src/settings.rs:679-691`; `crates/ferrous-audio/src/soundboard.rs:158-249`; `ui-qt/soundboardstore.cpp:184` | Only Soundboard ducking: a playing pad lowers chosen channels. The Soundboard audio backend is still a stub (KI-14), so this cannot be exercised in the beta, and there is no general sidechain ducking filter. |
| Audio filters on a source | works | `ui-qt/FiltersPanel.qml:113-122`; `crates/ferrous-engine/src/lib.rs:6666-6667` | Same chain editor as video, per source. |
| Filters on the desktop / mic mixer channels | missing | `crates/ferrous-config-ffi/src/schema.rs:229-230`; `ui-qt/FiltersPanel.qml:19-70` | Settings says the chains are "edited in the channel's filter window"; the Filters panel edits the selected **scene source** only. There is no mixer-channel filter window in `ui-qt`. |
| Track routing (1–6) | works | `ui-qt/ChannelStrip.qml:402-416`; `crates/ferrous-core/src/settings.rs:632-640` | Per-strip "Mix tracks" multi-check; recording tracks are a separate multiselect. |
| VST3 routing | partial | `crates/ferrous-core/src/filters.rs:40-48`; `crates/ferrous-audio/src/filters.rs:74-80, 156-159`; `ui-qt/Vst3Panel.qml:5-10`; KI-13 | The VST3 **dock** is a test bench. A VST3 **filter** in an audio chain does process audio, but it must be added by typing the bundle path and class id — no picker, no state sync with the dock, and no measured audio-continuity run. |
| Per-source audio block / balance | partial | `crates/ferrous-core/src/scene.rs:629-647`; `crates/ferrous-ffi/src/scenes.rs:44-83`; `ui-qt/ChannelStrip.qml:370-437` | The model and ABI carry volume, mute, balance, tracks, monitor and sync. Strips expose five of them; `audio_balance` has no control anywhere in `ui-qt`, and there is no OBS-style Advanced Audio Sources table. Strip edits go to the live channel, not back into the scene item. |
| Master fader and master loudness | works | `ui-qt/MixerPanel.qml:223-299, 385-474` | Post-mix gain, integrated/TP/LRA with a reset, stale readings fall to the −70 floor. |

**5. Audio: 8 works, 4 partial, 1 missing (13 rows).**

---

## 6. Outputs

Record, stream, replay and virtual camera are four cards on one dock with queued starts, real
completion states and per-card error text (`ui-qt/ControlsPanel.qml:241-367`). Encoder, video, replay
and recording settings are generated from the config schema in Settings.

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Record | works | `ui-qt/ControlsPanel.qml:241-250`; BETA-RELEASE §1.1 "Controls" | Start/stop, path, bytes, error; a device-loss recording is split and then joined when `record.join_recovered_segments` is on. |
| Stream | works | `ui-qt/ControlsPanel.qml:252-273` | Saved settings or custom server + key; the key is a password field and is never echoed back. |
| Replay buffer | works | `ui-qt/ControlsPanel.qml:344-357` | Start/stop plus a queued Save; the last save path is shown. `replay.vertical_too` can also write a vertical clip. |
| Virtual camera | works | `ui-qt/ControlsPanel.qml:359-367`; BETA-RELEASE §1.1 "Virtual camera and OBS plugin host" | Start/stop and status. Registration is the installer's job (`ferrous_vcam.dll` via `regsvr32`); the shell has no install/uninstall action (KI-29). |
| Multi-destination | partial | `crates/ferrous-config-ffi/src/schema.rs:582-589`; `crates/ferrous-ffi/src/outputs.rs:486`; `ui-qt/ControlsPanel.qml:265-270` | The saved-destinations list in Settings is real and the engine starts each one. The stream card has no per-destination add/remove/start/stop/status; custom credentials only set `main` (PARITY-MATRIX O-02). |
| Encoder selection (NVENC / FFmpeg) | partial | `crates/ferrous-config-ffi/src/schema.rs:296-303`; `ui-qt/SettingsField.qml:452-475`; `ui-qt/SetupDialog.qml:25` | The field is an editable text combo, not a populated picker; Setup's auto-tune can pick and apply a tested encoder. Type the exact FFmpeg name otherwise (KI-23). |
| Bitrate / rate control | works | `crates/ferrous-config-ffi/src/schema.rs:304-320` | CBR/VBR/quality/CQP, 500–150000 kbps, CRF/CQ 0–63, with fields shown per mode. |
| Resolution | works | `crates/ferrous-config-ffi/src/schema.rs:689-713` | Separate canvas (base) and output (scaled) width/height, 0 = canvas for destinations. |
| FPS | works | `crates/ferrous-config-ffi/src/schema.rs:713-722` | Enum of integer frame rates. |
| Keyframe interval | works | `crates/ferrous-config-ffi/src/schema.rs:325-328` | 1–10 s, in the advanced section, per encoder role. |
| Recording format / audio codec / multi-track | works | `crates/ferrous-config-ffi/src/schema.rs:601-640` | MKV/MP4/fragmented MP4/MOV/TS/FLV; AAC/Opus/FLAC/PCM; 1–6 audio tracks. |
| Stream service catalog and key validation | missing | `crates/ferrous-config-ffi/src/schema.rs:553-556`; KNOWN-ISSUES KI-16 | The Service field is a six-entry list that only fills a server name. No key-shape validation, no bitrate ladder, no Kick preset; the stream-services crate is not staged. |

**6. Outputs: 9 works, 2 partial, 1 missing.**

---

## 7. Scenes and layout

Scenes are the engine's collection; the dock adds, removes, renames, reorders and switches them
(`ui-qt/ScenesPanel.qml:92-120, 225-275`). The workspace is 16 KDDW docks with a saved layout, three
themes and View → dock reopening (`ui-qt/Main.qml:1138-1161`).

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| Scene list (add/remove/rename/reorder/switch) | works | `ui-qt/ScenesPanel.qml:92-120, 225-275`; BETA-RELEASE §1.1 | Deleting keeps at least one scene; reorder is a drag and the live scene is preserved. |
| Duplicate scene | works | `ui-qt/ScenesPanel.qml` (context menu **Duplicate scene**, `duplicateSceneAt`); `crates/ferrous-core/src/scene.rs` (`duplicate_scene_as`); `ferrous_engine_scene_duplicate_json` in `ferrous.h` | The copy lands directly after the original and becomes the program scene, named `"<name> copy"` (then `" copy 2"`, `" copy 3"`, …). Items, transforms, crop, filters, visibility, audio block, colour, item transitions, vertical placements and group membership copy with fresh ids; live captures become muted clones so nothing is opened twice. No hotkeys copy: hotkeys are global Settings entries keyed by scene/source name. |
| Scene groups | works | `ui-qt/SourcesPanel.qml:240-269, 285-307`; `crates/ferrous-core/src/groups.rs:1-30`; `docs/SCENE-GROUPS-QT-STATUS.md` | Real groups in this tree (schema v2), with nested groups, collapse, visibility/lock propagation and group audio multiplying into members. v1 limits: position + uniform scale only, no group filters/rotation/opacity/blend. BETA-RELEASE §1.2 line 60 is stale. |
| Save scenes/settings across restarts | works | BETA-RELEASE §1.1 "Persistence"; `ui-qt/profilestore.cpp:433`; `ui-qt/enginebridge.cpp:449-466, 731-733` | Qt-owned atomic store under `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` with `.bak`/`.bad`; migration adopts the classic files once. BETA-RELEASE §6 and KI-07 still say nothing is saved — stale. |
| Dock layout persistence | works | BETA-RELEASE §1.1 "Docks and themes"; `ui-qt/Main.qml:1159-1161, 1701` | Save/Restore/Reset from the toolbar and restore on startup. KDDW limits: no tab reordering, no side bars, floating windows have their own scene graph (KI-20). |
| Projector windows | partial | `ui-qt/MultiviewPanel.qml:693-910` (config), `:159-161` (no renderer) | The panel edits projector targets (id, display, fullscreen, scene, x/y/w/h) and validates them, but no projector window is opened. |
| Multiview output | missing | `ui-qt/MultiviewPanel.qml:159-161`; KNOWN-ISSUES KI-01 | Configuration and a schematic preview only; the P1-6 renderer does not exist. |
| Studio Mode (preview/program pair) | missing | BETA-RELEASE §1.2 "Studio mode"; `docs/REMOTE-PROTOCOL.md` §2.4 | Engine state and remote fields landed, but `available:false` until a preview ring exists; the three remote studio requests still return 506. |
| Vertical canvas preview | partial | `ui-qt/VerticalPanel.qml:12-15, 164-171`; KNOWN-ISSUES KI-02 | Placements are real and stored; the dock draws boxes and safe-area bands, and the program preview shows the main canvas only. Not an OBS feature, but a layout gap a TikTok streamer hits immediately. |

**7. Scenes and layout: 5 works, 2 partial, 2 missing.**

---

## 8. Interop

| OBS feature | Ferrous status | Evidence | Note |
|---|---|---|---|
| OBS scene collection import | partial | `ui-qt/ObsImportDialog.qml:6-13, 25-27, 497-510`; `crates/ferrous-core/src/import_obs.rs:1-6, 42-223`; KNOWN-ISSUES KI-10 | Detect, preview, review mapped/unsupported rows, then replace the live collection. Sources, positions, scale, crop, visibility, locks, filters, audio block and the default transition map. Limits: one collection per pass; OBS groups become nested scenes rather than Ferrous groups (`import_obs.rs:585-587`); unsupported sources become OBS Plugin Sources and need OBS + the plugin. |
| OBS profile import | partial | `ui-qt/ObsImportDialog.qml:10-13, 430-440`; KNOWN-ISSUES KI-10 | A separate labelled action merges the profile onto current Settings (bitrate/service), never reads the OBS stream key. No encoder choice. |
| Global hotkeys | partial | `crates/ferrous-core/src/settings.rs:464-527`; `ui-qt/hotkeysbridge.cpp:1670-1677`; KNOWN-ISSUES KI-22 | Record, stream, replay, save replay, switch scene, show/hide source, stop all sounds, and Soundboard pads. Limits: `RegisterHotKey` has no key-up (hold pads are one-shot); `toggle_mute` and `transition` report "not run"; there is no vcam action. |
| obs-websocket remote control | partial | BETA-RELEASE §1.1 "Remote control"; `docs/REMOTE-PROTOCOL.md` §2, §6; KNOWN-ISSUES KI-17/KI-18 | 36 request types, auth, events and batch; settings card for enable/port/password/LAN. Limits: plain `ws://` only (no `wss://` UI), no Studio Mode, many families (filters, transforms, media, scene-item order, per-source audio, vcam, hotkeys) return 204, and several answers are constants. |
| TikTok LIVE | works | `ui-qt/TikTokDock.qml:5-10, 485`; BETA-RELEASE §6 (TikTok LIVE listed) | Streamlabs sign-in, title/category/mature settings, Go Live/Cancel/End Live; the shell never touches the RTMP key. The chat dock is a read-only feed (PARITY-MATRIX P-11), so chat rules/commands are absent. |

**8. Interop: 1 works, 4 partial, 0 missing.**

---

## Out of scope by decision

Not parity gaps to schedule inside this beta; recorded so the tables above do not chase them.

| What stays out | Why | Where it is decided |
|---|---|---|
| HDR and 10-bit | Preview is BGRA8, an `RGBA16F` request is refused, every output is SDR 8-bit. Needs a product spec first. | BETA-RELEASE §1.2 (HDR / 10-bit); KNOWN-ISSUES KI-04; GPU-BUDGET P2-3 |
| Multiview/projector renderer, a second vertical preview ring, and the transition GPU mix pass | GPU-BUDGET is binding: no new pass, texture or copy without a measured product decision. Post-beta even where the config exists. | `docs/GPU-BUDGET.md:7`; BETA-RELEASE §1.2 (multiview output, transitions GPU mix); PARITY-MATRIX §10 |
| OBS-style game injection/hooking | Game Capture uses Windows Graphics Capture and never injects into the game, so anti-cheat is unaffected. A true injected hook was deliberately not built. | `docs/archive/PROGRESS.md:1404` |
| Arbitrary extra canvases (more than main + one vertical) | The settings model has exactly one optional vertical canvas (`video.vertical`); no design or control exists for further canvases. | `crates/ferrous-core/src/settings.rs:167-169`; `crates/ferrous-config-ffi/src/schema.rs:723` |

---

## What a beta tester should not expect

1. **Dragging anything in the preview.** The canvas is output only: no move, resize, rotate or crop
   handles. Set X, Y, Scale and Opacity in Properties.
2. **The rest of OBS's transform box.** Rotation, per-edge crop, separate X/Y scale, flip, bounding
   box, 3×3 alignment, scale filtering and blend modes have no control here. Several are stored by
   the engine, so an imported project can carry them — you just cannot edit them.
3. **Duplicate or copy/paste.** There is no Duplicate Scene, no Duplicate Source and no Copy/Paste
   Filters. Filter presets are the only way to move a chain to another source.
4. **OBS's full filter set, or a mic filter chain.** You get six video kinds and seven audio kinds;
   there is no sharpen, blur, mask/blend, 3-band EQ or expander. Desktop and mic mixer channels have
   no filter window at all — only sources do.
5. **Transition preview, or a stinger with audio.** The transition editor writes kind, duration and
   (for a stinger) a video path + cut point. There is no Preview button, no stinger audio track and
   no audio fade.
6. **Studio Mode, multiview output or a projector window.** Preview/program is absent, and the
   Multiview dock edits configuration and draws a schematic — it does not render tiles or open a
   second screen.
7. **A picked encoder or a checked stream key.** The encoder is a typed name unless Setup's auto-tune
   chooses one; there is no service key validation or bitrate ladder. The virtual camera is
   registered by the installer, not from the shell.
8. **Full hotkey and remote behaviour.** Global hold is one-shot because `RegisterHotKey` has no
   key-up; the mute and studio-transition hotkey actions report "not run". Remote control is plain
   `ws://`, has no Studio Mode, and many OBS request families answer 204 or a constant.
9. **A lossless OBS import.** One collection per pass; OBS groups arrive as nested scenes, and
   unsupported sources become OBS Plugin Sources that need OBS Studio 30–32 plus the plugin.
10. **A live vertical canvas.** The vertical dock is a schematic placement editor; the preview shows
    the main canvas, so check a 9:16 output instead.

---

## Counts

| Area | Rows | works | partial | missing |
|---|---:|---:|---:|---:|
| 1. Sources | 10 | 8 | 0 | 2 |
| 2. Transform | 12 | 3 | 6 | 3 |
| 3. Filters | 9 | 6 | 3 | 0 |
| 4. Transitions | 7 | 4 | 1 | 2 |
| 5. Audio | 13 | 8 | 4 | 1 |
| 6. Outputs | 12 | 9 | 2 | 1 |
| 7. Scenes and layout | 9 | 4 | 2 | 3 |
| 8. Interop | 5 | 1 | 4 | 0 |
| **Total** | **77** | **43** | **22** | **12** |

Arithmetic: rows 10 + 12 + 9 + 7 + 13 + 12 + 9 + 5 = **77**. Works 8 + 3 + 6 + 4 + 8 + 9 + 4 + 1 =
**43**. Partial 0 + 6 + 3 + 1 + 4 + 2 + 2 + 4 = **22**. Missing 2 + 3 + 0 + 2 + 1 + 1 + 3 + 0 = **12**.
