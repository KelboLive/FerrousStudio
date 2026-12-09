# Ferrous Studio documentation

The repository [README](../README.md) covers what Ferrous Studio is, what it includes and how to
install or build it. The documents here go deeper.

| Document | What it covers |
|---|---|
| [GUIDE.md](GUIDE.md) | The practical user guide: first run, sources, audio, recording, streaming, the vertical canvas, Ferrous Link, Soundboard/TikTok docks and troubleshooting. |
| [PLUGINS.md](PLUGINS.md) | The native C-ABI plugin format: sources, filters, the host and the example plugin. |
| [OBS_PLUGIN_BRIDGE.md](OBS_PLUGIN_BRIDGE.md) | Running OBS plugin sources through the real `libobs`, and what is and isn't supported yet. |
| [OBS-PLUGIN-HOST.md](OBS-PLUGIN-HOST.md) | The Rust side of the OBS plugin host: the `obs_plugin` source model, live settings, restart/status rules, the out-of-process host protocol and its CPU-copy frame path. |
| [LINK_THREAT_MODEL.md](LINK_THREAT_MODEL.md) | What Ferrous Link protects, the attacks considered, the remaining weaknesses and the tests that verify the fixes. |
| [LINK_PROTOCOL_V4.md](LINK_PROTOCOL_V4.md) | Protocol v4: the SPAKE2 PIN handshake, its wire flow and migration. |
| [RELEASING.md](RELEASING.md) | Cutting a release: versioning, the tag workflow, checksums, provenance and the winget package. |
| [BETA-SCOPE.md](BETA-SCOPE.md) | The reconciled beta scope: every owner scope item, post-beta feature and evidence-only item with its state, evidence file and what is still owed, plus the definition of done and the owner decisions the scope still needs. |
| [RELEASE-MECHANICS.md](RELEASE-MECHANICS.md) | The mechanics behind the release: the GPL-3.0 source offer and what must be published, what may not be redistributed (WebView2, VST3, fonts/icons, FFmpeg, the Streamlabs client), the owner-gated upload set and order, and the egui-retirement preconditions. |
| [RELEASE-NOTES-1.2.0-beta.1.md](RELEASE-NOTES-1.2.0-beta.1.md) | The release note draft for the first beta: what it is, what you can do, what is new since 1.1.6, the known limitations, install/verify and how to report a problem. |
| [PRODUCT-DECISIONS.md](PRODUCT-DECISIONS.md) | The decisions of record (#1-12: signing, publishing, version, TikTok, services, GPU tiers, installer defaults, updates, telemetry, minimum target, two-machine Link, stream proof) with the rationale, what each changes, and the evidence that would reopen it. |
| [SUPPORTED-CONFIGURATIONS.md](SUPPORTED-CONFIGURATIONS.md) | The minimum/recommended OS and hardware matrix, and what is tested, claimed or untested on the single machine that has run this build. |
| [UPDATE-CHANNEL.md](UPDATE-CHANNEL.md) | The read-only GitHub release check as shipped, the planned signed (Ed25519) manifest, the trust model, and the rule that auto-download waits for it. |
| [SIGNING.md](SIGNING.md) | Self-signed Authenticode: key custody, the sign/verify order, what it proves to a tester and the one-path swap to a CA certificate. |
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
| [GPU-BUDGET.md](GPU-BUDGET.md) | The binding rule for all pipeline, startup and UI work: no change may raise app GPU usage; includes the task classification and the before/after measurement protocol. |
| [REBUILD-PROGRESS.md](REBUILD-PROGRESS.md) | One-page handoff: what the pipeline rebuild has landed, what is in flight, the next queue and pending decisions. |
| [PLUGIN-ISOLATION.md](PLUGIN-ISOLATION.md) | Plugin-host crash recovery and D3D device-loss recovery: milestones, watchdogs, tests and blockers. |
| [VALIDATION.md](VALIDATION.md) | Repeatable release validation: the 30-minute A/V soak and the WGC-vs-DXGI four-state capture matrix, with thresholds. |
| [PIPELINE-BUDGET.md](PIPELINE-BUDGET.md) | The pipeline regression gate: `render_bench` scenes, counters, tolerances and baseline updates. |
