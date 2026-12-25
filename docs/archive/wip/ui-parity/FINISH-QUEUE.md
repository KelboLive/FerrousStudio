# Finish queue — post-beta feature lanes

Owner directive (2026-12-07): finish the whole UI and the post-beta features. The main session owns
the build, full `--verify`, captures and commits. Subagents edit only their lane's files and never
build, run `ferrous_qt`, or commit; the main session integrates and gates each batch.

## Lane status (2026-12-07)

| Lane | State |
|---|---|
| L1 Studio Mode | implemented + smoke/capture verified (`studio-mode-1440x725.png`); final gate PASS |
| L2 Audio master monitor + limiter | implemented; 52 audio tests, FFI tests, header check pass; mix tick 20.6 µs (0.2 %) |
| L3 Stats ENCODE | implemented; output/NVENC tests pass; ENCODE row shows `—` when idle |
| L4 Dock polish | implemented; static qml harness + lane measurements; final gate PASS |
| L5 OBS plugin UI | implemented; existing import/picker/form smoke cases pass |
| L6 Transition GPU mix | implemented; 5 engine + 1 FFI + 1 GPU test pass; counters pinned (3.00 passes / 1.00 read-back); budget PASS, static scenes unchanged |
| L7 Projector output | implemented; 166/167 assertions pass; per-scene and true N-consumer limits documented |
| L8 A11y/DPI on the above | done; chip focus ring + AA ink added in the shared kit; TikTok/Home/End and OBS tree-list runtime fixes follow |
| L9 Package + soak | done; package payload/launch passed; Qt A/V soak 7353/7353 frames, A/V 0.081 s, no PTS gaps, GPU mean 3.1 %; Link soak p95 30 ms, 0 drops (2 min) |
| L10 Canvas direct editing (16:9 + 9:16) | implemented; smoke 438-447 (program resize read-back, vertical staged move); captures `canvas-edit-program/vertical.png` |
| L11 Soundboard playback | implemented; engine FFI + store + panel; 39+5 FFI tests; header regenerated |
| L12 Concurrent projector consumers | implemented; two-window smoke: distinct consumer indexes, `consumers=3/3`, close one leaves the other live |
| L13 Update check (GitHub) | implemented in Qt's About dialog; user-initiated only, no startup request; signed manifest path still needs a published URL/key |
| L14 Source projector | implemented; engine watch/source-view FFI + one window; smoke 446-447 live 1280x720, watch cleared on close |
| L15 Pipeline audits (encode/render, preview, Link) | read-only audits running; candidates go to docs/wip/perf/ before any change |
| Settings staged diff | committed `b8a7a88` |
| Snapshot / vertical PVW | implemented; snapshots land in Pictures/Ferrous Studio |

The 9:16 PVW wedge deliberately holds no ring lease: the live vertical picture is the Vertical dock /
vertical canvas, and the live 16:9 preview is Studio Mode. A second consumer on the single vertical
controller crashed on the floating Vertical panel and stalled the shared preview after a GPU epoch;
the Vertical panel's texture is hidden while the dock floats. Final gate: **677 ticks / 0 failures /
850.4 s**, a11y 140 stops / 0 unnamed, 0 contrast failures, `pipeline-budget` PASS.

Known post-lane gaps (stated, not hidden): per-scene projector targets need engine work; TikTok's
numeric sign-in code is an ABI/crate capability, the UI uses the OAuth hand-off; filters A/B has no
before/after frames in the bridge; the transition's runtime stinger alpha and the four-state
`gpu-probe` series for Studio on / transition frames / projector open remain release evidence (the
counter arithmetic and `pipeline-budget` are done); the soundboard needs a real audio-device run
(audible strip, ducking, formats) before release.

## Done in the current (ungated at time of writing) batch

- 9:16 PVW wedge bound to the engine's vertical ring (live when a vertical output/canvas publishes;
  "No vertical output" otherwise), with the vertical target requested while the wedge is visible.
