# ICON-SET — the icon vocabulary for the Qt shell

Status: **decided and implemented.** The 47-glyph sheet ships as module resources and is wired
through `ui-qt/Icon.qml`: `FerrousButton`/`DockHeaderKey` take `iconName`, `FerrousEmptyState` maps
its MDL2 `glyph` argument internally, and the MDL2 sweep is complete across chrome, docks,
scenes/sources, preview/stats, mixer/controls and dialogs. §1 keeps the 2026-12-05 pre-sweep
measurement as the baseline; `FerrousIcon.qml` (the interim name→MDL2 component) is deleted.

Sources of record, in order: `docs/mockups/ui-chrome.html` §05 (52-glyph sheet),
`docs/archive/UI-REFRESH.md` §3.8 (size ladder, glyph list), `ui-qt/icons/README.md` (40 committed svgs
at the time of the measurement, 47 today; 24-unit grid, 1.7 stroke), `ui-qt/Theme.qml` (the ramp
and the colour tokens).

---

## 1. How icons are drawn today (measured, not assumed)

`Select-String` over `ui-qt/*.qml` on branch `ui/modern-shell`, 2026-12-05:

| Fact | Count |
|---|---|
| QML files that draw an icon | **34** of 70 |
| Glyph reference sites (escaped + literal, one per `\uE###` occurrence) | **90** |
| Distinct Segoe MDL2 codepoints | **47** |
| Distinct non-MDL2 shorthand glyphs drawn as icons (`● ◉ ◆ ★ ♥ ▾ ↑ ↓ ↵ ↺ ⋮`) | **12** |
| Distinct glyph characters in total | **59** |
| Distinct *meanings* those glyphs stand for | **43** (§4) |
| Meanings that render two or more different ways | **15** (§6.1) |
| Glyphs that stand for two or more meanings | **10** (§6.2) |
| Icon files committed as vector (`ui-qt/icons/*.svg`) | 40, **none referenced** |

Three drawing techniques exist, and only one has a vocabulary:

1. **A `Text` in `Theme.iconFont`.** Every call site owns a private-use codepoint
   (`"\uE710"`, or the raw character pasted into the string — see §6.3). This is 100 % of the
   47 MDL2 glyphs.
2. **A `Shape` + `PathSvg`.** Exactly one icon: the source lock, `SourceRow.qml:291-314`, drawn from
   the sheet's 24-unit geometry, scaled to 12, `strokeColor` a Theme token. It proves the sheet's
   paths render in QML — and that a Shape per row is affordable once, not ninety times (§9).
3. **A `Rectangle`.** The live/tally dot: `SceneRow.qml:336-354` draws a 10 px 28 % halo plus a 6 px
   `Theme.live` dot. `Toolbar.qml:350`, `TikTokDock.qml:59` and `TikTokChatDock.qml:73` instead
   spell the same state as `"● REC"`, `"● ON AIR"`, `"● live"`.

No icon is drawn with `Canvas` (the two `Canvas` blocks are the performance graph and the glass
backdrop) and there is no `Icon` component in use: `ui-qt/icons/Icon.qml` exists, is unregistered,
and has no caller (`docs/archive/wip/icons-build/NOTES.md`).

The 47 codepoints are listed in §4; the same meaning already disagrees with itself in 15 places.

## 2. Size rule

Use the Theme ladder. There is no second ramp.

| px | Token | Use |
|---|---|---|
| 12 | `Theme.iconSm` | chevrons, row kind marks, inline status, rail keys |
| 16 | `Theme.iconMd` | **default**: row/rail actions, menu items, palette rows, buttons |
| 20 | `Theme.iconLg` | toolbar, section headers, dialog rail |
| 24 | `Theme.iconXl` | one hero glyph per surface: `FerrousEmptyState` |

Decisions that follow, and two rejections:

- **Integer pixels only, one rung per context.** No 15, no 18, no interpolation. Qt 6.8.3 silently
  drops a fractional `pixelSize` (`Theme.qml:60-61`), so a non-integer size is an invisible bug.
- **14 is not adopted yet.** The vector sheet wants a dense rung for list rows and tray menus, but
  `Theme.qml` has no `iconDense` token (`icons/README.md` §2). Do not pass 14 until the token exists;
  adding the token is a Theme change with its own contract, not an icon change.
