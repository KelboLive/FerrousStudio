# Settings v2: rail + Home + sub-nav

Lane record for the Settings redesign the owner picked from the three concepts
(`docs/screenshots/settings-concept-rail.png`, `-home.png`, `-subnav.png`).
Status: **implemented, tested and captured**. Files: `app/src/settings_ui.rs`,
`app/src/theme.rs` (the path icon helper), this note and the screenshots. No
behaviour in `settings_diff.rs` changed.

## 1. Rail mapping (old tab -> new item)

The horizontal strip and its `More` menu are gone. Every old tab has exactly one
rail row (the mapping test walks `OLD_TABS` against `RAIL`):

| Old tab | New rail item | Group | Notes |
|---|---|---|---|
| — | Home | (top) | new landing page |
| General | General | SETUP | |
| Stream | Stream | OUTPUT | |
| Recording | Recording | OUTPUT | sub-nav: Recording / Stream / Replay |
| Video | Video | OUTPUT | sub-nav: Canvas / Output / Compositor / Performance |
| Audio | Audio | OUTPUT | |
| Hotkeys | Hotkeys | SYSTEM | was under `More` |
| Ferrous Link | Ferrous Link | SYSTEM | was under `More` |
| Advanced | Advanced | SYSTEM | was under `More` |

## 2. Icons

The rail icons are vector paths on a 16 x 16 grid (`theme::SettingsIcon` and
`theme::paint_settings_icon`), not Unicode glyphs: a fallback font's `⚙`/`▶`/`⌂`
has a different weight and baseline per machine. They are painted directly, so
they never enter the accessibility tree; the row's label is the name.

| Row | Icon |
|---|---|
| Home | house |
| General | sliders |
| Stream | broadcast |
| Recording | record dot |
| Video | monitor |
| Audio | speaker |
| Hotkeys | keyboard |
| Ferrous Link | link |
| Advanced | wrench |

The icon is muted normally and takes the accent on the selected row.

## 3. Alignment constants

Named once at the top of `settings_ui.rs`; no call site writes a literal column x.
A unit test pins the relationships.

| Name | Value | Use |
|---|---|---|
| `RAIL_W` | 240 pt | fixed rail width |
| `RAIL_INSET` | 12 pt | icon inset inside a rail row |
| `RAIL_ICON_W` | 20 pt | the same icon column the docks use (`theme::icon_column()`) |
| `ICON_LABEL_GAP` | 8 pt | fixed icon-to-label gap (rail and buttons) |
| `RAIL_LABEL_X` | 40 pt | `RAIL_INSET + RAIL_ICON_W + ICON_LABEL_GAP`, relative to the row |
| `LABEL_W` | 168 pt | the one form-label column on every page |
| `CONTROL_X` | 184 pt | `LABEL_W + theme::SPACE_L`; every control column starts here |
| `theme::SELECTED_RAIL` | 2 pt | selected row rail |

Buttons: every button goes through one helper (`button_icon_named`). The
icon + label group is centred as one unit by `button_content_x` (a pure function
the test asserts), with exactly `ICON_LABEL_GAP` between icon and label. The
label's **ink** is centred vertically with `theme::ink_baseline_in`, not the
widget box. Footer text uses the same ink baseline. Rail items and field labels
stay left-aligned (they are lists and grids, not buttons).

Footer left to right: pending summary on the left; `[Revert all] … [Cancel]
[Apply] [OK]` on the right with 8 pt gaps. OK is the only filled accent; Apply is
the ghost twin that does not close; Cancel is the outlined secondary.

## 4. Home

Four cards, each a live key/value grid with an `Open` affordance to its page:

- **Hardware** (Open -> Video): GPU, Encoder, Capability (canvas/output verdicts),
  Encoder API (NVENC present or not).
- **Output** (Open -> Stream): Canvas, Stream, Recording, Replay.
- **Audio** (Open -> Audio): Desktop, Microphone, Stream track, Record tracks.
- **Files & updates** (Open -> Advanced): Recordings folder, Format, Updates
  policy, Profile/schema.

Every value comes from the current `Settings` draft and `HardwareFacts`; a unit
test changes fields and proves the cards follow. The recommendation banner above
the cards names each differing field and both values (`record.encoder.encoder:
hevc_nvenc (recommended h264_nvenc)`) and stages the recommendation behind
`Review`. The presets row sits below the cards; a preset still writes only its
declared fields into the draft, exactly as before.

## 5. Sub-nav

