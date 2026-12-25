# w-palette — the command palette

**Status:** new, unregistered. Nothing imports this file and no build lists it; it is inert until a later task
copies it into `ui-qt/` and wires `Ctrl+K` in `Main.qml`. It was written against the current `ui-qt/Theme.qml`
and `docs/mockups/ui-chrome.html` §01, and exercised with `qml.exe` 6.8.3 in an offscreen scratch harness
(see *Evidence*), not by the app build.

Sources: `docs/mockups/ui-chrome.html` §01 (states A idle-with-recents, B query, C no-result) and the palette
rail, `docs/mockups/README.md` (palette roles, 9 px floor, radius scale, state, motion, honesty),
`docs/mockups/ui-kit.html` (menu rows, 2 px / 2 px-offset focus ring).

---

## The file

`FerrousCommandPalette.qml` — a `Popup` (640 px, on the dialog scrim) declared once next to the window content.

```
┌──────────────────────────────────────────────────────┐
│ ⌕  Search scenes, sources, actions, settings…  Ctrl K │  48 px, one hairline under it
├──────────────────────────────────────────────────────┤
│ RECENT                                          3     │  24 px group header (9 px mono, tracked)
│ ▶ Start recording                        arm  ^+R     │  30 px row: kind icon · label · verb · keycap
│   ── Enter again to start · Esc to cancel ──          │  armline, in place, only on the armed row
│ SCENES                                          2     │
│ …                                                     │
├──────────────────────────────────────────────────────┤
│ ↑↓ move  Tab group  Enter run  Esc close   4 rows · 2 groups │  34 px footer
└──────────────────────────────────────────────────────┘
```

The row states what Return will do **before** it is pressed: `do` (immediate), `take` (switch a scene),
`open` (navigate), `arm` (start an output, two Returns). A group with no match is gone, not dimmed.

## Public surface