- **18 is rejected.** The brief mentioned 18; neither the sheet nor `UI-REFRESH.md` §3.8 has that
  step, the ladder is 12/16/20/24, and 18 on a 24-unit grid with a 1.7 stroke lands on a 1.28 px
  stroke that antialiases unevenly against 16 (1.13) and 20 (1.42). A new step needs a design
  reason, not a fit.
- **An icon is never smaller than 12, and never text-sized.** The grips and reorder keys that are
  drawn today at `fontMicro` 9 (`FiltersDialog.qml:602`) and `fontTable` 11
  (`FiltersPanel.qml:406-434`) are the violations; §6.3 moves them onto 12. `Theme.fontMicro` (9) is
  the floor for text, not a licence for pictograms; `FerrousIcon` clamps to it so the floor is never
  undercut by a bad argument.
- **`FerrousButton` keeps its own 16.** `FerrousButton.glyph` is hard-wired to `Theme.iconMd`
  (`FerrousButton.qml:103`); an icon-only button is 24×24 with a 16 px mark. Do not make the glyph
  size per-call-site on the button — pass a `FerrousIcon` through the button's `contentItem` only
  where a different rung is genuinely needed (none today).

## 3. Colour rule

`tone` is a Theme token, chosen by the caller. `FerrousIcon` has no default semantic colour: an icon
is **structural** until the caller says it reports a state.

| Role | Token | When |
|---|---|---|
| quiet | `Theme.muted` | default for a command icon at rest |
| active | `Theme.text` | hovered, pressed, selected row, current row |
| decorative | `Theme.faint` | an empty-state hero, a disabled action, a read-only mark |
| selected | `Theme.accent` | only where the *selection itself* is the message (current scene, current palette row) |
| live | `Theme.live` / `Theme.rec` | recording or on air. Never `accent` for a tally |
| warning | `Theme.warn` | a degraded state, a destructive confirmation |
| success | `Theme.ok` | a completed save/arm |
| disabled | `Theme.disabledText` | with the control's own 40 % `disabledOpacity`, once — not both dimmed twice |

Rules:

- **No raw hex at a call site.** `FerrousButton.qml:114` still carries `"#120306"` for ink on the
  danger fill; that is a button-ink bug outside this vocabulary and must not be copied into icons.
- **No opacity to fake a tone.** `opacity: 0.6` on an icon is a colour the theme cannot audit; use
  `Theme.faint` or the owner's disabled opacity.
- **Semantic colour is for state, not for emphasis.** A "Delete" icon is `muted` until hover; a
  warning triangle is `warn` always. Broadcast's accent *is* the tally red, so an accent-coloured
  command icon reads as on air — the same reason `Theme.focusRing` avoids accent there
  (`Theme.qml:459-461`).
- **One tone per icon.** The set is monochrome by construction (`fill="none"`,
  `stroke="currentColor"`, `icons/README.md` §1); two-tone status glyphs are not in the language.
- **The live dot is not an icon colour decision.** It fills, and filling is reserved for the tally
  (§8).

## 4. The vocabulary

43 names. `name` is the identifier a call site writes; it is deliberately the **kebab-case asset name**
from `ui-qt/icons/manifest.json` where one exists, so registering the vector sheet is a rename-free
swap. Names that the sheet does not have yet are marked in the last column.

`glyph` is the MDL2 codepoint that renders that meaning today; it is a stop-gap, not the target.
`(unverified)` means no file in the repo documents the codepoint's shape — it renders *something*,
but the mapping was taken from the call site, not from a glyph chart.

### Transport and live

| name | meaning | glyph today | used by | asset |
|---|---|---|---|---|
| `record` | start/stop recording | `E7C8` | `ControlsPanel` record row, palette | `record.svg` |
| `replay` | replay buffer / save the last clip | `E81C` | `ControlsPanel` replay row | `replay.svg` |
| `play` | play a pad, run a stinger | `E768` | `PadEditor`, transition kinds | `play.svg` |
| `stream` | go live / end the stream | `E93E` | `ControlsPanel` destination | **design only** |

### Status

