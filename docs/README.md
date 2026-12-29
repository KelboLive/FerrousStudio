# Documentation

**Using Ferrous Studio**

| Page | What it covers |
|---|---|
| [User guide](GUIDE.md) | Your first recording, sources, sound, streaming, vertical video, two PCs, and fixing problems |
| [Features](FEATURES.md) | Everything the app includes |
| [Known issues](KNOWN-ISSUES.md) | What doesn't work yet, or hasn't been proven |
| [Tested hardware](HARDWARE.md) | Which graphics cards and Windows versions have really been tried |
| [Remote control](REMOTE.md) | Stream Deck, Touch Portal, Streamer.bot and TikFinity |
| [Privacy](../PRIVACY.md) | What the app connects to |

**Building and changing it**

| Page | What it covers |
|---|---|
| [Contributing](../CONTRIBUTING.md) | Setting up, the checks to run, and what we look for |
| [Architecture](ARCHITECTURE.md) | How the app is put together, and where things are |
| [Plugins](PLUGINS.md) | Writing your own sources and filters |
| [Fast builds](BUILD-DISCIPLINE.md) | Which command to use when |
| [Measuring against OBS](BENCHMARKS.md) | A fair way to compare speed and picture quality |
| [Accessibility](A11Y.md) | Names, focus order and contrast |

**How particular parts work**

| Page | What it covers |
|---|---|
| [Ferrous Link security](LINK_THREAT_MODEL.md) and [protocol](LINK_PROTOCOL_V4.md) | What a PIN protects, and how two PCs connect |
| [OBS plugins](OBS_PLUGIN_BRIDGE.md) and [the plugin helper](OBS-PLUGIN-HOST.md) | Running OBS plugin sources with your OBS |
| [Plugin crashes](PLUGIN-ISOLATION.md) and [graphics card resets](DEVICE-OWNERSHIP.md) | How the app recovers |
| [Default settings](SETTINGS-DEFAULTS.md) | What a new user gets, and why |
| [What this PC can do](HARDWARE-CAPABILITY.md) | How the app decides what to offer |
| [Graphics card budget](GPU-BUDGET.md) and [render checks](PIPELINE-BUDGET.md) | Keeping it light |
| [Two-PC tests](LINK-PAIR.md), [long-run tests](VALIDATION.md) and [the evidence script](EVIDENCE.md) | Testing on real hardware |

**Releases**

| Page | What it covers |
|---|---|
| [Making a release](RELEASING.md) | The steps, start to finish |
| [Release notes](RELEASE_NOTES.md) | For the version being released |
| [Update check](UPDATE-CHANNEL.md) | How the app learns about a new version |
| [Local packages](PACKAGING.md) and [signing](SIGNING.md) | Building the zip on your own PC, and signing it |
| [FFmpeg](FFMPEG_SOURCE.md) | The exact build that is included, and its source |

**Planned work**

| Page | What it covers |
|---|---|
| [Feature briefs](FEATURE-BRIEFS/) | Features the owner has decided on; some are built (experimental, off by default) and some are planned. Each records the decisions and what building it must respect |

[archive/](archive/README.md) holds old plans, audits and measurements. They describe the app as it was when they were
written, so check the code before relying on one.
