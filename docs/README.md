# Ferrous Studio documentation

The repository [README](../README.md) covers what Ferrous Studio is, what it includes and how to
install or build it. The documents here go deeper.

| Document | What it covers |
|---|---|
| [GUIDE.md](GUIDE.md) | The practical user guide: first run, sources, audio, recording, streaming, the vertical canvas and two-PC Ferrous Link. |
| [ARCHITECTURE.md](ARCHITECTURE.md) | How the crates fit together: threads, data flow and where a new source, filter or output belongs. |
| [PERFORMANCE.md](PERFORMANCE.md) | The frame budget, measured costs, fixed hotspots and how to profile the app. |
| [LINK_THREAT_MODEL.md](LINK_THREAT_MODEL.md) | What Ferrous Link protects, the attacks considered, the remaining weaknesses and the tests that verify the fixes. |
| [LINK_PROTOCOL_V4.md](LINK_PROTOCOL_V4.md) | Protocol v4: the SPAKE2 PIN handshake, its wire flow and migration. |
| [PLUGINS.md](PLUGINS.md) | The native C-ABI plugin format: sources, filters, the host and the example plugin. |
| [OBS_PLUGIN_BRIDGE.md](OBS_PLUGIN_BRIDGE.md) | Running OBS plugin sources through the real `libobs`, and what is and isn't supported yet. |
| [HARDWARE.md](HARDWARE.md) | The validation matrix for GPU, camera, OBS and encoder paths, and what has been run on real hardware. |
| [BENCHMARKS.md](BENCHMARKS.md) | The repeatable procedure for measuring Ferrous Studio against OBS on one machine. |
| [RELEASING.md](RELEASING.md) | Cutting a release: versioning, the tag workflow, checksums, provenance and the winget package. |
| [FFMPEG_SOURCE.md](FFMPEG_SOURCE.md) | The pinned FFmpeg build that ships with each release, and its exact source. |
| [PROGRESS.md](PROGRESS.md) | The detailed work log: what was built, how it was verified and what was deferred. |
| [RELEASE_NOTES.md](RELEASE_NOTES.md) | The notes for the latest release, and the starting point for the next one. |
| [PRIVACY.md](../PRIVACY.md) | The few network connections the application makes, and where your files live. |

Also: [CONTRIBUTING.md](../CONTRIBUTING.md), [SECURITY.md](../SECURITY.md) and [LICENSE](../LICENSE).