| name | meaning | glyph today | used by | asset |
|---|---|---|---|---|
| `check` | confirmed, step done, pre-flight passes | `E73E` | `FerrousCheck`, `FerrousMenuItem`, `ToastHost`, `FirstRunDialog`, palette | `check.svg` |
| `warning` | degraded or refused | `E7BA` | `ControlsPanel` note, `MultiviewPanel`, `ToastHost`, `FirstRunDialog`, `TransitionEditor`, `TikTok*` | `warning.svg` |
| `info` | "what is this" affordance | `E946` | `SettingsDialog` schema, `PerformancePanel` | `info.svg` |
| `diagnostics` | open/save diagnostics | `E946` (**collision**, §6.2) | `StatusBar`, palette, every empty-state action | **none** |

### Actions and chrome

| name | meaning | glyph today | used by | asset |
|---|---|---|---|---|
| `plus` | add: scene, source, pad, filter, binding | `E710` | `DockRail`, `ScenesPanel`, `SoundboardPanel`, `FiltersDialog` | `plus.svg` |
| `minus` | remove the selected row | `E738` | `DockRail` remove | **none** |
| `close` | dismiss a panel, chip, dialog | `E711` | `DockRail`, `FerrousDialog`, `SettingsDialog`, `PadEditor`, `ToastHost`, `FiltersDialog` | `close.svg` |
| `edit` | rename a row, enter edit mode, options | `E70F` | `DockRail`, `SoundboardPanel`, `SoundboardPad` | **none** |
| `more` | overflow menu (horizontal dots) | `E712` | `DockRail` panel menu, `Toolbar` | **none** |
| `search` | find / command palette | `E721` | `Toolbar` entry, `CommandPalette` | `search.svg` |
| `refresh` | re-read, re-scan | `E72C` | `SourceField`, `StatusBar` | `refresh.svg` |
| `filter` | the filter chain | `E71C` (never drawn; the toggle uses `E7E8`) | `FiltersDialog` | `filter.svg` |
| `power` | bypass / enable one filter | `E7E8` | `FiltersDialog` key | **none** |
| `scissors` | cut, trim | `E8C6` | `TransitionEditor` cut | `scissors.svg` |
| `settings` | options, devices | `E713` | palette, `DockRail.editGlyph` in `MixerPanel`/`StatsPanel` | `settings.svg` |
| `save` | persist a layout/document | `E74E` | palette | **design only** |
| `restore` | bring back the last layout | `E777` (unverified) | palette | **none** |
| `reset` | back to schema/defaults | `E7A7` (unverified) | palette | **none** |
| `import` | bring in from elsewhere (OBS) | `E896` (unverified) | palette | **design only** |
| `colour` | appearance, theme, colour transition | `E790` | palette (appearance + 3 themes), `TransitionEditor` fade-to-colour | **design only** |
| `gauge` | setup and benchmark | `E9D9` (unverified) | palette | **none** |
| `layout` | show/hide a dock | `E8A1` (unverified) | palette | **none** |

### State and toggles

| name | meaning | glyph today | used by | asset |
|---|---|---|---|---|
| `eye` | visible / "view" | `E7B3` | `SourceRow` visibility | `eye.svg` |
| `eye-off` | hidden | `E7B4` | `SourceRow` visibility | `eye-off.svg` |
| `lock` | locked transform | `E72E` | `TransitionEditor`; `SourceRow` draws the same shape as a `Shape` with no codepoint (§9) | `lock.svg` |

### Navigation

| name | meaning | glyph today | used by | asset |
|---|---|---|---|---|
| `chevron-down` | expanded | `E70D` | `SourceRow`, `FerrousCombo` | `chevron-down.svg` |
| `chevron-up` | move earlier / collapsed-up | `E70E` | reorder keys (**drawn as `↑` text**) | **none** |
| `chevron-right` | collapsed | `E76C` | `SourceRow` | `chevron-right.svg` |

### Sources and media

