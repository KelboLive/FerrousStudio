# Ferrous Studio icon set (Qt shell)

**Status: groundwork. These files are inert.** Nothing in this directory is imported, registered,
compiled or copied by `CMakeLists.txt`, `Main.qml` or any other file, and nothing here changes the
running shell. The svgs replace the Segoe MDL2 glyphs the Qt shell draws today (`Theme.iconFont`,
`FerrousButton.glyph`, `DockRail`), but the swap is a later task.

The language is defined in `docs/mockups/ui-chrome.html` §05 (the icon sheet) and the size ladder in
`docs/UI-REFRESH.md` §3.8. This directory is the implementation of that sheet: 40 glyphs, one
`Icon.qml`, a manifest, and the tint step the sheet did not have to solve.

```
ui-qt/icons/
  *.svg                 40 sources, 24 viewBox, stroked with currentColor
  Icon.qml              the component (not registered)
  manifest.json         name -> description, for previews and the CMake resource list
  generate-tinted.ps1   the colour step (-Check also lints this directory)
```

---

## 1. Drawing rules

Every file is one `<svg>` and nothing else:

| Rule | Value | Why |
|---|---|---|
| viewBox | `0 0 24 24` | one grid for every glyph; the sheet's 24 |
| stroke width | `1.7` | the sheet's weight. It does **not** get thicker at 12 px to fake weight |
| caps and joins | `round` / `round` | the sheet's line language; keeps 12 px from looking cut |
| fill | `none` everywhere | see §4 — only a state dot may fill, and it is a separate generated variant |
| colour | `stroke="currentColor"` | the asset carries no colour of its own (§5 explains how it becomes a real colour) |
| safe area | 2.5 px minimum from the edge (2.84 in practice) | half a 1.7 stroke plus a round cap must not clip |
| root attributes | `width="24" height="24"` plus the five above | a fixed intrinsic size for previews; `Icon.qml` overrides it with `sourceSize` |

Geometry is on whole or half units wherever the shape allows (2.5, 5.5, 9.5, 12), so a 16 px and a
24 px render land on the same pixel centres.

Naming: kebab-case, named after the **action or the object**, never after the supplier. `-off` is the
crossed/inert state of the same glyph (`eye-off`, `mic-off` if it is ever added), not a different
noun. Nothing is named after a colour, a theme or an MDL2 codepoint.

## 2. Size ladder

| Size | Token | Use (from the sheet) |
|---|---|---|
| 12 | `Theme.iconSm` | inline in a chip, a kbd hint, a meter label, a chevron |
| 14 | *none yet* | dense list rows, tray menu. The sheet calls this a new step; `Theme.qml` has no token for it — add `iconDense`/`iconXs` before shipping a 14 px use |
| 16 | `Theme.iconMd` | default: dock rail, menus, palette rows, row actions |
| 20 | `Theme.iconLg` | section header, empty state, dialog rail |
| 24 | `Theme.iconXl` | one hero glyph per surface (empty-state block) |

Rules that follow from the ladder:

- **One size per context, no scaling between them.** A 16 px glyph is never drawn at 15 or 18.
- **Below 16 px the state dot is dropped.** A 1.7 px dot at 12 px is not a badge; the row's text
  carries the state instead (sheet rule 3).
- **24 is a hero, not a bigger copy of a 12.** An empty state may use the same glyph at 24; a chip
  may not be given a 24 px icon.
- `Icon.qml` takes `size`, not `width`/`height`, so a caller cannot accidentally break the square.

## 3. What each file is

`manifest.json` is the list of record: 40 entries, `name`, `group` and a one-line description. Groups
are `transport` (5), `source` (4), `audio` (2), `output` (1), `editing` (4), `state` (4), `action` (9),
`navigation` (3), `status` (6), `file` (2).

`record` is a ring around a dot; `stop` a rounded square; `pause` two bars; `play` a triangle. That is
deliberate: the transports are the one place where a mistake is expensive, so they are the most
conventional shapes in the set.

Names follow the sheet except where the shell already has its own word, so a dock, a menu and the
palette cannot disagree about the same thing:

| Here | Sheet (`ui-chrome.html` §05) | Note |
|---|---|---|
| `vcam` | `virtual-camera` | the shell calls the feature VCam everywhere else |
| `refresh` | `sync` | the shell's verb is "re-scan" / "refresh", not "sync" |
| `cloud` | `offline` without the slash | "is the service reachable", not "is it offline" |
| `close` | — | the sheet has `error` (a ringed cross); `close` is the bare X used by dialogs and chips |

`transition`, `unlock`, `grip`, `plus`, `trash`, `search`, `command`, `external`, `wifi`, `sliders`,
`filter`, `scissors` and the two chevrons have no glyph in the sheet; they were drawn here in the
same language.

So 24 of the sheet's 52 glyphs are here (21 verbatim, 3 under our names) plus 16 new ones.

## 4. Stroked vs filled (armed / live)

The set ships **stroked only**. The rule the component follows:

- **A command is stroked**, whatever state it is in. That is "you can start this".
- **A report dot fills.** `record`'s inner dot and a live/tally dot are the only fills in the
  language. The base file stays stroked; the armed state is a separate generated file whose centre
  circle carries the fill. One asset, one state.
- **A tally key is a surface, not a glyph.** The 34 × 30 armed key fills as a block; that is the one
  wholesale fill and it belongs to the button, not to this directory.
- **Off is a slash, never an inverted fill.** `eye-off` crosses the eye; it does not fill it.
- **No filled badges at 12 px.** See §2.

The armed/live variants are **not** committed, and `Icon.qml` has no `armed` property yet: a property
with no asset behind it is exactly the kind of half-state this directory avoids. When a lane needs an
armed `record`, it writes `armed/record.svg` (the same geometry, centre circle as
`fill="currentColor" stroke="none"`) and adds the property in the same change. `armed/` sits outside
the top-level lint on purpose, so the 40 base files stay fill-free by construction:
`generate-tinted.ps1 -Check` fails if any of them gains a fill.

## 5. Colour: measured, not assumed

The sheet's `stroke="currentColor"` is right for a browser sheet, where `currentColor` is the CSS text
colour. Qt has no such context. Measured on `D:\Qt\6.8.3\msvc2022_64` (Qt 6.8.3, 2026-12-04):

| Path | Result |
|---|---|
| `Image { source: "<svg with stroke=currentColor>" }` | the stroke paints **black**. `Qt6Svg.dll` knows the token but resolves it with no QML colour context. Geometry and alpha are correct; the colour is not. |
| `MultiEffect { colorization: 1; colorizationColor: "<c>" }` over that image | stays **black**. Colourisation is proportional to source luminance, and the source is black. |
| `MultiEffect` over a copy with `stroke="#ffffff"` | tints correctly to `<c>` — so the path works, but only if the assets bake white, and it is a **shader pass per icon**. `docs/GPU-BUDGET.md` rejects that trade. |
| `Qt5Compat.GraphicalEffects` (`ColorOverlay`) | not installed here (`...\qml\Qt5Compat` does not exist), is a separate module to package, and is deprecated for new Qt 6 code. |

**Decision: tint at build time, not at runtime.** `generate-tinted.ps1 -Color "#e9edf4"` writes
`variants/e9edf4/<name>.svg`, identical to the base file with `currentColor` replaced. It costs
nothing at runtime, works for all three palettes and for the state colours, adds no dependency and no
render pass, and keeps one source file per glyph.

What that means honestly:

- **The base files are not directly usable in the shell.** Dropped in as-is they are black on a
  `#101318` panel. `Icon.qml` therefore loads a variant only when `tinted: true`; the default is the
  base file, which is the correct behaviour for previews and tests, and is wrong for the product.
- **A lane must generate the variants** for every colour the shell uses before swapping MDL2 out.
  The build step (follow-up) should read the palette tokens from `Theme.qml` and run the script, so a
  palette edit regenerates the directory. Keying the directory by hex (not by token name) means the
  same file serves `Theme.text` in any theme.
- **A missing colour is never silent.** `Icon.qml` calls `console.warn` once and falls back to the base
  file; it does not invent a tint. The shell's evidence runs require zero QML warnings, so a missing
  palette colour fails review instead of shipping invisible icons.