Only the two pages that declare sections draw one (`Tab::sections()`):

- **Video**: Canvas / Output / Compositor / Performance.
- **Recording**: Recording / Stream / Replay (the `Stream` section is the encoder
  Recording shares with Stream; service/server/key stay on the Stream page).

It is drawn under the title and above the scrolling body, so it stays put. The
active item has the 2 pt accent underline. Left/Right move between sections except
while a text field owns the keyboard. A search result or a pending-row click opens
the section that actually draws the control (`Tab::section_for_path`). No page has
a third level.

## 5a. Capability warnings

The form draws one short sentence per distinct verdict, for example:

- `Canvas and output: 1440p60 with x264 will compete with the game for the CPU`
- `Output: 4K60 with x264 is beyond this PC`

Canvas and output share a row when their size and verdict are identical (the
sentence starts `Canvas and output:` instead of repeating it twice). Backticks
and raw paths never reach the visible line. `Details` is an underlined hover
target (and the sentence itself has the same hover) that shows the model's full
reason, citation and experiment; `evidence` remains a link to the capability
page. The warning block reserves two short lines whether or not a warning is
present, so typing a size cannot move the recommended card below it. Hovering
does not change the form's height at all.

The footer no longer repeats the pending count: the pending bar owns that. Its
left side says `Nothing is live until you press OK` while the draft has changes,
or `Esc closes without applying` otherwise; a hotkey problem replaces it with the
one warning that blocks OK.

The reset action has one owner per page. The Video page keeps the
`Recommended for this machine` card (it names what the reset would change) and
its top strip is state only: `Custom setup · N settings differ from the
recommendation`, with the differing fields on hover and no button. Other pages
have no card, so their strip keeps the button. Home has its own recommendation
banner with `Review` and no card, so it is also a single affordance.

## 6. Polish pass

- One separator style only (`rule()`; no `ui.separator()` in the dialog).
- The window is opaque (`theme::panel()`), so the Glass theme cannot let docks read
  through the rail and field grid.
- The dialog sizes itself from the screen (`want_w/want_h` with a 1400 x 860 cap)
  and centres by default; it is 2-up for Home cards at normal width, 1-up when the
  interface scale narrows the content, and the body scrolls rather than clipping.
- Home cards use manual rows, not a `Grid`: a wrapping value inside a Grid asks for
  its full single-line width during measurement and inflates the card.
- The preset row fits as many cards as the width honestly allows (all five at
  100 % on a 1280+ window); each card reserves three lines for its reason so the
  buttons cannot be pushed out by a longer summary.
- The body viewport is sized from the page band (`body_h - used`), not from a
  nested `available_height` that can shrink to content and leave dead space.
- Pending badges are painted in the rail row (no layout shift); the footer summary
  is short (`3 unsaved changes`) so it never squeezes the actions.

## 7. Verification

```
cargo test -p ferrous settings       67 passed, 0 failed
cargo test -p ferrous                355 passed, 0 failed
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings -A clippy::manual_contains
                                     clean (see the note below)
cargo fmt --all -- --check           clean
cargo build --release -p ferrous     finished
```

The plain clippy command currently stops at `app/src/app.rs:1042`
(`manual_contains`, the concurrent GPU-stress lane's in-flight edit). Nothing in
`settings_ui.rs` or `theme.rs` is implicated; the command above is the same lint
with that one external finding allowed, and reports this lane clean.

New tests: `navigation_tests` covers the rail mapping, the column constants, the
button centring rule, the live Home cards, the declared-sub-nav rule and the jump
section mapping. The existing search, diff, preset, capability and hotkey tests
are unchanged and green.

## 8. Screenshots

Captured from `target/release/ferrous.exe` at UI scale 100 % and 125 % (plus one
150 % check), one instance at a time, after closing the previous one gracefully:

| File | State |
|---|---|
| `settings-v2-home-100.png`, `-125.png`, `-150.png` | Home, recommendation banner, four cards, presets |
| `settings-v2-pending-100.png`, `-125.png` | Home with the pending list expanded and rail badges |
| `settings-v2-warning-100.png`, `-125.png` | Video / Canvas with the capability warning and pending badges |
| `settings-v2-subnav-100.png`, `-125.png` | Video / Canvas sub-nav and the recommended card |
| `settings-v2-recording-100.png` | Recording / Recording sub-nav |

The pending/warning screenshots were staged from the draft for the capture (no
setting was applied or saved); the final release build was re-checked by capturing
Home again.
