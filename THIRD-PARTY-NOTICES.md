# Third-party notices

Ferrous Studio is licensed under the GNU General Public License v3.0 (see `LICENSE`). It also
contains or uses the following third-party work.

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
pointer-move repaints are coalesced to at most one per 16 ms (drags still repaint immediately) and
the newest pointer position is delivered on the next due frame. The change is marked with
`Ferrous patch` comments and described in `vendor/egui-winit/FERROUS-PATCH.md`; everything else is
upstream.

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
