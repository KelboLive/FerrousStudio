# UI mockups — index and rules

**Status:** design reference, not code. These pages exist so a lane can implement a surface without inventing layout,
colour or state. They are built from the real tokens in `ui-qt/Theme.qml` (palette, type scale, row heights), so
anything shown is paintable by the shell today.

## Canonical files

| File | Covers |
|---|---|
| `ui-studio-v4.html` | The whole window at 1440 × 725: app bar, scenes, sources, program/preview, stats, mixer band |
| `ui-controls-settings.html` | Controls dock (idle + live) and the Settings window with staged diff |
| `ui-tiktok.html` | TikTok LIVE in three states, and the chat dock as an event stream |
| `ui-kit.html` | The 21 nooks: scrollbar, tooltip, menu, tabs, splitter, focus, drag, toast, status bar, loading, empty, banner, chips, table, number, colour, file, progress, keys, staged diff, tally key |
| `ui-data-docks.html` | Performance (frame time against the deadline), Ferrous Link (sender + receiver health), Multiview (grid, tiles, projectors) |
| `ui-editing-docks.html` | Filters (chain, A/B preview, picker), Vertical canvas (handles, trim bands, targets), Soundboard (pads, pad editor, mixer strip) |
| `ui-firstrun.html` | First run (migration consent + engine-failed), Setup / auto-tune, Pre-flight |
| `ui-recovery.html` | Diagnostics, OBS import (tree, conflicts, report), scene transitions with the stinger editor |
| `ui-source-editor.html` | The per-kind source editor and the generated OBS property form |
| `ui-chrome.html` | Command palette, dialog frame, status bar, toasts, and the 52-icon set |
| `ui-vertical-studio.html` | The approved studio layout switched to vertical: H\|V switch, 9:16 program, tagged scenes and sources, TikTok LIVE zones, Properties as a dialog |
| `ui-vertical-workspace.html` | **Proposal**: vertical-first workspace - canvas switch, per-canvas scenes and sources, free manipulation, the OBS transform set, the right-click menu, hiding the preview |
| `ui-mixer-obs.html` | Mixer as rows in a bottom dock — the approved form |
| `ui-mixer-vertical.html` | Mixer as channel strips, for a rack or a wide bottom dock |
| `ui-switches.html` | The decision record for arming an output (tally key over switch) |

`archive/` holds the earlier explorations (overhaul, modern, obs-modern v1/v2, v3-dark, mixer v1/v2). They are kept for
the reasoning, **not** as a reference: two of them still have hard gradient stops and one still has iOS switches.

## Rules these pages encode

**Colour.** One palette: base `#04050a`, panel `#0a0c15`, raise `#10131d`, line `#1b2133`, text `#f4f7ff`,
muted `#9aa6bd`, faint `#6b7691`. Accent `#5f8bff` = action, cyan `#22d3ee` = reporting state, red `#ff4d6d` = on air
and nothing else, amber `#ffc04d` = needs a decision, green `#37e0a0` = healthy.

**Type.** Display 22 / heading 16 / title 13 / body 12–13 / table 11 / meta 10 / micro 9 tracked. Nothing below 9 px
carries a value; anything a user reads at speed is 12 px or larger. Integer `font.pixelSize` only — the build lints it.

**Space.** 4 · 8 · 12 · 16 · 24 · 32. One height per context: table row 22–24, dock header 30, form row 36, control 28.

**Radius.** 2 bars and handles · 3 chips, swatches and tiles · 6 controls and menu rows · 8 inner blocks · 12 docks and cards · 14 window and frame · 999 pills. A joined control group may put 0 on the joint side (a segmented control is the only case).

**State.** Every interactive part has hover (+4.5 % white), press (translate 1 px, −8 % brightness), focus (2 px accent
ring, 2 px offset, keyboard only), disabled (40 % opacity, no hover). A muted meter freezes at the floor; a soloed strip
rings the whole strip.

**Invalid is amber, never red.** Red is reserved for on-air and destructive actions; a validation error uses the same colour as every other thing that needs a decision.

**Meaning.** An output is *armed* with a tally key (34 × 30, or 26 × 24 compact) that fills with its own colour. A switch
is only allowed for an immediate preference. Selection is a 2 px accent bar plus a 10–15 % wash; text selection is a
32 % accent wash that never changes the foreground colour.

**Meters.** The scale is painted once on the track — faded zones in the unlit well, full saturation in the lit part,
revealed by `clip-path`, never a gradient compressed into the fill. Zones blend across 8 % of the scale. Thresholds:
−18 dB and −6 dB, marked by hairlines.

**Ballistics.** Attack 0 ms, release 24 dB/s, peak hold 1.5 s, fader ramp 20 ms, mute fade 250 ms.

**Motion.** Event-driven only. Hover 90 ms, press 60 ms, dialog/dock open 140 ms. No ambient or looping animation: the
engine forbids idle work.

**Honesty.** A disabled control says why. An error is inline with the engine's own text and a Retry where retrying is
meaningful. A number is never invented — `samples == 0` is "no data", not "0 % loss".

## Consistency check

Every page in this folder is measured, not eyeballed. The check is: no text below 9 px (computed, including `font:` shorthand),
every computed radius inside the scale above (compound group edges excepted), no horizontal overflow down to a 1000 px
viewport, and no clipped container. Run it before calling a page done - it is how the 8 px labels, the 4/5/7/10 px radii and
the one overflowing stage were found.

## What has no mockup yet

`docs/archive/UI-REDESIGN-COVERAGE.md` is the checklist. Still **NONE**: the About / update / crash surface, the uninstaller page, the Studio Glass backdrop (a GPU decision) and
the soundboard preview. And note what PASS means here: every page is an HTML mockup, not implemented QML - wave 1
(tokens, icons, kit) is still the gate for all of it.