- Snapshot chip: `previewArea.grabToImage` → PNG in `Pictures/Ferrous Studio` via
  `EngineBridge::snapshotPath()`, toast on completion. Click-time readback only.
- Settings 1180 three-column frame: 210 rail, header search, 250 staged-changes rail using
  `ConfigBridge::changes` / `revertPath` over the existing `m_baseDocument`; footer change count.
- View menu keyboard model (Up/Down/Home/End, Enter, Right/Left disclosures).

## Lanes

### L1 — Studio Mode (16:9 preview), owner: studio agent

Files: new `ui-qt/studiobridge.h/.cpp`, `ui-qt/enginebridge.h/.cpp`, `ui-qt/main.cpp`,
`ui-qt/Main.qml`, `ui-qt/PreviewPanel.qml`, `ui-qt/CMakeLists.txt`, `docs` for the decision.

Engine already exports: `ferrous_studio_state_json`, `ferrous_studio_set_enabled`,
`ferrous_scene_set_preview`, `ferrous_studio_trigger`; preview ring target `"preview"` via
`ferrous_preview_shared_enable_target/acquire_target`. Do not change Rust.

Deliver: a user-selectable Studio Mode (off by default), 16:9 preview pane/picture, preview scene
selector, Fade → `ferrous_studio_trigger`, availability/disabled states, 500 ms state polling,
a11y names. Keep the 9:16 vertical wedge as the vertical PVW; document the placement decision.

### L2 — Audio master monitor + limiter, owner: audio agent

Files: `crates/ferrous-audio/src/lib.rs`, `crates/ferrous-ffi/src/audio.rs`,
`crates/ferrous-ffi/include/ferrous.h`, `ui-qt/mixerbridge.h/.cpp`, `ui-qt/MixerPanel.qml`,
`ui-qt/ChannelStrip.qml`.

Deliver: a master monitor mode (post-mix master, not a channel), `master_monitor` in state JSON and
FFI; a brickwall peak limiter with threshold (default -0.8 dB), gain-reduction readout and FFI/state
fields; unit tests for mute/monitor/limiter interaction; the master ◉ key and LIMITER row in the
mixer. No clicks/overshoot; document CPU cost. Do not touch other crates.

### L3 — Stats ENCODE counter, owner: encode agent

Files: `crates/ferrous-output/src/*`, `crates/ferrous-nvenc/src/*` (only if needed),
`crates/ferrous-engine/src/lib.rs` stats assembly, `ui-qt/statsbridge.cpp`, `ui-qt/StatsPanel.qml`.

Deliver: an encode-time measurement (EMA) threaded from the output/encoder submission into
`ferrous_engine_stats_json` as `encode_ms`, parsed by `statsbridge`, and the ENCODE row visible in
the 186 px Stats cluster. No fake values when no output runs. Do not edit `ferrous-ffi/src/lib.rs`
unless an export is unavoidable.

### L4 — Dock polish (filters, multiview, link, performance, TikTok), owner: ui-polish agent

Files: `ui-qt/FiltersPanel.qml`, `FiltersDialog.qml`, `FilterParamRow.qml`,
`ui-qt/MultiviewPanel.qml`, `ui-qt/LinkPanel.qml`, `ui-qt/PerformancePanel.qml`,
`ui-qt/TikTokDock.qml`, `ui-qt/TikTokChatDock.qml`, `ui-qt/SoundboardPanel.qml`.

Deliver: the mockup's filter chain/parameter row (62/rail/52), multiview one-row chrome + 2x2/3x2/
3x3/1+5 presets and 27 px tile list, link row pitch/sparkline/footer, performance counter targets
and chart gridlines/callout, TikTok footnote scroll and "gifts only" chat filter. Do not touch shared
kit files.

### Later lanes (main session / next agents)

- Projector output (native child windows, `ferrous-multiview` + FFI + QML) — post-beta.
- Transitions GPU mix pass (engine render + ABI) — post-beta.
- OBS plugin UI, accessibility/DPI remainder, packaging/soak.
- Theme captures and docs after the feature lanes land.
