# Ferrous Studio — Qt theme parity spike

A throw-away Qt 6.8.3 / QML reproduction of the three themes in
`app/src/theme.rs`: **Graphite**, **Studio Glass** and **Broadcast**. It is
deliberately self-contained under `qt-theme-spike/` and does not touch the Rust
app, Cargo, docs, `ui-qt`, `qt-spike`, `qt-dock-spike`, `dist` or `release`.

The window is a representative slice of the shell: toolbar, two dock-like
frames with tabs/headers, source and scene rows, preview canvas, controls,
sliders, a four-strip mixer with meters/faders, and a status bar with a live
token swatch strip. The theme selector in the toolbar switches all of it at
runtime.

| Graphite | Studio Glass | Broadcast |
|---|---|---|
| ![Graphite](shots/graphite.png) | ![Studio Glass](shots/glass.png) | ![Broadcast](shots/broadcast.png) |

All three images are the client area at exactly **1440 × 860** (DPR 1), captured
with `QQuickWindow::grabWindow()`; size and background-pixel checks are in
`verify.ps1`.

## Build

Requirements: Qt 6.8.3 `msvc2022_64` at `D:\Qt\6.8.3\msvc2022_64`, CMake ≥ 3.24,
Ninja and the MSVC 2022 x64 toolchain.

From an **x64 Native Tools Command Prompt for VS 2022**:

```bat
cd qt-theme-spike
cmake -S . -B build -G Ninja ^
  -DCMAKE_BUILD_TYPE=Release ^
  -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64
cmake --build build
```

If the toolchain is not already in the prompt, the exact command used for this
spike was:

```bat
cmd /c ""C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" ^
  && cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
     -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64 ^
  && cmake --build build"
```

The executable is a console app so the screenshot/token commands can print the
written path and real pixel size. Qt's DLLs are not deployed; put Qt's `bin` on
`PATH` when running:

```bat
set PATH=D:\Qt\6.8.3\msvc2022_64\bin;%PATH%
set QT_FORCE_STDERR_LOGGING=1
```

## Run

Interactive (resize is allowed; everything is laid out in logical pixels):

```bat
build\ferrous_theme_spike.exe
```

Switch themes at runtime with the toolbar selector, **1/2/3**, or from QML:

```qml
Theme.style = Theme.Style.Glass
Theme.glassLevel = 2                 // 0 solid, 1 light, 2 full
Theme.setStyleByName("broadcast")    // accepts graphite|glass|broadcast
Theme.highContrast = true            // flattens the palette, disables glass
```

Render the three screenshots:

```bat
build\ferrous_theme_spike.exe --theme graphite  --size 1440x860 --shot shots\graphite.png
build\ferrous_theme_spike.exe --theme glass     --size 1440x860 --shot shots\glass.png
build\ferrous_theme_spike.exe --theme broadcast --size 1440x860 --shot shots\broadcast.png
```

`--glass-level 0|1|2` selects the Studio Glass level for a run (default 2),
e.g. `--theme glass --glass-level 1` for the 0.6-strength, no-sheen variant.

Dump the resolved singleton tokens (used by `verify.ps1`):

```bat
build\ferrous_theme_spike.exe --theme glass --dump-tokens tokens\glass.json
```

Verify palette/geometry/blobs and the rendered screenshots:

```powershell
pwsh -File verify.ps1
# PASS: 99 checks — palette, geometry, blobs, screenshot size and backdrop pixel
```

`verify.ps1` re-runs the token dump for all three shells, compares the palette
and derived tokens to the `theme.rs` constants below, checks the three Glass
blobs byte for byte, re-opens each shot, requires **1440×860**, and samples pixel
`(4,800)`. That pixel is outside every panel and outside all three blob radii,
so it must be the exact `bg` value — `(8,9,12)`, `(5,3,12)` and `(10,10,11)`
respectively.

## Exact token mapping