- **Do not add a `ColorOverlay`-style effect later without re-measuring.** The reason it is not used
  is in the table above; a future Qt that can resolve a per-item `currentColor` (or a CPU recolour in
  `QSvgRenderer`) would be a better answer than either.

## 6. `Icon.qml`

```qml
Icon { name: "record"; size: Theme.iconMd; color: Theme.muted; tinted: true }
```

| Property | Type | Default | Meaning |
|---|---|---|---|
| `name` | string | `""` | file name without `.svg`, from `manifest.json` |
| `size` | int | `16` | a rung of the ladder (12/14/16/20/24) |
| `color` | color | `#e9edf4` | the tint; only applied when `tinted` is true |
| `tinted` | bool | `false` | load `variants/<rrggbb>/<name>.svg` instead of the base file |
| `status` | int | — | read-only, the underlying `Image.status` (for preview tooling) |

It is decorative: `Accessible.ignored: true`, so it adds no unnamed Tab stop (the shell's a11y audit
counts those). The button or row around it carries `Accessible.name`.

It has **no** `Theme` import on purpose: a default `Theme` reference would make the file unloadable
until the module exists, and this directory must stay inert. Callers pass the tokens.

Sources resolve **relative to `Icon.qml`** (`name + ".svg"`, `variants/<hex>/name.svg`), because the
component lives inside this directory. Once a lane adds it to the QML module, the svgs must land in
the resource tree with the same relative layout (`icons/*.svg`, `icons/variants/**`); a flat
`RESOURCES` list with renamed paths will break the lookup.

## 7. Adding an icon

1. Draw it at 24 with `1.7` and round caps; no fill.
2. Prove it at 12 and 16, not just at 24. If it does not read at 12, it is not an inline glyph —
   use it at 16 only and say so in the manifest description.
3. Add the file name + group + description to `manifest.json`.
4. `pwsh -File generate-tinted.ps1 -Check`.
5. Render the contact sheet (below) and look at it at 12, 16 and 24 before opening a PR.

## 8. Verification

```powershell
# lint: XML parse, viewBox, root attributes, no fill, manifest <-> files, names
pwsh -File ui-qt/icons/generate-tinted.ps1 -Check

# generate the variants a lane needs (one directory per colour; one string, comma separated)
pwsh -File ui-qt/icons/generate-tinted.ps1 -Color "#e9edf4,#8f99ab,#ff4d6d"
```

`-Check` asserts, for every `*.svg`: it parses as XML, `viewBox="0 0 24 24"`, `fill="none"`,
`stroke="currentColor"`, `stroke-width="1.7"`, round cap and join, a `<title>` equal to the file name,
no `fill` other than `none` anywhere in the file, no baked stroke colour, and an exact one-to-one
match with `manifest.json` (every file listed, every entry backed by a file, no duplicates). It exits
1 on any failure.

The contact sheet used while drawing these (40 cells at 48 / 24 / 16 / 12 px on `#101318`) is a
throwaway QML page in the temp directory, not part of the repo; `manifest.json` is what a lane should
drive it from.

## 9. Not done here, on purpose

- No `CMakeLists.txt` entry, no `qmldir`, no `RESOURCES`, no import. Registering this is a separate
  task that also has to remove the MDL2 glyph literals from `DockRail`, `FerrousButton`,
  `FerrousCheck`, `FerrousCombo`, `FerrousEmptyState` and the panels.
- No 14 px token in `Theme.qml` (§2).
- No live/armed variants (§4) and no generated colour variants (§5) are committed: both are build
  outputs.
- No 52-glyph parity with the sheet. The 40 here are the ones the shell needs now; the sheet's other
  28 (`scene-new`, `window`, `game`, `capture`, `browser`, `media`, `text`, `image`, `alert`, `colour`,
  `stream`, `snapshot`, `on-air`, `replay-save`, `mic-off`, `headphones`, `level`, `fader`,
  `soundboard`, `open`, `save`, `import`, `export`, `copy`, `error`, `live`, `shield`, `disk`) follow
  the same rules when a panel asks for them.