| | |
|---|---|
| `function setModel(groups)` | replaces the whole model. `groups` is an array of `{ title: string, recent?: bool, items: [ { id, label, hint, shortcut, kind } ] }`. Non-array input becomes `[]` |
| `function open()` | resets the query, the selection and the armed row, rebuilds, selects the first row, then shows. Focus goes to the field |
| `function close()` | hides; `onClosed` clears the query, selection and armed row |
| `function clearQuery()` | empties the field (the no-results "Clear search", and Return on a miss) and refocuses it |
| `function disarm()` | drops the armed row (a caller that owns a timeout calls this) |
| `signal activated(string id)` | run this command. Emitted on Return/click for `do`, `take` and `open`; on the **second** Return for `arm` |
| `signal armRequested(string id)` | first Return on an `arm` row, for a caller that draws the output detail and owns the 5 s disarm timer. Optional |
| `string query` (read-only) | the live query (`field.text`) |
| `string selectedId` / `string armedId` | view state; read it, do not write it |
| `var rows` | the flattened display model (`{ header, title/count }` or `{ id, label, kind, shortcut, group }`). Read it; replace the model with `setModel` |
| `int resultCount` / `int groupCount` | counts after filtering (the footer's `n rows · m groups`) |
| `string placeholderText` | default is the mockup's line |
| `objectName` | `commandPalette`; the field and list are `commandPaletteField` / `commandPaletteList` for `--verify` |

Internal helpers (`rebuild`, `move`, `jumpGroup`, `select`, `activateSelected`, `activate`, `chooseRow`,
`handleKey`, `highlighted`, `kindWord`, `kindGlyph`, `kindColor`) exist for the key handlers and for verify
cases; they are not part of the contract.

### Model items

| field | required | meaning |
|---|---|---|
| `id` | yes | opaque command id, emitted back as a **string** (`7` becomes `"7"`). Items without an id are skipped |
| `label` | yes | the one line drawn, elided at the row width, match-marked in place |
| `hint` | no | searchable extra words — the dock or context a command belongs to ("settings", "capture output"). **Never drawn**; it exists so `encoder` finds `Output · Encoder` |
| `shortcut` | no | drawn as a keycap when non-empty (`Ctrl+Alt+R`). Empty draws nothing — a dead keycap is worse than none |
| `kind` | no | `"do"` \| `"take"` \| `"open"` \| `"arm"`; unknown/missing is `"do"` |

Recents are a normal group with `recent: true`. It is hidden as soon as the query is non-empty (a recent is a
starting point, not a second copy of the search results), and it is drawn where the caller puts it — pass it
first. `title` is optional on a recent group (`"Recent"` is the fallback).

## Keyboard model (as delivered)

| key | effect |
|---|---|
| `↑` / `↓` | one row, wrapping at both ends |
| `Tab` / `Shift+Tab` | first row of the next/previous non-empty group, in the caller's order |
| `Enter` | `do` / `take` / `open` runs; `arm` arms; on an armed row it runs; with no results it clears the query |
| `Esc` | disarm first, close second (with nothing armed it closes) |
| click | selects and runs a row in one press (on an armed row: the second click confirms) |
| wheel | scrolls the body; a passive 3 px thumb appears when it overflows |

`Ctrl+K` is **not** installed here: the chord has to work anywhere in the window, including while the palette
is hidden, so the host owns it (a window-level `Shortcut` that calls `open()`/`close()`). The field shows the
chord while idle and `Esc` once there is a query, matching the mockup.

## Filtering

The query is trimmed and lowercased, then scored per item: label prefix (0), label word-prefix (1), label
substring (2), hint substring (3). Within a group, matches sort by score and then by the caller's order; the
sort is stable. No fuzzy matching, no "did you mean" — a miss is the no-results block.

Groups keep the caller's order even when another group has the better match. The chrome page's annotation says
the order is fixed ("Scenes, Sources, Actions and Settings always keep that order, so Tab is predictable");
its state-B drawing shows Actions above Scenes for `record`. This component follows the annotation, because a
launcher whose Tab order changes with every keystroke is the worse promise. Flag it if the drawing was the
intent.

Matching is literal and single-term. `output enc` finds nothing; the index (the caller's `hint` strings) is
where multi-word needs to be solved, not here.

## What the caller must supply

1. **The index.** Live scene names, source names, the command list and settings page titles — in the order
   above. The palette does not read `engineBridge`, a store or a file; `setModel` is the only input.
2. **Command execution.** `onActivated: function (id) { … }` mapping id → engine call / navigation. The
   palette never calls the engine and never decides what a command means.
3. **Recents.** The caller records the last five ids it saw through `activated` (from the palette, not from
   engine events) and passes them back as a `recent: true` group. The palette does not persist anything.
4. **The arm state's detail line and timeout.** See *One thing a caller does differently*.
5. **The `Ctrl+K` binding and the host window.** Declare the component once beside the window content; it is
   a `Popup` on `Overlay.overlay` and draws nothing of its own while closed.
6. **Labels and hints.** `hint` should name the dock/context, because that is what makes "the settings page
   about recording" findable without indexing every field inside the dock.

## Rules encoded, and where

| Rule (mockup / README / brief) | How |
|---|---|
| No bridge dependency | the file imports `QtQuick`, `QtQuick.Controls`, `QtQuick.Layouts` and nothing else; no `engineBridge`, no model from Rust |
| 9 px floor, integer pixel sizes | smallest text is `fontMicro` (9); every `font.pixelSize` is a `Theme.font*` int |
| Radius scale | keycaps/thumb 3, selection bar 2, rows `Theme.radiusControl`, popup `Theme.radiusPanel` |
| Selection = 2 px accent bar + wash, never colour alone | the bar plus a 13 % accent wash (the mockup's number), and the row's verb is text |
| One height per context | row `Theme.rowDock` (30), group header 24, search 48, footer 34 — the kit's numbers, named once |
| Hover / press / focus states | hover white 4 % on rows; rows have no press state (they navigate); the 2 px focus ring is `FerrousButton`'s on the no-results actions |
| A muted / disabled control says why | no disabled rows: a command is either in the model or it is not; the no-results block explains the index's scope |
| A miss is not an error | no red, no warning glyph; faint text and the same neutral glyph as the search field |
| No ambient or looping animation | no `Behavior`, no `NumberAnimation`, no project-owned timer, no running property. Nothing in this file does work while the palette is closed |
| Accessibility | field = the TextField's own `EditableText` role with name "Command search" and a description; list = `Accessible.List`; rows = `Accessible.ListItem` with "label, verb, shortcut"; headers = `StaticText` with their count; armed rows carry "Armed. Return starts it, Escape cancels."; content = `Accessible.Dialog` "Command palette"; the no-results actions are `FerrousButton`s with names |
| Elevation | one static shadow quad (`Theme.shadowPopup`) at popup level; opaque `panelFill`, so the overlay never samples the preview |

## Token mapping (please keep this honest)

The mockups name some tokens that `ui-qt/Theme.qml` spells differently; this file binds only to what exists
today. A later rename is a find/replace, not a redesign.

| Mockup / kit | Used here |
|---|---|
| `--line` / `--line-soft` | `Theme.lineSoft` (the 1 px hairline; the kit alias `Theme.line` now resolves to it) |
| accent wash 13 / hover white 4 / warn tints | computed from `Theme.accent` / `Theme.warn` with the mockup's alphas (no raw hex) |
| `mark` = accent 20 % over panel | `Theme.composite(Theme.accentSoft, Theme.panelFill)` flattened to one hex, so the mark never depends on the backdrop |
| `--muted`, `--faint`, `--text` | `Theme.muted`, `Theme.faint`, `Theme.text` |
| 16 px query | `Theme.fontHeading` (the dialog-title step, exactly as the page decides) |
| radius 6 rows / 14 overlay | `Theme.radiusControl` / `Theme.radiusPanel` (per theme) |

## Deliberate omissions (flag these in review)

- **No entrance animation.** The page says 140 ms for the palette; a launcher that appears instantly is not
  worse, and a self-animating overlay keeps the scene graph awake for one fade per open. Same call as the
  toasts (`docs/archive/wip/w1c/NOTES.md`).
- **No per-command icon.** The model shape has no `icon` field, so the 20 px icon column reports the kind
  (play / layers / folder / warning). An `icon` field on the item would slot straight in without touching the
  row; guessing glyphs from label text would be a lie until then.
- **No `↵` prefix on the verb.** The mockup's `.it::before` is a glyph in the mono face; Cascadia Mono's
  coverage of `U+21B5` is not guaranteed on every install, and a tofu box in the row is worse than the plain
  verb. The footer names the key.
- **No 5 s disarm timer.** A timer inside a component that is closed most of the time is idle work; the
  caller owns it (`armRequested` → start; `disarm()` on Elapsed). The palette already disarms on Escape, on a
  query change and on moving off the row, which is everything it can observe.
- **No "Search Settings for it".** State C's second action needs a caller-side route into the Settings dialog
  with a query (`SettingsDialog.qml` already has `searchField`, and `configBridge.searchQuery` is settable);
  the only action here is the one the palette can complete itself ("Clear search") plus Close.
- **No scroll bar.** A passive 3 px thumb instead: the audit forbids a stock scroll bar and a hand-drawn one
  is a control with states this surface does not need. Wheel, arrows and Tab reach every row.

## One thing a caller does differently

**The armed row's detail line.** The mockup's state B shows, under the armed row, what will happen and where
it writes: `Arm REC · writes to D:\Captures\… · 1080p60 · NVENC HEVC`, with `Enter start / Esc cancel`. The
palette cannot draw that from `{ id, label, hint, shortcut, kind }`, and inventing it would be exactly the
"number is never invented" failure. So the confirmed line states only what the palette knows ("Enter again to
start · Esc to cancel"), and the caller gets `armRequested(id)` at the moment of arming — that is the hook for
a future item field (e.g. `armDetail: "writes to … · 1080p60 · NVENC HEVC"`) and for the 5 s timeout. Until
that field exists, `arm` is a safe two-step, not the mockup's full disclosure.

## Evidence

Loaded with `D:\Qt\6.8.3\msvc2022_64\bin\qml.exe` (offscreen) against a copy of the current `Theme.qml` and
`FerrousButton.qml`, with a scratch harness that asserts, and printed all of:

- `setModel` + `open` → 13 display entries, 9 results, 4 groups, first row selected, field focused,
  640 × 456 at 1000 × 720;
- `↓` moves one row, `↑` at the top wraps to the last row; `Tab` from the last group wraps to the first;
  44 `↓` presses over 42 rows lands two rows below the start (the wrap is `n % count`);
- query `record` → 7 entries / 3 groups, recents gone, `Start <mark>record</mark>ing` markup correct;
- query `capture` (only in `hint`) → 3 entries / 1 group; query `settings` → the two Output pages by hint;
- query with no match → 0 rows, body 236, popup 318, and Return clears the query; Esc from that state closes;
- `arm`: first Return → `armRequested`, no `activated`, content height grows by the 34 px armline (the popup
  itself only grows once the body is past its 96 px floor); second Return → `activated("rec.start")` and close;
- Escape with an armed row → disarmed, still open; a second Escape closes;
- a 48-entry model clamps the body to 420 (popup 502, list 412, content 1395, thumb shown) instead of
  growing past the window;
- unknown `kind` falls back to `do`, numeric `id` comes back as a string, `1 row · 1 group` reads singular.

No QML warnings from the component itself; the only stderr lines were the offscreen OpenGL notice, the
native-style customisation notice that `FerrousButton.qml` already produces under `qml.exe`, the missing font
directory of a bare Qt install, and `OpenThemeData() failed` from the native style under the offscreen
platform.

## When this is registered

1. Copy `FerrousCommandPalette.qml` to `ui-qt/` (it resolves `Theme` and `FerrousButton` there).
2. Declare it once:
   ```qml
   FerrousCommandPalette {
       id: commandPalette
       onActivated: function (id) { root.runPaletteCommand(id) }
       onArmRequested: function (id) { armTimer.restart() }
   }
   Shortcut { sequence: "Ctrl+K"; onActivated: commandPalette.visible ? commandPalette.close() : commandPalette.open() }
   ```
3. Build the model where the shell already knows the facts: scene names, source names, the command table
   (`app/src/palette.rs`'s `Cmd` list is the scope reference), and settings page titles; pass the last five
   ids first as a `recent: true` group.
4. Add `--verify` cases: model → rows and group counts; `record` → the recents group is gone; a miss → the
   no-results block and Return clears it; arm needs two Returns and Escape disarms; a `null`/missing
   `shortcut` draws no keycap.
5. Do not gate a release on this component: it is wave 2's chrome work, and `docs/archive/UI-REDESIGN-COVERAGE.md`
   only moves when the surface actually lands.
