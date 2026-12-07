# Ferrous Studio - corresponding source

Ferrous Studio is licensed under the GNU General Public License, **version 3 or later**
(`GPL-3.0-or-later`; the full text ships as `LICENSE`). This file is the corresponding-source offer
for the binary it is installed with.

## Where the source is

| | |
|---|---|
| Repository | <https://github.com/KelboLive/FerrousStudio> |
| Release tag | the tag named on the release page for this build (for the first Qt beta, `qt-v1.2.0-beta.1`); the tag names the exact commit |
| Source archives | the release page's **Source code (zip)** / **Source code (tar.gz)**, generated from that tag |
| Build instructions | `CLAUDE.md` (commands and toolchain), `docs/QT-CI.md` (pins and CI steps), `docs/QT-PACKAGING.md` (payload and installer) |

The tag holds the complete source for this build: the Rust workspace and `Cargo.lock`, the Qt shell
(`ui-qt/`), the installer scripts (`installer/`, `tools/`), the vendored MIT/Apache crates **with their
patches** (`vendor/egui/` and `vendor/egui-winit/`, each with `FERROUS-PATCH.md`) and the test VST3
plugin (`plugins/vst3-test-gain/`). The third-party licence texts that ship beside the binaries are in
`licenses/` in the same tag.

## Written offer

For at least three years from the distribution date (and while support for this release is offered),
KelboLive will provide the complete corresponding source for this build on request at
<https://github.com/KelboLive/FerrousStudio/issues>, at no more than the cost of distribution.

## What this offer does not cover

The bundled third-party components have their own offers beside this file:

- **Qt 6.8.3** (LGPL-3.0-only): `licenses/Qt-SOURCE.md`, with the licence texts
  `licenses/Qt-LGPL-3.0.txt` and `licenses/Qt-GPL-3.0.txt`.
- **KDDockWidgets 2.5.1** (GPL-2.0-only OR GPL-3.0-only; this build uses the v3 option): upstream
  <https://github.com/KDAB/KDDockWidgets>, tag `v2.5.1`, unmodified (evidence in
  `THIRD-PARTY-NOTICES.md`).
- **FFmpeg** `N-129398-gbfce5ca571` (GPLv3): `licenses/FFmpeg-SOURCE.txt` and
  `docs/FFMPEG_SOURCE.md`.
- **Microsoft WebView2 loader** (BSD-3-Clause): `licenses/WebView2-LICENSE.txt` and
  `licenses/WebView2-NOTICE.txt` (the Evergreen runtime is not bundled).
- **Loukious/StreamLabsTikTokStreamKeyGenerator** (GPLv3, source of the TikTok LIVE service):
  entry in `THIRD-PARTY-NOTICES.md` with the upstream project link.

The source for those is upstream and is not modified by this build; this offer covers Ferrous
Studio's own code and the vendored copies named above.

## Text for the About box

The About dialog already names the licence and `THIRD-PARTY-NOTICES.md`. Replace its LICENCE block's
second paragraph with the following pair of sentences (the `<tag>` is substituted at release time):

> Ferrous Studio is free software under the GNU General Public License, version 3 or later
> (GPL-3.0-or-later). The complete corresponding source for this build is at
> https://github.com/KelboLive/FerrousStudio/tree/&lt;tag&gt; ; the written offer is in
> licenses/Ferrous-SOURCE.md beside the application.

If the dialog can render links, make the URL a link; otherwise keep the plain text so it is copyable.
Use the exact tag from the release page, never a branch name.

## For the release owner

- Update `<tag>` (and the version if the tag scheme changes) when this file is copied into a release
  payload. The committed copy names the first beta's tag; a later build must not ship it unchanged.
- Keep the issue tracker monitored: it is the contact channel for the written offer.
- The corresponding source must be published **before or with** the binaries (see
  `docs/RELEASE-MECHANICS.md` §3.4).