All values are copied from `app/src/theme.rs` (`PALETTES`, lines 59–128).
Hex is sRGB; alpha is shown as `n/255` where the Rust source uses a
`Color32::from_rgba_unmultiplied`/`rgba(...)` value.

| Token | Graphite | Studio Glass | Broadcast |
|---|---|---|---|
| `bg` | `#08090c` | `#05030c` | `#0a0a0b` |
| `panel` | `#101318` | `#17112a` | `#141416` |
| `surface` | `#191e26` | `#241d42` | `#1e1e22` |
| `border` | `#242b36` | `rgba(185,167,255, 43/255)` | `#2d2d34` |
| `text` | `#e9edf4` | `#f1ecff` | `#ffffff` |
| `muted` | `#8b95a7` | `#b4a7d1` | `#9c9ca6` |
| `faint` | `#5d6879` | `#8b7aa9` | `#6a6a74` |
| `accent` | `#6aa7ff` | `#c084fc` | `#ff3b30` |
| `accent2` | `#a78bfa` | `#5eead4` | `#ff8a3d` |
| `on_accent` | `#07101f` | `#170a2b` | `#ffffff` |
| `radius` | 12 | 16 | 6 |
| `radius_sm` | 8 | 11 | 4 |
| `tab` | 34 | 36 | 34 |
| `pad` | 12 | 9 | 10 |
| `gap` | 8 | 9 | 8 |
| uppercase headers | no | no | yes |

`on_accent` is exposed as **`Theme.onAccentInk`** in QML: a property name
starting with `on` would be parsed as a signal handler by the QML engine.

### Derived tokens

| Token | Graphite | Studio Glass | Broadcast | Rust rule |
|---|---|---|---|---|
| `lineSoft` | `#161a20` | `rgba(185,167,255, 43/255)` | `#1b1b1f` | `shade(border, 0.6)` on flat; the 17 % lavender hairline on Glass |
| `chrome` | `= bg` | white `a=7/255` | `= bg` | `chrome()`; 2.7 % film |
| `panelFill` | `= panel` | white `a=10/255` | `= panel` | `panel_fill()`; 3.92 % film (source comment says 4 %) |
| `hoverSurface` | `#2b3037` | `#362f51` | `#303034` | surface → white 8 % in gamma space |
| `pressedSurface` | `#393e44` | `#433d5c` | `#3e3e41` | surface → white 14 % |
| `hoverBorder` | `#363a40` | `rgba(219,210,255, 73/255)` | `#3b3b3f` | lineSoft → white 14 %; premultiplied lerp, so alpha 43 → 73 and the RGB un-premultiplies to 219/210/255 on Glass |
| `selectionFill` | accent at 35 % | accent at 35 % | accent at 35 % | `accent().linear_multiply(0.35)` |
| `shadow` | black `a=110/255` | same | same | window shadow blur 40 / popup blur 24, offset y=10 |

Glass-only films from `theme.rs:623–688` are exposed as numbers:
`glassBodyTopAlpha = 6/255`, `glassBodyEdgeAlpha = 14/255`,
`glassSheenAlpha = 8/255`, `glassSheenEdgeAlpha = 16/255`.

Glass blobs (`theme.rs:97–101`) are exposed in `Theme.blobs`:

| # | centre x | centre y | radius | colour | alpha |
|---|---|---|---|---|---|
| 1 | 0.10 | -0.05 | 0.50 | `#8b5cf6` | 77 |
| 2 | 0.95 | 0.05 | 0.42 | `#2dd4bf` | 41 |
| 3 | 0.70 | 1.10 | 0.56 | `#ec4899` | 36 |

Centre/radius are fractions of the window; radius uses
`max(width, height)`, exactly as `paint_backdrop()` does. Full glass scales
alpha by `1.0`, light glass by `0.6`, flat shells have no blobs.

### Rounding / conversion notes

- Opaque hex values are byte-for-byte; there is no colour-space conversion in
  the token layer. Qt renders in sRGB like egui's `Color32`.
