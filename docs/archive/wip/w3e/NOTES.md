# w3e — Preview panel

**Status:** replacement file, **not applied**. `docs/wip/w3e/PreviewPanel.qml` is a drop-in for
`ui-qt/PreviewPanel.qml`; nothing else has to change (the file is already listed in
`ui-qt/CMakeLists.txt`, and no call site is touched). Written against `ui-qt/Theme.qml` and the
mockups, then checked with `qmllint` 6.8.3 against a copy of `ui-qt/` — the only warnings left are the
pre-existing unresolved-type ones (`TextureItem` is a C++ type, `Theme` is a singleton without a
`qmldir`) and the unqualified context-property accesses the file already had (`sharedPreview`,
`previewBridge`, `verifyMode`).

Sources: `docs/mockups/ui-studio-v4.html` (preview dock), `docs/mockups/ui-vertical-studio.html`
(9:16 frame, TikTok zones), `docs/mockups/ui-kit.html`, `docs/mockups/README.md` (palette, 9 px floor,
radius, state, honesty), `docs/archive/PIPELINE-REBUILD-BRIEF.md` §7, `docs/GPU-BUDGET.md`.

---

## 1. Public surface — preserved exactly

Every member below is unchanged in name, type and meaning. Nothing was added to the root either;
the frame switch lives in a private `QtObject` (`id: view`) so no call site gains a contract.

| Member | Used by |
|---|---|
| `property string sceneName` | `Main.qml:1408` |
| `property real measuredFps` | `Main.qml:1409`, read back in the a11y description |
| `property bool nativeFallback` | `Main.qml:1410` |
| `property alias previewItem: previewArea` | `Main.qml:1659` (`previewBridge.attach`), `Main.qml:6205` (a11y describe) |
| `readonly bool textureLive` | `DockRail` label inside the panel |
| `readonly bool overlayItemOpen` | `Main.qml:378`, `Main.qml:397` |
| `property bool dockActive` | `Main.qml:1404` |
| `signal dockCommand(string)` | `Main.qml:1405` |
| `property bool verifyFixtures` | `Main.qml:5419`, `Main.qml:5456` |
| `function openOverlayPopup()` / `closeOverlayPopup()` | verify cases 3–4 (`Main.qml:1750/1754`) |
| `function openOverlayCombo()` / `closeOverlayCombo()` | verify cases 5–6 (`Main.qml:1757/1761`) |
| `function placeholderPixelSize()` | verify case 216 (`Main.qml:4846`) |
| `function placeholderVisible()` | verify case 216 (`Main.qml:4849`) |

Child contracts the verify suite reaches through the panel are also unchanged:

- `previewArea` — `objectName: "previewArea"`, `Accessible.Graphic` / "Program preview" /
  the same description string (case 331 reads it with `a11yProbe.describeItem`).
- `previewEmpty` — a `FerrousEmptyState` with the same glyph, title (13 px → `placeholderPixelSize()`
  still returns an integer), body and "Diagnostics" action.
- `overlayCombo` — a `FerrousCombo` with exactly three plain-string items
  `"Overlay: take 01"…"03"`, the in-scene `Popup.Item` type and width (case 362 finds it by that model
  and then expects `currentText === "Overlay: take 03"`).
- `overlayProof` — the in-scene `Popup` with the same size, position, colours and text (cases 3–4).
- `textureLayer` / `TextureItem` / `textureMask` / the `previewBridge.cornerRadius` `Binding` — byte for
  byte the same bindings (`producer: sharedPreview.localProducer`,
  `engineProducer: sharedPreview.engineProducer`, `layer.effect: MultiEffect` mask).

Imports are the same four: `QtQuick`, `QtQuick.Controls`, `QtQuick.Effects`, `QtQuick.Layouts`.

---

## 2. What changed

