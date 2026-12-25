# Ferrous Studio documentation

The repository [README](../README.md) covers what Ferrous Studio is and how to install or build it. The documents here go deeper.

| Document | What it covers |
|---|---|
| [GUIDE.md](GUIDE.md) | The practical user guide: first run, sources, audio, recording, streaming, the vertical canvas, Ferrous Link, Soundboard/TikTok docks and troubleshooting. |
| [FEATURES.md](FEATURES.md) | Everything the app includes, by area. |
| [PLUGINS.md](PLUGINS.md) | The native C-ABI plugin format: sources, filters, the host and the example plugin. |
| [OBS_PLUGIN_BRIDGE.md](OBS_PLUGIN_BRIDGE.md) | Running OBS plugin sources through the real `libobs`, and what is and isn't supported yet. |
| [OBS-PLUGIN-HOST.md](OBS-PLUGIN-HOST.md) | The Rust side of the OBS plugin host: the `obs_plugin` source model, live settings, restart/status rules, the out-of-process host protocol and its CPU-copy frame path. |
| [LINK_THREAT_MODEL.md](LINK_THREAT_MODEL.md) | What Ferrous Link protects, the attacks considered, the remaining weaknesses and the tests that verify the fixes. |
| [LINK_PROTOCOL_V4.md](LINK_PROTOCOL_V4.md) | Protocol v4: the SPAKE2 PIN handshake, its wire flow and migration. |
| [RELEASING.md](RELEASING.md) | Cutting a release: versioning, the tag workflow, checksums, provenance and the winget package. |
| [RELEASE-MECHANICS.md](RELEASE-MECHANICS.md) | The mechanics behind the release: the GPL-3.0 source offer and what must be published, what may not be redistributed (WebView2, VST3, fonts/icons, FFmpeg, the Streamlabs client), the owner-gated upload set and order, and the egui-retirement preconditions. |
| [PRODUCT-DECISIONS.md](PRODUCT-DECISIONS.md) | The decisions of record (#1-12: signing, publishing, version, TikTok, services, GPU tiers, installer defaults, updates, telemetry, minimum target, two-machine Link, stream proof) with the rationale, what each changes, and the evidence that would reopen it. |
| [SUPPORTED-CONFIGURATIONS.md](SUPPORTED-CONFIGURATIONS.md) | The minimum/recommended OS and hardware matrix, and what is tested, claimed or untested on the single machine that has run this build. |
| [UPDATE-CHANNEL.md](UPDATE-CHANNEL.md) | The read-only GitHub release check as shipped, the planned signed (Ed25519) manifest, the trust model, and the rule that auto-download waits for it. |
| [SIGNING.md](SIGNING.md) | Self-signed Authenticode: key custody, the sign/verify order, what it proves to a tester and the one-path swap to a CA certificate. |
| [GPU-BUDGET.md](GPU-BUDGET.md) | The binding rule for all pipeline, startup and UI work: no change may raise app GPU usage; includes the task classification and the before/after measurement protocol. |
| [PLUGIN-ISOLATION.md](PLUGIN-ISOLATION.md) | Plugin-host crash recovery and D3D device-loss recovery: milestones, watchdogs, tests and blockers. |
| [VALIDATION.md](VALIDATION.md) | Repeatable release validation: the 30-minute A/V soak and the WGC-vs-DXGI four-state capture matrix, with thresholds. |
| [PIPELINE-BUDGET.md](PIPELINE-BUDGET.md) | The pipeline regression gate: `render_bench` scenes, counters, tolerances and baseline updates. |

## Archive

[archive/](archive/README.md) holds older plans, audits, measurements and work reports. They describe the
app as it was when each was written, and some of their conclusions have since been proven wrong. Check
the code before relying on one.