- `43/255 = 0.16862745098039217`, `10/255 = 0.0392156862745098`,
  `7/255 = 0.027450980392156862`. The Rust comments' “17 %” / “4 %” / “2–3 %”
  are rounded descriptions, not different values.
- Flat `lineSoft` multiplies the 8-bit RGB by 0.6 and rounds to nearest:
  `#242b36 → #161a20`, `#2d2d34 → #1b1b1f`. Qt stores the float result and the
  renderer quantises; the dumped values match the Rust `shade()` result.
- Hover/pressed colours use gamma-space component lerp, matching egui's
  `lerp_to_gamma`. Because egui's `Color32` is premultiplied, the lerp is done
  on premultiplied components and then un-premultiplied for QML; that is why
  Glass `hoverBorder` gains alpha 43 → 73 and its RGB lands on 219/210/255.
  Opaque hover/pressed fills are unaffected.
- Type sizes are the egui point sizes (10.5 / 12.5 / 16 / 12 / 26 / 10.5 / 10).
  Qt's `font.pixelSize` is an integer, so the QML uses `Math.round(...)`:
  10.5 → 11, 12.5 → 13, 10.5 → 11. The 26 px display and 16 px heading are
  exact. The family names are `Segoe UI`, `Segoe UI Semibold` and
  `Cascadia Mono`, as in `app/src/fonts.rs`.
- Shape geometry and radii are floats and are not rounded.

## QML API shape

`Theme.qml` is a `pragma Singleton` in the `FerrousThemeSpike` module. The
palette objects (`graphite`, `studioGlass`, `broadcast`) hold the raw data; the
root exposes the resolved tokens so components never branch on the shell:

```qml
// raw selection
Theme.style                 // Theme.Style.{Graphite,Glass,Broadcast}
Theme.glassLevel            // 0 | 1 | 2
Theme.highContrast          // bool
Theme.setStyleByName("glass")

// resolved shell
Theme.themeName / themeKey / tagline
Theme.glassy / fullGlass / glassStrength / blobs

// colours
Theme.bg panel surface border text muted faint accent accent2 onAccentInk
Theme.lineSoft chrome panelFill
Theme.chromeFillAlpha panelFillAlpha
Theme.hoverSurface pressedSurface hoverBorder selectionFill accentSoft accentDim
Theme.track shadow live rec ok warn

// geometry / type
Theme.radius radiusSm tabHeight pad gap uppercaseHeaders
Theme.uiFont displayFont monoFont
Theme.fontSmall fontBody fontHeading fontMono fontDisplay fontCaption fontDock
```

Every token is a binding, so changing `Theme.style` or `Theme.glassLevel`
restyles the scene in place. The spike's toolbar selector, `1/2/3` shortcuts and
`S/L/F` glass-level buttons are all just assignments to those two properties.

Components: `DockFrame` (tab header + body), `PanelBackground` (fill, hairline,
glass film/sheen), `SpikeButton` (flat and 135° primary gradient),
`SpikeSlider`, `ChannelStrip` (meter/fader/mute), `StatusBar` and
`GlassBackdrop`.

## Studio Glass backdrop and performance

`GlassBackdrop.qml` paints `bg` plus the three radial blobs into a QML
`Canvas`, using stops at `0`, `0.35r`, `0.68r` and `1.0r` with alphas
`a`, `a*0.55`, `a*0.20`, `0`. Those are the exact three falloff rings from
`paint_backdrop()` (which builds a 40-segment fan per blob). The canvas is
painted only when:

- the item becomes visible (entering Studio Glass),
- its size changes,
- `style`, `glassLevel` or `highContrast` changes.

There are no timers, animations or per-frame repaints. `layer.enabled: true`
keeps the result in a texture, and the item is `visible: false` on Graphite and
Broadcast, so those shells pay nothing for it. One 1440×860 RGBA layer is about
4.7 MB; that is the only persistent backdrop allocation.

