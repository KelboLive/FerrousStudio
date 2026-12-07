# Third-party notices

Ferrous Studio is licensed under the GNU General Public License v3.0 (see `LICENSE`). It also
contains or uses the following third-party work.

## Ferrous Studio source code

The corresponding source for the build you have is published under `GPL-3.0-or-later`. The exact tag
and commit, the source archives, the written offer and the build instructions are in
`licenses/Ferrous-SOURCE.md` beside this file; the repository is
<https://github.com/KelboLive/FerrousStudio>.

## OBS Studio

- Project: OBS Studio — <https://github.com/obsproject/obs-studio>
- License: GNU General Public License v2.0 **or later** (`GPL-2.0-or-later`)
- Copyright: the OBS Studio authors and contributors.

OBS's GPL-2.0-or-later is compatible with Ferrous Studio's GPL-3.0 because the "or later" clause
permits use under GPLv3.

### Ported code

`crates/ferrous-capture/src/cursor.rs` is a Rust port of OBS's
`plugins/win-capture/cursor-capture.c` (cursor shape decoding and composition for Desktop
Duplication capture). It is distributed here under GPL-3.0, with attribution to the OBS authors.

### libobs at runtime

`tools/obs-host` loads a locally installed OBS `libobs` and OBS plugins at runtime to run
OBS plugin sources. No OBS binaries are bundled with Ferrous Studio; `libobs` and each plugin
remain under their own licenses, which the user accepts by installing and using OBS.

Nothing in Ferrous Studio is derived from GPLv2-**only** third-party code bundled inside the OBS
source tree (for example its vendored dependencies). Only OBS's own GPL-2.0-or-later code is used.

## egui-winit

- Project: egui-winit — <https://github.com/emilk/egui>
- License: MIT **or** Apache-2.0 (`MIT OR Apache-2.0`)
- Copyright: (c) 2018-2021 Emil Ernerfeldt and the egui contributors.

`vendor/egui-winit/` is a vendored copy of the `egui-winit` 0.37.0 crate, locally modified so
pointer motion no longer forces a repaint per event: the newest position is delivered on the next
frame the app schedules (drags still repaint immediately). The change is marked with `Ferrous
patch` comments and described in `vendor/egui-winit/FERROUS-PATCH.md`; everything else is upstream.

The license texts are at `vendor/egui-winit/LICENSE-MIT` and `vendor/egui-winit/LICENSE-APACHE`.
Both MIT and Apache-2.0 are compatible with Ferrous Studio's GPL-3.0 distribution.

## egui

- Project: egui — <https://github.com/emilk/egui>
- License: MIT **or** Apache-2.0 (`MIT OR Apache-2.0`)
- Copyright: (c) 2018-2021 Emil Ernerfeldt and the egui contributors.

`vendor/egui/` is a vendored copy of the `egui` 0.37.0 crate. It is locally modified so a pass
whose only input is pointer motion does not schedule egui's extra "settle" pass; button, key,
wheel and file events still do. The change is marked with a `Ferrous patch` comment and described
in `vendor/egui/FERROUS-PATCH.md`; everything else is upstream.

The license texts are at `vendor/egui/LICENSE-MIT` and `vendor/egui/LICENSE-APACHE`. Both MIT and
Apache-2.0 are compatible with Ferrous Studio's GPL-3.0 distribution.

## Qt 6

- Project: Qt 6 (Qt Framework) — <https://www.qt.io/>
- Version shipped: 6.8.3 (`win64_msvc2022_64`), the version pinned in `docs/QT-CI.md`.
- License: GNU Lesser General Public License v3.0 only (`LGPL-3.0-only`); modules Qt publishes as
  GPL-only are `GPL-3.0-only`. Qt is also available under a commercial license from The Qt Company.
- Copyright: Copyright (C) The Qt Company Ltd. and Qt contributors.
- SPDX-License-Identifier: LGPL-3.0-only

Ferrous Studio links Qt dynamically and ships no static Qt or static plugins. The Qt DLLs are
installed unmodified and app-local under the application directory (`{app}`), never under `System32`
or a machine-wide location, so a recipient can replace them with an ABI-compatible Qt build. No
signature, hash, allow-list or anti-tamper check prevents replacement. Because the link is dynamic,
the LGPLv3 §4(d)(0) relink obligation does not apply; if a static Qt build is ever shipped, Ferrous
must provide the Minimal Corresponding Source plus the object files and scripts sufficient to relink
the application with a modified Qt (`docs/QT-LICENSING.md` §2).

