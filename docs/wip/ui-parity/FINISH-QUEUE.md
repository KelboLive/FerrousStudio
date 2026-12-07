# Finish queue — post-beta feature lanes

Owner directive (2026-12-07): finish the whole UI and the post-beta features. The main session owns
the build, full `--verify`, captures and commits. Subagents edit only their lane's files and never
build, run `ferrous_qt`, or commit; the main session integrates and gates each batch.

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
