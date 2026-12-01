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

## Performance and internals

| Document | What it covers |
|---|---|
| [PERFORMANCE.md](PERFORMANCE.md) | Reading the Performance Monitor and the frame-time budget. |
| [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md) | The measured idle/active GPU, VRAM and CPU audit, with every finding by subsystem. |
| [GPU-CONTROL-PLAN.md](GPU-CONTROL-PLAN.md) | The reconciled GPU budget, ranked actions and what has landed. |
| [OBS-WINS.md](OBS-WINS.md) | Before/after measurements for the OBS-inspired renderer changes. |
| [OBS-RENDERING.md](OBS-RENDERING.md) | How OBS renders a frame, and why its GPU cost is low. |
| [STREAM-PATH.md](STREAM-PATH.md) | The stream/encode path, NVENC settings matrix and zero-copy gaps. |
| [ENCODER-SHARING.md](ENCODER-SHARING.md) | Sharing one encoder across stream, record, replay and Link. |
| [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) | The texture-first frame design and staged migration. |
