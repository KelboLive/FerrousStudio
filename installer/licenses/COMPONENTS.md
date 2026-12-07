# Bundled components and their licences

This index is installed beside the shell as `licenses/COMPONENTS.md`. It names
every third-party component in the Ferrous Studio Qt payload, the licence it is
conveyed under and the file that carries the licence text. The payload's
`installer/payload.manifest.json` declares the same mapping; `tools/check-payload.ps1`
fails the package when a component is present without its licence file.

| Component | In the payload as | Licence | Licence text in the payload |
|---|---|---|---|
| Ferrous Studio (Qt shell and FFI DLLs) | `ferrous_qt.exe`, `ferrous_*_ffi.dll`, `ferrous_vcam.dll`, `ferrous-obs-host.exe` | GPL-3.0-or-later | `LICENSE` |
| Ferrous Studio corresponding source | source offer | GPLv3 §6 | `licenses/Ferrous-SOURCE.md` |
| Qt 6 (dynamic, app-local) | `Qt6*.dll`, `platforms/`, `qml/` | LGPL-3.0-only (GPL-3.0-only where Qt offers only GPL) | `licenses/Qt-LGPL-3.0.txt`, `licenses/Qt-GPL-3.0.txt` |
| Qt 6 corresponding source | source offer | LGPLv3 §4 / GPLv3 §6 | `licenses/Qt-SOURCE.md` |
| KDDockWidgets | `kddockwidgets-qt62.dll`, `com/kdab/dockwidgets/` | GPL-2.0-only OR GPL-3.0-only (recipient's choice; no "or later"; this build uses v3) | `licenses/KDDockWidgets-LICENSE.txt` and `licenses/KDDockWidgets-LICENSES/GPL-2.0-only.txt`, `.../GPL-3.0-only.txt` |
| Loukious/StreamLabsTikTokStreamKeyGenerator (TikTok LIVE service) | compiled into `ferrous_tiktok_ffi.dll` | GPL-3.0 (see `THIRD-PARTY-NOTICES.md` for the upstream SPDX confirmation) | `LICENSE` (GPLv3 text) |
| FFmpeg | `ffmpeg.exe` (pinned win64-gpl build) | GPL-3.0-only | `licenses/ffmpeg-LICENSE.txt` |
| FFmpeg corresponding source | source offer | GPLv3 §6 | `licenses/FFmpeg-SOURCE.txt` |
| Microsoft WebView2 SDK | `WebView2Loader.dll` | BSD-3-Clause (Microsoft SDK terms) | `licenses/WebView2-LICENSE.txt`, `licenses/WebView2-NOTICE.txt` |
| Microsoft Visual C++ 2015-2022 x64 Redistributable | `redist/vc_redist.x64.exe` (per-user and silent installs only; an all-users install runs it from `{tmp}` and deletes it) | Microsoft Visual C++ Redistributable terms (redistributable package) | none shipped as a text; the package carries Microsoft's own terms and is installed or offered unchanged |
| vst3-test-gain (workspace test effect) | `vst3-plugins/FerrousTestGain.vst3` | MIT OR Apache-2.0 | `licenses/MIT.txt`, `licenses/Apache-2.0.txt` |

## Notes

- Qt is linked dynamically. Its DLLs live unmodified under the application
  directory and can be replaced with an ABI-compatible Qt build; no signature,
  hash or allow-list check prevents that (LGPLv3 §4).
- The WebView2 *Evergreen runtime* is not bundled. It is a Microsoft
  redistributable installed by Windows or by the user; the payload ships only
  the loader from the WebView2 SDK.
- `wry` (the Rust WebView2 wrapper) is used by the optional `ferrous-webdock`
  crate, which is **not** staged in the Qt payload: the Qt Browser dock hosts
  WebView2 directly. The egui shell's copy of wry is covered by the project
  notices, not by this payload.
- The OBS plugin host (`ferrous-obs-host.exe`) bundles no OBS binaries. It loads
  a locally installed OBS Studio's `libobs` at runtime; OBS and its plugins
  remain under their own licences, which the user accepts by installing OBS.
- The VC++ redistributable is Microsoft's own package, staged by `windeployqt`
  and never modified. Setup runs it (all users) or leaves it in `redist/` for
  the operator (per user, silent). It is not a library the application links
  against at build time.
- The general project notice is `THIRD-PARTY-NOTICES.md`. This index is
  authoritative for the packaged files.