**Header strip (new, 26 px).** The mockup's dock header content — the `Studio | Program | Vertical`
segmented control and the resolution chip — now sits in the body, under `DockRail`. KDDW owns the
30 px dock title bar and cannot be restyled from our QML, and `DockRail` is the one header a dock
guest has, so this is the closest legal position. It uses the existing `FerrousSegmented` (proven in
`Toolbar.qml`), fixed 60/66/64 widths, and the mockup's mono chip on the right (`1080p`).

**Stage.** `previewArea` keeps its exact size binding
(`Math.max(0, Math.min(parent.width, parent.height * 16 / 9))`, `height: width * 9 / 16`); its parent
is now the screen slot of a two-column `RowLayout`:
`[ program ] [ 72 px vertical target ]` in **Studio**, program only in **Program**, program with the
9:16 guide in **Vertical**. The wedge is 72 px wide, 9:16, and contains a 16:9 inset band plus a
`9:16 target` / `1080×1920` caption — it is a vector schematic of the vertical frame, not a picture.

**Frame tag.** The old `PROGRAM` pill (10 px demi-bold on a bordered 0.55 black fill) becomes the
mockup's 9 px tracked mono tag `PGM` on a `Theme.scrim` pill with the live dot. The fallback badge
(`Native child fallback` / `CPU fallback`) is unchanged.

**Bar.** `Safe area` and `Grid` are real toggles (Ferrous pill buttons, accentSoft when on), the
right side keeps the abnormal-only status text and adds the measured rate chip
(`58.4 fps` / `compositor idle`). `measuredFps` is still the only number in the panel.