| name | meaning | glyph today | used by | asset |
|---|---|---|---|---|
| `camera` | camera source | `E722` | `SourceRow` kind | `camera.svg` |
| `vcam` | virtual-camera output | `E714` | `ControlsPanel` vcam row | `vcam.svg` |
| `display` | display/window/game capture | `E7F4` | `SourceRow` kind | `display.svg` |
| `microphone` | audio input | `E720` | `SourceRow` kind | `microphone.svg` |
| `speaker` | audio output, mixer, soundboard | `E8D6` | `MixerPanel`, `SoundboardPanel` | `speaker.svg` |
| `browser` | browser source | `E774` | `SourceRow` kind | **design only** |
| `link` | Ferrous Link | `E71B` | `SourceRow` kind, `LinkPanel` empty | `link.svg` |
| `source` | any other source; "nothing selected" | `E8B7` (**collision**, §6.2) | `SourceRow` fallback, `PropertiesPanel`, `SourcesPanel` | **none** |
| `scene` | a scene | `E8A5` (**two glyphs today**) | `SceneRow` thumb, `ScenesPanel` empty, palette (`E8B9`) | `scene.svg` |
| `chat` | chat dock, message kinds | `E8BD` | `TikTokChatDock` empty | **none** |
| `transition` | a scene transition (one for all kinds) | `E81E` | `TransitionEditor` column | `transition.svg` |

Read the `asset` column as the wiring cost: **26 of 43 names have a committed svg**, 5 more exist in
the design sheet but not as files, and **12 have neither** (minus, edit, more, power, diagnostics,
source, chat, restore, reset, layout, gauge, chevron-up).

## 5. Name rules

- Kebab-case, named after the **meaning**, never the codepoint, never the supplier, never the colour
  (`icons/README.md` §1). `chevron-down`, not `E70D` and not `arrow1`.
- `-off` is the inert state of the same glyph (`eye-off`), not a second noun.
- One name, one meaning. If a call site needs "save the last replay clip", that is `replay` plus a
  word — not a new `replay-save` name until the sheet draws one.
- The shell's own word wins over the sheet's when both exist and differ (`vcam` over
  `virtual-camera`, `refresh` over `sync`) — that precedent is already set in `icons/README.md` §3.
- `colour` keeps the sheet's spelling because the asset name has to match the sheet and the manifest
  byte for byte. If that is unacceptable, rename the asset and this row in the same change.

## 6. Mismatches found

### 6.1 One meaning, several renderings (15)

| Meaning | Renderings today | Where |
|---|---|---|
| record armed | `E7C8` · `"● REC"` (U+25CF) | `ControlsPanel` · `Toolbar` |
| stream | `E93E` · `E702` | `ControlsPanel` · palette |
| scene | `E8A5` · `E8B9` | `SceneRow`/`ScenesPanel` · palette |
| camera | `E722` (source) · `E714` (vcam) | `SourceRow` · `ControlsPanel` |
| edit | `E70F` · `E713` (gear in the same slot) | `DockRail` default · `MixerPanel`/`StatsPanel` |
| add | `E710` · `"+ "` text | rail/panels · `HotkeyListField`, `MultiviewPanel` |
| close | `E711` · `"x"` · `"×"` (U+00D7) | dialogs · `FiltersPanel`, `MultiviewPanel` · `PreviewPanel`, `TikTokChatDock` |
| menu | `E712` · `"⋯"` (U+22EF) | `DockRail`, `Toolbar` · prose/affordance |
| grip | `"⋮⋮"` (U+22EE, 9 px mono) · `grip.svg` | `FiltersDialog` · unregistered |
| reorder | `"↑"`/`"↓"` text (11 px) · — | `FiltersPanel`, `FilterParamRow` |
| warning | `E7BA` escaped · `E7BA` as a literal character | most files · `ToastHost` |
| check | `E73E` escaped · `E73E` literal | most files · `FerrousMenuItem`, `ToastHost` |
| search | `E721` escaped · `E721` literal | `CommandPalette` · `Toolbar` |
| menu glyph | `E712` escaped · `E712` literal | `DockRail` · `Toolbar` |
| transition | 8 glyphs in one column (`E8C6 E706 E790 E72A E7C2 E768 E81E E7A1`) | `TransitionEditor` |

The four escaped/literal pairs are the same codepoint written two ways; they are a hygiene failure,
not a design one — a literal PUA character in a source file is invisible in review and fragile in a
copy-paste.

### 6.2 One glyph, several meanings (10)

