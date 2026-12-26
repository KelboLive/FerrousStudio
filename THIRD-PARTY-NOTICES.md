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

`vendor/egui-winit/` is a vendored copy of the `egui-winit` 0.38.1 crate, locally modified so
pointer motion no longer forces a repaint per event: the newest position is delivered on the next
frame the app schedules (drags still repaint immediately). The change is marked with `Ferrous
patch` comments and described in `vendor/egui-winit/FERROUS-PATCH.md`; everything else is upstream.

The license texts are at `vendor/egui-winit/LICENSE-MIT` and `vendor/egui-winit/LICENSE-APACHE`.
Both MIT and Apache-2.0 are compatible with Ferrous Studio's GPL-3.0 distribution.

## egui

- Project: egui — <https://github.com/emilk/egui>
- License: MIT **or** Apache-2.0 (`MIT OR Apache-2.0`)
- Copyright: (c) 2018-2021 Emil Ernerfeldt and the egui contributors.

`vendor/egui/` is a vendored copy of the `egui` 0.38.1 crate. It is locally modified so the window
redraws less often, and so menus and one-line text fields look right. The changes are marked with
`Ferrous patch` comments and described in `vendor/egui/FERROUS-PATCH.md`; everything else is upstream.

The license texts are at `vendor/egui/LICENSE-MIT` and `vendor/egui/LICENSE-APACHE`. Both MIT and
Apache-2.0 are compatible with Ferrous Studio's GPL-3.0 distribution.

## egui-wgpu

- Project: egui-wgpu — <https://github.com/emilk/egui/tree/main/crates/egui-wgpu>
- License: MIT **or** Apache-2.0 (`MIT OR Apache-2.0`)
- Copyright: Nils Hasenbanck, embotech, Emil Ernerfeldt and the egui contributors.

`vendor/egui-wgpu/` is a vendored copy of the `egui-wgpu` 0.38.1 crate. It is locally modified so
the app can do something right after a window is presented. The change is marked with `Ferrous patch`
comments and described in `vendor/egui-wgpu/FERROUS-PATCH.md`; everything else is upstream.

The license texts are at `vendor/egui-wgpu/LICENSE-MIT` and `vendor/egui-wgpu/LICENSE-APACHE`. Both
MIT and Apache-2.0 are compatible with Ferrous Studio's GPL-3.0 distribution.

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
- Shipped as: compiled into the app (`crates/ferrous-tiktok`, a Rust dependency); the upstream project itself is not shipped.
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
- Build: BtbN/FFmpeg-Builds `autobuild-2026-11-30-12-45`, `N-129410-g7deb6639f9`, win64-gpl
- License: GNU General Public License v3.0 only (`GPL-3.0-only`)
- Shipped as: the separate executable `ffmpeg.exe` beside the application (and in the installer
  payload). The application never links against FFmpeg; it starts the process and writes raw frames
  to its standard input, so FFmpeg remains a separate program.
- Corresponding source: <https://github.com/FFmpeg/FFmpeg/tree/7deb6639f9> and the build scripts at
  <https://github.com/BtbN/FFmpeg-Builds/tree/autobuild-2026-11-30-12-45>. The pinned build, the
  asset SHA-256 and the source offer are recorded in `docs/FFMPEG_SOURCE.md` and in the payload's
  `licenses/FFmpeg-SOURCE.txt`.

The GPL-3.0-only text is **required** in the payload and ships as `licenses/ffmpeg-LICENSE.txt`;
`tools/package-app.ps1` fails without a GPL text. The corresponding-source offer ships as
`licenses/FFmpeg-SOURCE.txt`.

> **Release owner must confirm:** that the source links plus the request channel in
> `licenses/FFmpeg-SOURCE.txt` satisfy GPLv3 §6 for this distribution, or whether a three-year
> written offer (the form used for the other bundled components above) must be added. `docs/FFMPEG_SOURCE.md` records the links
> and asks recipients to open an issue; it does not currently state a three-year offer.

## Original Ferrous Studio assets

`assets/sounds/*.wav` — `airhorn`, `applause`, `buzzer`, `chime`, `doorbell`, `kick`, `snare`, `zap`
(44.1 kHz, mono, 16-bit PCM, 0.4-2.5 s) — were synthesised for Ferrous Studio and carry no
third-party licence. `app/src/starter_sounds.rs:1` states "Original starter sounds for the Soundboard,
synthesized for Ferrous Studio (no third-party audio)", and `docs/GUIDE.md:130` repeats that they are
synthesised. They are embedded in the app.

`assets/stingers/` — `molten`, `burn`, `forge` (videos with their sound, and a small picture of each) —
were drawn and synthesised in code for Ferrous Studio and carry no third-party licence. They are
embedded in the app.
