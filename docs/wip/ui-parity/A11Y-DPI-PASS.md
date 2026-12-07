# Accessibility / DPI pass — the ui-parity features (L8)

Owner directive 2026-12-07: the batch L1–L7 features had to clear the same bar as `docs/A11Y-GAPS.md`
before the merge gate. This note records what was audited, what changed, the measured contrast
numbers, and what is still open. Nothing here was built, launched or screen-read by this lane: the
only automated check was a QML parse (`qmlformat` from Qt 6.8.3, exit 0 on every edited file) and
targeted WCAG 2.1 arithmetic over the `Theme.qml` tokens. A skip is not a pass.

## Scope

Files edited (each is in this pass's allow-list):

- `ui-qt/PreviewPanel.qml` — Studio mode chip, preview-scene combo, Fade (wedge + pane), Snapshot,
  Safe area / Grid chips, prevbar geometry, studio pane, rate readout.
- `ui-qt/SettingsDialog.qml` — search field + result rows, footer Restore defaults / Revert / Apply,
  validation-error keys, staged-change rows and their per-row Revert, Revert all.
- `ui-qt/MixerPanel.qml` — master gain chip, `M` and `◉` keys, LIMITER row, LUFS boxes, devices and
  loudness chips, master-block row heights.
- `ui-qt/StatsPanel.qml` — compact readout lines (ENCODE / COMPOSE / DROPPED / VRAM / GPU / CPU).
- `ui-qt/MultiviewPanel.qml` — grid presets and menu key, `+ Projector`, Close all, Defaults,
  projector card fields/keys, tile scene/fit/ID fields, tile menu key.
- `ui-qt/ProjectorWindow.qml` — window surface, context menu, no-signal notice.
- `ui-qt/TransitionEditor.qml` — Preview chips (`next switch`, `GPU mix`), preview readout, colour
  swatch, chip metrics.
- `ui-qt/SceneTransitionDialog.qml` — Apply, scrollable body.
- `ui-qt/ObsImportDialog.qml` — Import collection, Clear preview, Scan/Browse, Apply profile,
  Show skipped, warnings list.
- `ui-qt/ObsPropertyForm.qml` — Refresh, Browse…, Choose….
- `ui-qt/FiltersPanel.qml` — grid preset/Add filter/Presets keys, reorder grip.
- `ui-qt/FilterParamRow.qml` — reset glyph, colour swatch, text/boolean cells.
- `ui-qt/TikTokDock.qml` — account card, Check / Sign out / Open page, Go LIVE, category list,
  body scroller, body pill/metric heights.
- `ui-qt/TikTokChatDock.qml` — chat row pitch, kind chip, meta cell, pills.

Audited with no change needed: `ui-qt/SourcePicker.qml` (already names the dialog, filter field, list,
decorations and both warning surfaces; Up/Down/Home/End/Enter path), `ui-qt/LinkPanel.qml` (scroll
pane is a named stop with Page keys; Reset is per-receiver named; the legend carries words as well as
colour), `ui-qt/PerformancePanel.qml` (no interactive control; the pane is the only stop),
`ui-qt/projectorwindow.cpp/.h` (no chrome drawn in C++; the QQuickWindow chrome lives in
`ProjectorWindow.qml`).

## 1. Names, roles, focus, keys

| Surface | Role / name | Focus ring | Keyboard |
|---|---|---|---|
| Studio mode chip | Button + "Studio mode", description now says off→on and on→off | **kit gap, see §4** | Return/Space (`FerrousChip`) |
| Preview scene combo | ComboBox + "Preview scene"; the disabled reason is the engine's own string | accent border (`FerrousCombo`) | arrows, Return, type-ahead |
| Fade (studio pane) | Button + "Fade the preview to program" + why it is disabled (off / unavailable / recovering) | 2 px outside the plate | Return/Space |
| Fade (vertical wedge) | name added ("Fade the preview to program"); description says Studio Mode is off | ring drawn, key disabled | — (disabled with a spoken reason) |
| Snapshot chip | Button + "Save a snapshot of the program" + where the PNG lands | **kit gap, see §4** | Return/Space |
| Safe area / Grid chips | Button + names; checked state exposed | **kit gap, see §4** | Return/Space |
| Rate readout | StaticText "Program 60.0 frames per second, 14.2 Mbps"; not a stop | n/a | n/a |
| Settings search | TextField + "Search settings" + what it matches | accent border (`FerrousField`) | typing, Escape |
| Settings search result row | **was a pointer-only Rectangle**; now Button "Show <field> in <tab>", description = group / schema path, ring, row height scales | 2 px ring | Return / keypad Enter / Space |
| Settings error path (footer) | **was a mouse-only Text**; now Button "Show the setting with the error: <path>", description = the error, ring | 2 px ring | Return / Enter / Space |
| Restore defaults / Revert / Apply | names + descriptions that say the disabled reason ("No staged changes", "N values are invalid") | kit ring | Return/Space |
| Staged change row | diff line now speaks "Was X, now Y" (the arrow is not the only cue); each Revert is "Revert <field>" with "returns to <old>" | kit ring | Return/Space |
| Revert all | name + "N change(s) will be discarded" / "No staged changes to revert" | kit ring | Return/Space |
| Staged rail scroll | Pane "Staged changes" | — (pane) | Page Up/Down, Home/End |
| Master gain chip | "Master gain <value>" + meaning; says when the ABI is missing | **kit gap, see §4** | Return/Space |
| Master `M` key | "Mute master" / "Unmute master" + what muting does | focus border (`MasterKey`) | Return/Space, screen-reader press |
| Master `◉` monitor key | "Master monitoring: <state>" + cycles off → monitor only → monitor + output, post-mix bus, channel keys untouched | focus border | Return/Space, press action |
| LIMITER row | ProgressBar "Master limiter", description "Ceiling −0.8 dB, gain reduction X" (Qt 6.8's attached type has no value interface) | not a stop (readout) | n/a |
| Devices / loudness chips | "Audio devices" + switch semantics; "Master integrated loudness <value>" | **kit gap, see §4** | Return/Space |
| Stats compact line | one StaticText per line ("ENCODE 4.2 ms") instead of three fragments; children ignored | n/a | n/a |
| Grid preset buttons | name + disabled reason ("1+5 needs the irregular-grid planner") | kit ring | Return/Space |
| `Grid ▾` / `Defaults` / `+ Projector` | names + descriptions, each with the disabled reason | kit ring | Return/Space |
| Projector card target / scene / id / display | "Projector N target|scene|id|display" + what each accepts | kit focus | ComboBox/TextField keys |
| Projector x / y / w / h | **were unnamed stops** (bare "x"/"y"); now "Projector N window x|y|width|height" | field edge (`SettingsDragSpin`) | Up/Down, type |
| Projector Fullscreen/Window | name with the current mode; description says what activation does | kit ring | Return/Space |
| Projector Open/Close | name + description that carries the **refusal reason** and the N-window cap | kit ring | Return/Space |
| Projector Remove | name + "deletes the target and closes the window" | kit ring | Return/Space |
| Projector card FULL/WIN tag | decorative, `Accessible.ignored` (the key and the state row say it) | n/a | n/a |
| Tile scene / fit / label | names ("Tile N scene|fit|label overlay") | kit focus | combo/field keys |
| Tile ⋯ key | Return/keypad Enter added beside Space | ring via focus text + key | Space/Return/Enter |
| Projector window surface | Pane "Projector N program output" + live/no-signal description | n/a | Esc leaves fullscreen/closes, Ctrl+W closes |
| Projector window menu | Button surface: press action opens the menu; **`Menu` and `Shift+F10` shortcuts added**, description says so | n/a | Menu / Shift+F10, arrows, Enter |
| Projector menu "Fullscreen" | disabled reason ("the configured display N is gone") | n/a | menu keys |
| Transition `next switch` / `GPU mix` chips | names that carry the state ("A cut runs no mix pass") | n/a (status) | n/a |
| Transition preview readout | StaticText "Next switch: …" | n/a | n/a |
| Transition fade colour swatch | pointer duplicate of `Pick…`; marked ignored so it is not an unnamed second target | n/a | `Pick…` button |
| Scene transition Apply | name + "Nothing to apply: the transition has not changed" | kit ring | Return |
| Scene transition body | Pane "Transition settings" (**could not be scrolled from the keyboard before**) | — | Page Up/Down, Home/End |
| OBS Import collection / Clear preview / Scan / Browse / Apply profile / Show skipped | names + a description per disabled branch (service down / busy / no report / report mode / no profile / engine not ready / nothing skipped) | kit ring | Return/Space |
| OBS Refresh / Browse… / Choose… | names retained; descriptions added (busy / read-only in the plugin schema) | kit ring | Return/Space |
| Filter reorder grip | **role added** (Button) + "Alt+Up/Down moves, Space opens"; ring added | 2 px ring | Alt+↑/↓, Space/Return |
| Filter + Filter / Presets / empty-state Add filter | disabled reason ("the chain is full at N") | kit ring | Return/Space |
| Filter param reset glyph | **was a 12 px unnamed, unfocusable tap target**; now 24 px, Button, ring, Return/Enter/Space, "Sets the field back to <default>" | 2 px ring | Return/Enter/Space |
| Filter param colour swatch | **was pointer-only**; now Button "Choose <param>", ring | 2 px ring | Return/Enter/Space |
| Filter param text / boolean cell | name = the row label ("On"/"Off" no longer the only name) | field/checkbox ring | standard |
| TikTok Check / Sign out / Open page | names say the object ("Check the TikTok account" …) | kit ring | Return/Space |
| TikTok Go LIVE | name + the disabled reason (`phase.goLiveReason` or "not signed in / not live-capable") | kit ring | Return/Space |
| TikTok category list | **was pointer-only**; now List with a name, description, current-row highlight, Up/Down/Home/End, Return/Enter/Space | current-row wash | list keys |
| TikTok body | Pane "TikTok LIVE settings" (body scrolls) | — | Page Up/Down, Home/End |
| Chat gifts-only filter | name + on/off description (already present) | kit ring | Return/Space |

Decorative/complete-by-context elements that now say `Accessible.ignored`: the projector FULL/WIN
tag, the fade-colour swatch, the search-result row's two text lines (the row itself speaks), the
compact stats line fragments, the transition chip glyphs (labels stay), the LIMITER labels (the
ProgressBar speaks).

Unnamed stops found by the sweep of the same files and fixed while there: the Multiview `MAX` spin
("Maximum label characters"), the label-position combo ("Label position"), the tile-size/columns and
rows spins ("Columns"/"Rows", carrying the Auto-grid refusal in the name because
`SettingsDragSpin` has no description slot), `− Last` ("Remove the last tile"), the transition hex
field / Direction / Matte layout / Wipe map combos, the filters preset combo ("Filter preset"), the
Settings preset combo ("Settings preset") and the `Presets ▾` toggle (whose glyph was part of its
name). Their `+ Tile`, `− Last`, preset and Auto-grid controls also gained the disabled reason, and
the Auto-grid words ("the two fields are disabled while it is on") stay visible.

## 2. Contrast (WCAG 2.1, token arithmetic)

Measured on the exact fills the new surfaces paint (Graphite / Studio Glass / Broadcast). AA text is
4.5:1; a UI component's edge is 3:1.

| pair (new surface) | Graphite | Glass | Broadcast |
|---|---|---|---|
| `faint` "LIMITER" on the master block `mockMaster` #0d1019 | 5.21 | 5.52 | 5.56 |
| `text` ceiling value on `mockMaster` | 17.73 | 16.45 | 19.00 |
| limiter bar wash `mockWarn` → `mockLive` on `mockWell` #05070d (non-text, 3:1) | 12.37 / 6.27 | 12.37 / 6.27 | 12.37 / 6.27 |
| staged diff old→new `faint` on `surface` | 5.09 | 4.59 | 4.87 |
| projector status `muted` on the chip's own 11 % wash | 6.39 | 5.77 | 5.11 |
| projector status `ok` / `warn` on the same wash | 8.47 / 11.35 | 9.21 / 6.23 | 9.82 / 7.93 |
| `accent` ink on a chip's 15 % accent fill (Studio mode ON, loudness, Safe/Grid checked) | 5.14 | 5.47 | **4.47** |
| `faint` **was** the CLOSED projector chip ink on its 11 % wash | **4.46** | **3.96** | **4.18** |
| `clipInk` on the clip chip's 12 % wash (Mixer header) | 9.01 | 9.01 | 9.01 |
| `muted` on a hovered `surface` (row hover, not new but re-checked) | 8.45 | 5.77 | 5.89 |

Fix applied: the Multiview projector status chip's CLOSED state moves from `faint` (4.46 / 3.96 /
4.18 on its own wash — failing in every shell) to `muted`, which clears AA on that wash in all three
(6.39 / 5.77 / 5.11). The Broadcast lit-chip pair (4.47:1) is
0.03 under the floor and belongs to `FerrousChip` — see §4.

## 3. Text size / DPI (200 %, 125–150 % display)

Every text-bearing fixed height touched by this batch now follows `Theme.scaled()` (or
`Math.max(old, Theme.scaled(old))`, so the 100 % geometry is unchanged) and labels keep an elide or
wrap:

- Preview prevbar: the four chips moved into a `Flow` inside the same `RowLayout`. The flow takes the
  slack the old spacer held, so at 100 % the chips and the right-aligned rate chip sit exactly where
  they did, and at 200 % the chips wrap onto a second line instead of running under the rate chip
  (~650 px of chips + rate at 200 %).
- Studio pane / wedge Fade keys: `Theme.scaled(24)` (the 20 px `fontMeta` label no longer elides).
- Mixer master block: top row and keys row `max(22, scaled(22))` (the gain chip and the 22 px keys are
  themselves `scaled(22)`, so a fixed row let them overlap the meter), LUFS row and boxes
  `max(34, scaled(34))`, LIMITER row `max(13, scaled(13))`.
- Stats compact readouts are single-line and elide-free (no fixed heights).
- Multiview projector card grows with its content already (`implicitHeight` from the column); the
  tile rows stay one line with elided fields.
- Settings: search result rows `max(40, scaled(40))`; the staged rail scrolls; the rail tabs already
  elide.
- Scene transition dialog: body is a keyboard-scrollable Flickable.
- Transition editor chips `scaled(16)`.
- OBS import: warning list `max(88, scaled(88))`, profile note `max(30, scaled(30))`.
- TikTok: account card `max(46, …)`, body pills/metrics scale, chat rows got a `rowPitch`
  `max(60, scaled(60))` with the title/message/meta heights scaled with it (two 13 px lines used to
  clip in a fixed 60 px row at 200 %).

## 4. Found outside this pass's allow-list (needs its own edit)

`ui-qt/FerrousChip.qml` is shared kit and is the one blocker left in this batch:

1. **No visible focus ring.** The chip is `activeFocusOnTab: true` with Return/Space and
   `Accessible.role/name/checked`, but a `Rectangle` draws no `visualFocus` treatment. Every chip in
   the new surfaces is an unnamed (for sighted keyboard users) Tab stop: Studio mode, Safe area,
   Grid, Snapshot, master gain, Devices, master loudness (and any chip added later). Suggested fix,
   matching `FerrousButton`:
   ```qml
   Rectangle {
       anchors.fill: parent
       anchors.margins: -(Theme.focusWidth + Theme.space1)   // 4 px; implicitWidth/Height keep layout
       radius: Theme.pill(height)
       color: "transparent"
       border.width: Theme.focusWidth
       border.color: Theme.focusRing
       visible: chip.activeFocus
   }
   ```
   (A chip sits inside a `RowLayout`/`Flow`, so the ring must not be in the child geometry; margins
   keep it out of layout. `activeFocus` also covers a mouse click, which is what `FerrousChip`
   always drew for hover/press; switching to a keyboard-only reason needs a `focusReason` guard if
   the kit wants one.)
2. **Broadcast lit-chip ink is 4.47:1.** `checked || tone === "acc"` paints `Theme.accent` ink on an
   accent-15 % fill; in Broadcast that is `#ff3b30` on `#371a1a` = 4.47:1 (0.03 under AA at 10 px
   DemiBold). `Theme.text` on the same fill is 15.85:1. Same file, one ternary.
3. Latent: `tone: "live"` paints white on `mockLive` #ff4d6d = **3.21:1**. No call site uses it
   today (the toolbar REC pill is `FerrousButton.liveChip` with dark ink), but the next chip that
   does will fail; it should use `Theme.accentInk`/dark ink like the button.

## 5. Residual risks (stated, not hidden)

- **Not run**: no build, no `--verify`, no 125/150/200 % capture, no NVDA/Narrator. The parse is the
  only mechanical check; every focus/name claim above is source review.
- **Mixer master block at 200 % text** in the default ~140 px band: the rows now need 167 px
  (12 margins + 44 top + 9 meter + 12 fader + 26 limiter + 44 keys + 20 gaps). Short of a taller
  band (drag the splitter, the documented 150 % workaround) the last row clips. The alternative —
  dropping the keys row — would trade a clipped control for a missing one, so the block keeps its
  order and the overflow is recorded.
- **`PGM` corner tag** (`Theme.mockTag` #5f6a7a over live video) is below the text floor and stays
  below it: the owner's 1:1 mockup parity keeps the literal, and the tag is chrome over video (the
  program pane already exposes "Program preview"). `PVW` uses `mockWarn` and is legible.
- **Chat row Copy/Hide** appear on hover only (pre-existing): they are named and focusable once
  visible, but a keyboard user cannot reveal them without pointer hover. Not changed here because it
  is a pointer-affordance design decision in `TikTokChatDock`, not a name/focus omission.
- **Hover-only tooltips** remain the only place for several *non-disabled* confirmations; every
  disabled key in this batch now repeats its reason in `Accessible.description`, but the reverse
  (tooltip-only for enabled keys) is unchanged.
- The Settings rail (210 px) and staged rail (250 px) are fixed widths. Labels elide, the tabs stay
  on one line, and the staged rail scrolls; at 200 % the field pane keeps its width because the
  dialog clamps to the work area instead.
- `FerrousCheck` has no explicit `Accessible.role`, relying on `CheckBox`'s stock role; verified in
  the running shell is still owner work.
- Two new pane stops (Settings staged rail, Scene transition body) and the two TikTok scroll stops
  change the Tab chain. They are named; the measured 140-stop map in `docs/VALIDATION.md` is a
  result, not an assertion, but it should be re-measured with the batch.