Panels are translucent `Rectangle`s (`Theme.panelFill`, a 10/255 white film)
over that backdrop, plus the optional full-glass body/sheen. The sheen is a
`QtQuick.Shapes` rounded gradient, not an effect. There is **no desktop/window
blur** — this matches the Rust shell: its “glass” is a white film over an
in-app glow, not a blur of the desktop.

If a real blur is ever wanted, the Qt 6 path is `MultiEffect` from
`QtQuick.Effects` (Qt 6.5+), not the removed/deprecated `QtGraphicalEffects`.
Blur is not free: it renders a source texture and allocates an FBO. It should
run once into a cached `ShaderEffectSource`/layer and be disabled under high
contrast, not recomposited every frame. A `ShaderEffect` would also be viable
for the blobs, but Qt 6 requires precompiled `.qsb` shaders and this Qt install
does not ship Qt Shader Tools (`qsb`), so the Canvas avoids a build dependency.

Cost in this spike at 1440×860: the static backdrop is one texture; the glass
shell adds one Shape draw per panel (~10) and the buttons; the flat shells draw
plain rectangles. No shadows, no `DropShadow`, no live blur. Screenshots were
captured at DPR 1; `layer` and Canvas scale correctly at other DPRs.

## Visual parity: what matches, what does not

Matches:

- All palette values, radii, tab height, padding, gap and header casing.
- `line_soft`, `chrome`, `panel_fill`, hover/pressed fills and the 135°
  accent→accent2 primary-button gradient.
- Glass blob positions/radii/colours/alphas, full vs light strength, glass
  level 0 becoming opaque, and high-contrast overrides in the singleton.
- Dock chrome shape: tab row, 2 px accent underline on the active tab, hairline
  body, close glyph, no pill.
- Component look: surface buttons, flat background, accent focus ring,
  sliders, channel strips, status bar.

Known discrepancies / spike limits:

- The preview is a faux gradient, not a live engine texture.
- egui paints meshes on the GPU with linear blending; the Canvas backdrop blends
  in sRGB. Base `bg` and every token swatch are exact, but a pixel in the middle
  of a blob can differ by a small amount from the Rust render. The token
  verifier therefore samples the exact-bg corner, not a blob pixel.
- The Rust dock body applies the glass body film once; here the film covers the
  whole frame. The difference is a 6/255 white gradient and is only visible on
  full glass.
- Window/popup shadows, floating dock windows, drag/drop and splitters are out
  of scope. The spike shows docked panels only.
- Type sizes lose the 0.5 px in the two 10.5/12.5 steps because Qt's
  `font.pixelSize` is an integer; line breaks can differ by a few pixels.
- `theme.rs` high-contrast mode is implemented but not exposed in the toolbar,
  so the three screenshots are the non-high-contrast shells.
- Icons are text glyphs in the spike, not the 13 hand-painted Rust glyphs.
- The `track` colour and the preview wash are spike conveniences, explicitly
  marked in `Theme.qml`.

## Files

```
qt-theme-spike/
  CMakeLists.txt           Qt 6.8 QML module + console executable
  main.cpp                 app, theme/size/shot/token CLI, grabWindow, token JSON
  Theme.qml                singleton: palettes, Style enum, resolved tokens
  GlassBackdrop.qml        cached Canvas bg + 3 static blobs
  PanelBackground.qml      panel fill, border, glass body/sheen
  DockFrame.qml            dock header/tabs/body
  SpikeButton.qml          secondary and 135° primary buttons
  SpikeSlider.qml          themed horizontal slider
  ChannelStrip.qml         meter + fader + mute
  StatusBar.qml            status bar + token swatches
  Main.qml                 representative shell and runtime selector
  verify.ps1               token + screenshot verifier
  shots/                   graphite.png, glass.png, broadcast.png (1440×860)
  tokens/                  dumped resolved tokens for the three shells
  build/                   local build output (ignored)
```

The spike itself changed no existing repository files; this directory is
untracked and no commit was made.
