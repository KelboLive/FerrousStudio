# Ferrous Studio documentation

The repository [README](../README.md) covers what Ferrous Studio is, what it includes and how to
install or build it. The documents here go deeper.

| Document | What it covers |
|---|---|
| [GUIDE.md](GUIDE.md) | The practical user guide: first run, sources, audio, recording, streaming, the vertical canvas, Ferrous Link, Soundboard/TikTok docks and troubleshooting. |
| [PLUGINS.md](PLUGINS.md) | The native C-ABI plugin format: sources, filters, the host and the example plugin. |
| [OBS_PLUGIN_BRIDGE.md](OBS_PLUGIN_BRIDGE.md) | Running OBS plugin sources through the real `libobs`, and what is and isn't supported yet. |
| [LINK_THREAT_MODEL.md](LINK_THREAT_MODEL.md) | What Ferrous Link protects, the attacks considered, the remaining weaknesses and the tests that verify the fixes. |
| [LINK_PROTOCOL_V4.md](LINK_PROTOCOL_V4.md) | Protocol v4: the SPAKE2 PIN handshake, its wire flow and migration. |
| [RELEASING.md](RELEASING.md) | Cutting a release: versioning, the tag workflow, checksums, provenance and the winget package. |
| [PROGRESS.md](PROGRESS.md) | The detailed work log: what was built, how it was verified and what was deferred. |
| [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md) | Measured before/after costs and the open performance items, by area. |
| [PIPELINE-REBUILD-BRIEF.md](PIPELINE-REBUILD-BRIEF.md) | What an OBS pipeline audit found, how it maps to Ferrous, and the rebuild backlog with acceptance criteria. |
| [BEYOND-OBS.md](BEYOND-OBS.md) | Designs that go further than OBS: shared encoder fabric, damage compositing, held-frame capture, filter fusion, GPU media, plugin isolation and more. |