**Removed.** The four corner-tick quads (the mockup's screens are plain rounded boxes) and the
footer's literal `1920 × 1080` / `60 fps target` texts, which are now the header chip and its
accessible name. Nothing referenced either.

---

## 3. The safe-area / zone overlay, without touching the texture path

- **One texture, one item.** There is still exactly one `TextureItem`, filling the one `previewArea`,
  with the same two producer bindings and the same `MultiEffect` mask. The overlay adds no item to
  that layer and does not reparent, resize or re-create it.
- **Above, not instead.** The guides are a sibling `Item` (`guideLayer`) declared *after* the texture
  layer and *before* the empty state and badges. They are ordinary `Rectangle`/`Text` nodes in the
  same scene graph, so they cost a handful of quads while visible and nothing while off
  (`visible: false` is not rendered, and the children also gate on the toggles).
- **No pass, no copy, no readback.** No `ShaderEffect`, no `MultiEffect` addition, no
  `grabToImage`, no second texture, no second sampler of the shared ring. Nothing is acquired from the
  engine for a guide.
- **What is drawn.** Horizontal frames (Studio/Program): action safe 90 % and title safe 80 % of the
  program frame. Vertical frame: the side gutters a 9:16 frame would not keep are dimmed with
  `Theme.scrim`, the 9:16 window is outlined, and the TikTok LIVE zones are drawn inside it — top band
  `0–220`, bottom band `1460–1920`, the right rail (`y 31 %…72 %`, 11 % wide) and the comments block
  (`y 57 %…76.5 %`, 62 % wide). The band rows come from `verticalBridge.safeTop`/`safeBottom` when the
  plan is up (the same numbers `VerticalPanel` draws), with the published 220 / 460 px rows as the
  fallback, and the canvas height from `verticalBridge.canvasHeight`. Grid: rule-of-thirds — two
  verticals, two horizontals.
- **Mode switch cost.** Changing *frame* can change the slot the item is anchored in, which is the
  same resize path a dock resize already takes (one ring re-create, user-initiated; cases 11–14
  already exercise it). No per-frame work, and no change to how frames arrive.

---

## 4. The one place the mockup's header differs from the panel

The mockup's header is the dock header, and it carries a **`Studio | Program | Vertical` switch plus
a `1080p` chip**. The panel's header is `DockRail` (KDDW owns the title bar), whose fact is
`Live` / `No signal` + the scene name, and **the panel exposes no canvas or view-mode property at
all** — the shell has no runtime H/V canvas switch (vertical is the `Vertical` dock and
`verticalBridge`), and the output resolution is not a panel property (it was a literal in the
footer). So the switch cannot be wired to anything: it is panel-local presentation state (private
`QtObject`, not public API, resets to Studio on reload) that re-frames the *same* program picture and
cannot change what the engine publishes. That is what the strip's tooltip says, in one line.

---

## 5. Deliberate omissions (flag these in review)

1. **No `Snapshot`.** The panel has no snapshot path: the only capture entry point is
   `previewBridge.capture(name)`, which writes verify evidence into the shots folder (or
   `<app>/verify`). A `grabToImage` would need a save target the shell does not expose, and a button
   that does nothing is worse than none. Adding one is a bridge change, not a re-skin.
2. **No `Fade →` button in the wedge.** Starting a transition belongs to Scenes/Controls; the panel
   has no transition API, and a mockup-only button would be a dead action.
3. **No bitrate in the rate chip.** `60.0 fps · 14.2 Mbps` needs a bitrate the panel does not have
   (Stats owns it, per output). The chip shows the measured compositor rate and nothing invented.
4. **The wedge is a schematic, not PVW.** There is no second feed in this shell; a second
   `TextureItem` would be a second consumer of the program texture (GPU budget).
5. **Zone borders are solid hairlines**, not dashed: `Rectangle` has no dash pattern, so the kit's
   `1 px dashed` zone edge is a 1 px 34 % warn border.
6. **Safe area / Grid are not persisted.** There is no settings key for them yet; they are session
   state like the mixer's view toggles.
7. **Vertical view is a crop guide, not a vertical program.** The engine publishes one 16:9
   composition; stretching or cropping it to 9:16 here would misrepresent the output. The 9:16 window
   shows which part of the program a vertical frame keeps, labelled `9:16`.

---

## 6. Tokens and sizing

- Colours are tokens only: `panelFill`, `lineSoft`, `border`, `bg`, `surface`, `text`, `muted`,
  `faint`, `warn`, `live`, `scrim`. The only mixed values are alpha shades of those tokens over video
  (`Qt.rgba(Theme.text.r, …, 0.28)`), which is the mockup's own figure, plus the untouched verify
  fixture colours.
- Radii: `radius`, `radiusSm`, `radiusXs`, `radiusBadge`, and `Theme.pill()` for the bar chips.
  No new radii.
- Type: every `font.pixelSize` is a `Theme` integer; the smallest is `Theme.fontMicro` (9 px) — the
  PGM tag, the `9:16` window tag, the zone labels and the wedge captions. Nothing below 9 px.
- Sizes: 18 px frame tag, 20 px static chips, 24 px toggles (`Theme.controlSm` + pill), 26 px segment,
  1 px rules, 72 px wedge. All integers.
- Motion: none added. Hover/press/focus are `FerrousButton`/`FerrousSegmented`'s own token behaviour.

## 7. When this is applied

1. Copy `PreviewPanel.qml` over `ui-qt/PreviewPanel.qml`. No `CMakeLists.txt`, `Main.qml` or C++
   change; no new import.
2. Re-run the two preview-related verify blocks unchanged: cases 3–6 (popup/combo over the texture),
   case 216 (placeholder size/visibility), case 331 (stage description) and cases 361–364
   (`mig-04-preview-*`, combo round-trip). Expect five extra named focus stops (three segments, two
   toggles) in the a11y walks and no unnamed ones.
3. Evidence to re-capture: `01-default-texture`, `02-popup-over-texture`,
   `03-combobox-over-texture`, `mig-04-preview-{graphite,glass,broadcast}` and the three
   `121/122/123-product-status-*` shots (the bar and header appear in them).
4. GPU check: idle and active preview must read flat against the current build; the only new draw is
   the guides when a toggle is on (and the four corner ticks this removes).