| Glyph | Meanings | Where |
|---|---|---|
| `E946` | info · diagnostics · "no data" hero · schema tooltip | `SettingsDialog`, `PerformancePanel`, `StatusBar`, palette, `FerrousEmptyState` default |
| `E8B7` | generic source · folder · "nothing selected" | `SourceRow`, `SourcesPanel`, `PropertiesPanel` |
| `E8A5` | scene thumbnail · empty-state picture | `SceneRow`, `ScenesPanel` |
| `E713` | settings · "audio devices" (edit slot) | palette · `MixerPanel`, `StatsPanel` |
| `E714` | vcam · "video camera" | `ControlsPanel` (the only caller) |
| `E790` | appearance · three theme commands · fade-to-colour | palette · `TransitionEditor` |
| `E73E` | checkmark · pre-flight command · step-done | `FerrousCheck` · palette · `FirstRunDialog` |
| `E7B3` | source visible · "no preview yet" hero | `SourceRow` · `PreviewPanel` |
| `E768` | play a pad · stinger transition | `PadEditor` · `TransitionEditor` |
| `E81E` | layers · matte transition | `TransitionEditor` (the only caller) |

Two of these are outright wrong rather than ambiguous: `PreviewPanel` uses "eye = visible" as the
"no preview" hero, and `PropertiesPanel` uses "folder" for "nothing selected". Both should be
`display`/`source` respectively once the names exist.

### 6.3 Drawn, but not as an icon

| Thing | How it is drawn | Decision |
|---|---|---|
| live / tally | 6 px dot + 28 % halo (`SceneRow`), or `"●"` in a label (`Toolbar`, `TikTok*`, `SettingsDialog`) | `live` is a **shape token**, not a vocabulary name (§8) |
| drag grip | `"⋮⋮"` mono 9 px (`FiltersDialog`) | use `grip.svg` at `iconSm` when wired |
| reorder | `"↑"`/`"↓"` in a compact button (`FiltersPanel`) | `chevron-up`/`chevron-down` at `iconSm` |
| key hints | `"↵"`, `"↑↓"`, `"Esc"` in mono (`CommandPalette`, help rows) | **not icons** — keep as the mono keycap text that already exists |
| prose arrows | `→` in help copy ("View → Settings") | **not icons** — typography |
| spinner | ring + rotating dot (`FerrousEmptyState:52-79`) | a state, not a glyph; keep, it respects `reduceMotion` |

## 7. What to add to the vector sheet (in this order)

1. **`edit`, `more`, `minus`** — `DockRail` is the first component to be wired and its four actions
   are add / remove / edit / menu; three of those have no asset. Nothing else can ship before this.
2. **`source`** — the generic kind mark and the "nothing selected" hero. Today it is a folder.
3. **`chevron-up`** — reorder keys, currently `↑` at 11 px.
4. **`chat`, `diagnostics`, `power`, `layout`, `gauge`, `restore`, `reset`** — each has exactly one
   caller today, so they can follow their panel.
5. **`browser`, `stream`, `save`, `import`, `colour`** — already drawn in `ui-chrome.html` §05; port
   them with the same 24/1.7/round rules (`icons/README.md` §7).

Until at least (1) lands, `FerrousIcon` must stay on MDL2. That is the whole reason it is a table of
codepoints and not a table of paths.

## 8. The live dot is not an icon

`live` never appears in the vocabulary because it is not a line drawing: it is the one fill in the
language (`icons/README.md` §4). Rules:

- A tally is a **dot shape** (`Theme.live`, 6 px inside a 10 px 28 % halo) or a **filled key**
  (the armed control fills as a block). It is not `●` inside a text label — that inherits the label's
  font size and line height and lands at 9/10/12 px depending on the call site, which is exactly the
  bug in `SettingsDialog` (9 px), `Toolbar` (12 px) and `TikTokDock` (12 px).
- The armed `record` glyph is the sheet's `record` with its centre circle filled — a separate asset,
  not a property (`icons/README.md` §4). Not in this lane.
- A status **word** carries the state for screen readers; the dot is `Accessible.ignored`.

## 9. Why `FerrousIcon` draws text and not the sheet's paths

`SourceRow` already draws one sheet glyph as a `Shape` + `PathSvg` (the lock). It could be
generalised, and the task asked for a vector approach — but not at the cost of the GPU budget:

- **A `Text` glyph is a cached font atlas.** Ninety of them across a live panel cost nothing after
  the first rasterisation.