Complete corresponding source for the Qt version shipped:
<https://download.qt.io/official_releases/qt/6.8/6.8.3/submodules/> · <https://github.com/qt> (tag `v6.8.3`)

Written offer: for at least three years from the distribution date (and while support for that release
is offered), KelboLive will provide the complete corresponding source for the Qt libraries shipped on
request to <https://github.com/KelboLive/FerrousStudio/issues>, at no more than the cost of
distribution.

License texts: `licenses/Qt-LGPL-3.0.txt` and `licenses/Qt-GPL-3.0.txt`; third-party components inside
Qt: <https://doc.qt.io/qt-6/licenses-used-in-qt.html>. Qt and the Qt logo are trademarks of The Qt
Company Ltd. Ferrous Studio is not affiliated with, sponsored by, or endorsed by The Qt Company.

> **Release owner must confirm:** the written-offer contact. The packaged `licenses/Qt-SOURCE.md`
> names the GitHub issue tracker above; the draft in `docs/QT-LICENSING.md` §2 uses a
> `licensing@…` address instead. Keep the one that is actually monitored, and have counsel review
> this section before it is published (the plan is an engineering document, not legal advice).

## KDDockWidgets

- Project: KDDockWidgets — KDAB (commercial licensing: <info@kdab.com>)
- Version shipped: 2.5.1 (`version.txt` in the upstream tree; pinned in `docs/QT-CI.md:38-40`).
- Licence: **GPL-2.0-only OR GPL-3.0-only** — the recipient chooses version 2 or version 3. There is
  **no "or later" option**. This build uses the GPL-3.0-only option.
- What the licence text says: the upstream source headers carry
  `SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only` (for example `src/KDDockWidgets.h:7` and
  `src/Config.h:7`), the upstream `REUSE.toml` declares the same expression for the package,
  `README.md:74-75` says "licensed according to the terms of the GPL 2.0 or GPL 3.0", and the upstream
  `LICENSES/` directory contains only `GPL-2.0-only.txt` and `GPL-3.0-only.txt` — there is no
  `-or-later` text in the tree.
- Compatibility: version 3 is one of the two options, so the KDDockWidgets component can be conveyed
  as part of a GPL-3.0 combined work with Ferrous's `GPL-3.0-or-later` code. The KDDW parts are
  v3-only, so the combined distribution is GPLv3; Ferrous's own "or later" grant applies to Ferrous
  code, not to KDDockWidgets.
- Shipped as: `kddockwidgets-qt62.dll` and the `com/kdab/dockwidgets/` QML module, app-local under
  the application directory.
- Source: <https://github.com/KDAB/KDDockWidgets>, tag `v2.5.1`, unmodified. Evidence: the staged
  DLL's SHA-256 (`A77F3224203F45F8C34A239203112718B199736AD674B9439DB8D849D313DD12`) is identical in
  the build tree (`D:\build\kddw\bin`), the install tree (`D:\build\kddw-install\bin`) and the
  packaged payload; `D:\build\kddw\CMakeCache.txt` records
  `KDDockWidgets_SOURCE_DIR:STATIC=D:/KDDockWidgets` and `CMAKE_PROJECT_VERSION:STATIC=2.5.1`; and
  that source tree is clean at tag `v2.5.1` (`git describe --tags --always`). A rebuild from a fresh
  clone of the tag to the same hash would close the remaining gap (a local edit that was reverted
  would not be visible in the clean tree).

License texts: `licenses/KDDockWidgets-LICENSE.txt` (the upstream dual-licence statement) plus
`licenses/KDDockWidgets-LICENSES/GPL-2.0-only.txt` and `.../GPL-3.0-only.txt`; third-party code inside
KDDockWidgets is listed in `licenses/KDDockWidgets-3RDPARTY.md`.

## TikTok LIVE dock — Loukious/StreamLabsTikTokStreamKeyGenerator

- Project: StreamLabsTikTokStreamKeyGenerator —
  <https://github.com/Loukious/StreamLabsTikTokStreamKeyGenerator>