- **A `Shape` is a per-item triangulation and upload.** `SourceRow` trades ~7 drawables for 1 on a
  row that repeated 20 times, and that was justified once (`docs/GPU-BUDGET.md`,
  `docs/wip/*/NOTES.md`). Replacing all 90 call sites with Shapes is a GPU regression with no
  product decision behind it.
- **The sheet's destination is a texture, not a Shape.** `icons/Icon.qml` loads a pre-tinted svg as
  an `Image`; that is one image node, the same class of cost as the text it replaces, and the tint is
  baked at build time so there is no shader (`icons/README.md` §5, `docs/archive/wip/icons-build/NOTES.md`).
- The svgs are also not directly convertible to one `PathSvg` each: `record` is two `<circle>`s,
  `lock` is a `<rect>` plus a `<path>`, `eye-off` is four `<path>`s.

So: **text now, image later, Shape never** (except for the one lock until it is wired).

## 10. Component contract — `ui-qt/FerrousIcon.qml`

> **Superseded (2026-12-06).** The vector sheet is registered and the shell calls `ui-qt/Icon.qml`
> directly; `FerrousIcon.qml` is deleted. The contract below is kept as the design record.

```qml
FerrousIcon { name: "record"; size: Theme.iconMd; tone: Theme.live }
```

| Property | Type | Default | Meaning |
|---|---|---|---|
| `name` | string | `""` | a name from §4; the only thing a call site should pass |
| `size` | int | `Theme.iconMd` | a rung of §2, in pixels; clamped to `Theme.fontMicro` below |
| `tone` | color | `Theme.muted` | a Theme token; §3 says which one |
| `glyph` | string | `""` | escape hatch: a raw MDL2 codepoint, for a name that is not in §4 yet |
| `resolvedGlyph` | string | read-only | what is drawn; `""` means "no glyph for this name" |
| `known` | bool | read-only | `false` when `name` is set but absent from the table |
| `pixelSize` | int | read-only | the integer actually given to the font |

- **Self-contained**: `import QtQuick` only, no asset, no path, no C++.
- **Token-based**: `Theme.iconMd`, `Theme.muted`, `Theme.iconFont`, `Theme.fontMicro`. No raw hex.
- **Decorative**: `Accessible.ignored: true`, matching every existing glyph. The control around it
  carries `Accessible.name`; a screen reader never hears "private use character".
- **No animation, no effect, no behaviour** — one `Text`, no `Behavior`, no `MultiEffect`, no shader.
- **Inert**: registered so `import FerrousShell; FerrousIcon {}` resolves, but no file instantiates
  it. `CMakeLists.txt` gains exactly one line in `FERROUS_QML_FILES`, because the shell's module is
  compiled from that list and a file outside it is not a type (`ui-qt/CMakeLists.txt:130-200`).
  No other build change: `FerrousIcon` needs no resource, no `qmldir` edit and no payload entry.
- **An unknown name is loud, once per instance.** It draws nothing and `console.warn`s with the doc
  name; the zero-QML-warnings evidence gate turns a typo into a review failure instead of a tofu
  box. Same policy as `icons/Icon.qml:90-97`.

The component is **not** a long-term name. When the vector sheet is registered, its body becomes
`Image { source: ... }` (or `Icon {}`) and the `name` a call site already passes is the same string —
`FerrousIcon` is the stable interface, `icons/Icon.qml` is the implementation detail. Do not wire
both.

## 11. Wiring order for the tail (executed; kept as the record)

1. `DockRail` (add/remove/edit/menu) — needs `plus`, `minus`, `edit`, `more`; three assets missing.
2. `FerrousButton.glyph` — the single choke point for every icon-only button; keep the property,
   render `FerrousIcon { name }` inside `contentItem` when the call site passes a name.
3. `SourceRow` (kind, chevron, eye, lock) — the widest panel surface and the most collisions.
4. `FerrousEmptyState.glyph` → `name`, then the six panels that pass a borrowed glyph.
5. Palette (`Main.paletteEntries`) — 12 codepoints in one function; the cheapest place to prove the
   table is complete.

Each step is a call-site edit that must keep the glyph it draws today until the asset exists, so no
step changes a pixel by accident.