- Licence: GNU GPL v3, as recorded in this tree (`crates/ferrous-tiktok/src/lib.rs:9`,
  `crates/ferrous-tiktok/README.md:3`, licence text at `crates/ferrous-tiktok/LICENSE`). The exact
  upstream SPDX expression (`GPL-3.0-only` vs `GPL-3.0-or-later`) is not copied into this tree —
  **release owner must confirm** it from the upstream licence file; either option combines with
  GPLv3.
- What was derived: the headless service — Streamlabs sign-in/authentication, room create/end/cancel,
  category search, and the chat/gift/follow/viewer feed (`crates/ferrous-tiktok/src/api.rs`,
  `auth.rs`, `lib.rs`). The docks' UI is Ferrous Studio's own.
- Shipped as: compiled into `ferrous_tiktok_ffi.dll`; the upstream project itself is not shipped.
- This attribution covers the GPL question only. Using the Streamlabs/TikTok services is a separate
  contract/trademark question, recorded in `docs/RELEASE-MECHANICS.md` §2.5.

## Microsoft WebView2

- Project: Microsoft WebView2 SDK — Microsoft Corporation (`licenses/WebView2-LICENSE.txt`)
- Shipped as: `WebView2Loader.dll` beside the shell, a load-time import the Browser dock uses to host
  the WebView2 runtime.
- License: BSD-3-Clause (Microsoft SDK terms), as recorded in `licenses/COMPONENTS.md`.
- License/notice texts: `licenses/WebView2-LICENSE.txt` and `licenses/WebView2-NOTICE.txt`; the notice
  points to <https://3rdpartysource.microsoft.com> for third-party source.

The WebView2 **Evergreen runtime is not bundled**. It is a Microsoft redistributable installed by
Windows or by the user; the payload ships only the loader from the WebView2 SDK, and the Browser dock
needs the runtime installed.

> **Release owner must confirm:** that the shipped SDK licence/notice covers the only Microsoft
> WebView2 file Ferrous distributes (`WebView2Loader.dll`), and that relying on the user-installed
> Evergreen runtime's own Microsoft terms (no text shipped by us) is the intended position.

## FFmpeg

- Project: FFmpeg - <https://ffmpeg.org>
- Build: BtbN/FFmpeg-Builds `autobuild-2026-11-29-12-41`, `N-129398-gbfce5ca571`, win64-gpl
- License: GNU General Public License v3.0 only (`GPL-3.0-only`)
- Shipped as: the separate executable `ffmpeg.exe` beside the application (and in the installer
  payload). The application never links against FFmpeg; it starts the process and writes raw frames
  to its standard input, so FFmpeg remains a separate program.
- Corresponding source: <https://github.com/FFmpeg/FFmpeg/tree/bfce5ca571> and the build scripts at
  <https://github.com/BtbN/FFmpeg-Builds/tree/autobuild-2026-11-29-12-41>. The pinned build, the
  asset SHA-256 and the source offer are recorded in `docs/FFMPEG_SOURCE.md` and in the payload's
  `licenses/FFmpeg-SOURCE.txt`.

The GPL-3.0-only text is **required** in the payload and ships as `licenses/ffmpeg-LICENSE.txt`;
`tools/package-qt.ps1` fails without a GPL text. The corresponding-source offer ships as
`licenses/FFmpeg-SOURCE.txt`.

> **Release owner must confirm:** that the source links plus the request channel in
> `licenses/FFmpeg-SOURCE.txt` satisfy GPLv3 §6 for this distribution, or whether a three-year
> written offer (the form used for Qt above) must be added. `docs/FFMPEG_SOURCE.md` records the links
> and asks recipients to open an issue; it does not currently state a three-year offer.

## Original Ferrous Studio assets

`assets/sounds/*.wav` — `airhorn`, `applause`, `buzzer`, `chime`, `doorbell`, `kick`, `snare`, `zap`
(44.1 kHz, mono, 16-bit PCM, 0.4-2.5 s) — were synthesised for Ferrous Studio and carry no
third-party licence. `app/src/starter_sounds.rs:1` states "Original starter sounds for the Soundboard,
synthesized for Ferrous Studio (no third-party audio)", and `docs/GUIDE.md:130` repeats that they are
synthesised. They are embedded in the egui 1.1.x app; the Qt payload does not ship them.
