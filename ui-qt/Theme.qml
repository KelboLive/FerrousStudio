pragma Singleton
import QtQuick

// Ferrous Studio theme singleton — Qt port of app/src/theme.rs.
//
// Copied from qt-theme-spike/Theme.qml and kept token-for-token compatible with
// the 99-check parity spike. The Rust shell is the source of truth: every
// palette value, derived rule, glass level and blob is from `PALETTES` and the
// helper functions in app/src/theme.rs.
//
// Switch at runtime with `Theme.style = Theme.Style.Glass` (or
// `Theme.setStyleByName("glass")`, or the shell's 1/2/3 shortcuts). All
// properties are bindings, so the whole scene restyles without a reload.
QtObject {
    id: theme

    enum Style {
        Graphite,
        Glass,
        Broadcast
    }

    property int style: Theme.Style.Graphite

    // Glass levels from theme.rs: 0 solid, 1 light, 2 full. Only Studio Glass
    // reads this; it scales the blobs (1.0 full / 0.6 light) and enables the
    // translucent panel film. High contrast forces glass off.
    property int glassLevel: 2

    // Accessibility switch from theme.rs (CONTRAST). Kept so the token set is
    // complete; not exposed in the toolbar.
    property bool highContrast: false

    // Windows system faces, as in app/src/fonts.rs.
    readonly property string uiFont: "Segoe UI"
    readonly property string displayFont: "Segoe UI Semibold"
    readonly property string monoFont: "Cascadia Mono"

    // ------------------------------------------------------- text scale
    // Windows "Text size" (Settings > Accessibility > Text size, 100..225 %) as a factor.
    // main.cpp's textScaleBridge reads HKCU\Software\Microsoft\Accessibility\TextScaleFactor
    // and re-reads it when Windows broadcasts a settings change, so the shell follows the slider
    // without a restart. It scales *text and the metrics that hold text* (the type ramp, icon
    // boxes, row/control/rail heights) and nothing else: spacing, borders, radii and the focus
    // ring stay put, and display scaling (125/150 % monitors) is still Qt's PassThrough
    // rounding, so a monitor's scale and the text-size slider never multiply into each other.
    // At 100 % every token below equals the integer it replaced. `textScaleOverride` > 0
    // replaces the OS value (the verify harness sets 1.25 / 1.5 / 2.0).
    property real textScaleOverride: 0
    readonly property real textScale: Math.max(1, Math.min(2.25,
        textScaleOverride > 0 ? textScaleOverride
                              : (typeof textScaleBridge !== "undefined"
                                 ? textScaleBridge.percent / 100 : 1)))
    // The one rounding rule: integer pixels only (Qt 6.8.3 drops a fractional pixelSize).
    function scaled(px) {
        return Math.round(px * textScale)
    }

    // ------------------------------------------------------------ type ramp
    // One integer ramp for the whole shell (docs/UI-REFRESH.md §3.2). Integer
    // pixel sizes only: Qt 6.8.3 silently drops a fractional pixelSize.
    //   9  micro  units, ids, badges, timestamps, mixer keys (never prose)
    //  10  meta   eyebrows, help text, card meta, status bar, counts
    //  11  table  table cells, numeric readouts
    //  12  body   list rows, field labels, buttons
    //  13  title  panel/tab title, toolbar product name
    //  16  heading dialog title only
    //  22  display one hero number per screen
    readonly property int fontMicro: scaled(9)
    readonly property int fontMeta: scaled(10)
    readonly property int fontTable: scaled(11)
    readonly property int fontBody: scaled(12)
    readonly property int fontTitle: scaled(13)
    readonly property int fontHeading: scaled(16)
    readonly property int fontDisplay: scaled(22)
    readonly property int fontMono: scaled(11)

    // Leadings for wrapped prose only. The mockups set prose at 1.45-1.6 of the
    // glyph size (ui-kit.html `.empty .d` 11/1.5 and `.banner` 11/1.45,
    // ui-source-editor.html `.help` 10/1.5, `.rnote` 10.5/1.55); Qt's default is
    // ~1.33. Integer pixels like the ramp, so 100 % renders 14/16/18 and the
    // text-size slider moves the leading with the glyphs. Single-line labels,
    // table cells, chips, metrics, titles and field/editor text keep Qt's own
    // leading.
    readonly property int leadingMeta: scaled(14)    // 10 px meta prose; 9 px/1.5 notes (14/9)
    readonly property int leadingTable: scaled(16)   // 11 px prose (16/11 = 1.45)
    readonly property int leadingBody: scaled(18)    // 12 px prose (18/12 = 1.5)

    // ------------------------------------------------------------ spacing
    // The only layout spacing values. 1 px rules/borders, the 2 px focus ring
    // and the 90 ms motion are the documented exceptions.
    readonly property int space1: 2
    readonly property int space2: 4
    readonly property int space3: 8
    readonly property int space4: 12
    readonly property int space5: 16
    readonly property int space6: 24
    readonly property int space7: 32

    // ------------------------------------------------------------ density
    readonly property int rowDock: scaled(30)
    readonly property int rowTable: scaled(22)
    readonly property int rowForm: scaled(36)
    readonly property int rowFormSlider: scaled(44)
    readonly property int railHeight: scaled(28)
    readonly property int controlSm: scaled(24)
    readonly property int controlMd: scaled(28)
    readonly property int controlLg: scaled(32)

    // ------------------------------------------------------------ icons
    readonly property int iconSm: scaled(12)
    // Dense rows (the Sources tree, menus): ICON-SET.md §2's 14 px rung, which
    // had no token. One size per context — never a 12 scaled up.
    readonly property int iconDense: scaled(14)
    readonly property int iconMd: scaled(16)
    readonly property int iconLg: scaled(20)
    readonly property int iconXl: scaled(24)
    // Segoe MDL2 Assets ships with Windows 10/11; no bundled icon font.
    readonly property string iconFont: "Segoe MDL2 Assets"

    // ------------------------------------------------------------ rules
    readonly property int borderWidth: 1
    readonly property int dividerWidth: 1
    readonly property int focusWidth: 2
    readonly property real disabledOpacity: 0.4

    // Pill radius for status chips / LIVE badges: h / 2.
    function pill(h) {
        return h / 2
    }

    // ---------------------------------------------------------------- palettes

    readonly property QtObject graphite: QtObject {
        readonly property string key: "graphite"
        readonly property string name: "Graphite"
        readonly property string tagline: "neutral, crisp and quiet"
        // The mockup's tokens verbatim (docs/mockups/ui-studio-v4.html :root,
        // measured 2026-12-06): --bg/--panel/--raise/--line/--text. Cool
        // blue-blacks; the panels sit *darker* than the old #101318 ramp, the
        // opposite of the drift that made the shell read flat next to it.
        readonly property color bg: "#04050a"
        readonly property color panel: "#0a0c15"
        readonly property color surface: "#10131d"
        readonly property color border: "#1b2133"
        readonly property color text: "#f4f7ff"
        // The mockup's --muted, re-measured on the new fills: #9aa6bd is 7.9:1
        // on panel and 7.5:1 on surface — the old #8f99ab (raised to clear AA
        // on the lighter ramp) is superseded.
        readonly property color muted: "#9aa6bd"
        // NOT the mockup's --faint #6b7691: measured 4.29:1 on panel, below
        // the 4.5:1 floor every text token must clear. #7b8798 measures 5.35:1
        // on the new panel and stays below `muted`.
        readonly property color faint: "#7b8798"
        // The mockup's --accent, and --accent2 #22d3ee (cyan) replacing the
        // violet: the dual blue/cyan accent is most of the mockup's vibrance.
        // Ink stays #07101f: 5.9:1 on the new accent.
        readonly property color accent: "#5f8bff"
        readonly property color accent2: "#22d3ee"
        readonly property color onAccentInk: "#07101f"
        readonly property var blobs: []
        readonly property real radius: 12
        readonly property real radiusSm: 8
        readonly property real radiusXs: 4
        readonly property real tabHeight: 34
        readonly property real pad: 12
        readonly property real gap: 8
        readonly property bool glass: false
        readonly property bool uppercaseHeaders: false
    }

    readonly property QtObject studioGlass: QtObject {
        readonly property string key: "glass"
        readonly property string name: "Studio Glass"
        readonly property string tagline: "violet and teal light through frosted panels"
        readonly property color bg: "#05030c"
        readonly property color panel: "#17112a"
        readonly property color surface: "#241d42"
        // rgba(185, 167, 255, 43) — 43/255 = 16.86 % lavender hairline.
        readonly property color border: Qt.rgba(185 / 255, 167 / 255, 255 / 255, 43 / 255)
        readonly property color text: "#f1ecff"
        readonly property color muted: "#b4a7d1"
        // Raised from #8b7aa9 (4.74 panel / 4.10 surface): 5.30 / 4.59 / 5.95.
        readonly property color faint: "#96849f"
        readonly property color accent: "#c084fc"
        readonly property color accent2: "#5eead4"
        readonly property color onAccentInk: "#170a2b"
        // Blob(centre x, centre y, radius, colour, alpha) from theme.rs:97-101.
        // Centre and radius are fractions of the window; alpha is 0-255.
        readonly property var blobs: [
            { x: 0.10, y: -0.05, radius: 0.50, color: Qt.rgba(0x8b / 255, 0x5c / 255, 0xf6 / 255, 1), alpha: 77 },
            { x: 0.95, y: 0.05, radius: 0.42, color: Qt.rgba(0x2d / 255, 0xd4 / 255, 0xbf / 255, 1), alpha: 41 },
            { x: 0.70, y: 1.10, radius: 0.56, color: Qt.rgba(0xec / 255, 0x48 / 255, 0x99 / 255, 1), alpha: 36 }
        ]
        readonly property real radius: 14
        readonly property real radiusSm: 10
        readonly property real radiusXs: 6
        readonly property real tabHeight: 36
        readonly property real pad: 9
        readonly property real gap: 9
        readonly property bool glass: true
        readonly property bool uppercaseHeaders: false
    }

    readonly property QtObject broadcast: QtObject {
        readonly property string key: "broadcast"
        readonly property string name: "Broadcast"
        readonly property string tagline: "a near-black console with a red tally light"
        readonly property color bg: "#0a0a0b"
        readonly property color panel: "#141416"
        readonly property color surface: "#1e1e22"
        readonly property color border: "#2d2d34"
        readonly property color text: "#ffffff"
        readonly property color muted: "#9c9ca6"
        // Raised from #6a6a74 (3.44 panel / 3.11 surface): 5.39 / 4.87 / 5.80.
        readonly property color faint: "#8a8a95"
        readonly property color accent: "#ff3b30"
        readonly property color accent2: "#ff8a3d"
        // Dark ink on the tally red: #1a0000 on #ff3b30 is 5.67:1. White was
        // 3.55:1, which failed AA on every accent button in this theme.
        readonly property color onAccentInk: "#1a0000"
        readonly property var blobs: []
        readonly property real radius: 6
        readonly property real radiusSm: 4
        readonly property real radiusXs: 3
        readonly property real tabHeight: 34
        readonly property real pad: 10
        readonly property real gap: 8
        readonly property bool glass: false
        readonly property bool uppercaseHeaders: true
    }

    readonly property QtObject active: style === Theme.Style.Glass
                                          ? studioGlass
                                          : style === Theme.Style.Broadcast
                                            ? broadcast
                                            : graphite

    // ----------------------------------------------------------------- helpers

    function lerp(c1, c2, t) {
        return Qt.rgba(c1.r + (c2.r - c1.r) * t,
                       c1.g + (c2.g - c1.g) * t,
                       c1.b + (c2.b - c1.b) * t,
                       c1.a + (c2.a - c1.a) * t)
    }

    // theme.rs `shade`: multiply RGB, keep alpha.
    function shade(c, f) {
        return Qt.rgba(c.r * f, c.g * f, c.b * f, c.a)
    }

    // egui stores Color32 premultiplied, so `lerp_to_gamma` interpolates the
    // premultiplied components (and alpha) before un-premultiplying for QML.
    function lerpPremul(c1, c2, t) {
        const a = c1.a + (c2.a - c1.a) * t
        if (a <= 0)
            return Qt.rgba(0, 0, 0, 0)
        const p1r = c1.r * c1.a
        const p1g = c1.g * c1.a
        const p1b = c1.b * c1.a
        const p2r = c2.r * c2.a
        const p2g = c2.g * c2.a
        const p2b = c2.b * c2.a
        return Qt.rgba((p1r + (p2r - p1r) * t) / a,
                       (p1g + (p2g - p1g) * t) / a,
                       (p1b + (p2b - p1b) * t) / a,
                       a)
    }

    // theme.rs `on`: black or white by perceived luminance.
    function inkOn(c) {
        const l = 0.299 * c.r * 255 + 0.587 * c.g * 255 + 0.114 * c.b * 255
        return l > 150 ? "#000000" : "#ffffff"
    }

    // `inkOn`'s choice, kept wherever it already clears AA and swapped to the
    // other ink where it does not. That is right for the fixed palette, but a
    // fill the user picked (a Soundboard pad colour) can sit either side of
    // inkOn's 150 luma line: a 25 %-lightened teal/amber/green pad stayed white
    // at 2.97-3.59:1. A failing primary always swaps to a contrast above
    // 4.58:1, because the two curves cross at relative luminance 0.179 — a
    // white ink that fails means the fill is lighter than that cross-over.
    function legibleInk(bg) {
        const dark = Qt.rgba(0, 0, 0, 1)
        const light = Qt.rgba(1, 1, 1, 1)
        const preferDark = inkOn(bg) === "#000000"
        const primary = preferDark ? dark : light
        if (contrastRatio(primary, bg) >= 4.5)
            return primary
        return preferDark ? light : dark
    }

    // Secondary text on `bg`: the ink at 64 % while that still clears AA, full
    // ink where it does not. A 9 px second line at 64 % measured 2.88-4.24:1 on
    // every pad colour (docs/A11Y-GAPS.md §3), because 64 % ink over its own
    // fill lands close to the fill's luminance.
    function subInkOn(ink, bg) {
        const faded = Qt.rgba(ink.r, ink.g, ink.b, 0.64)
        return contrastRatio(composite(faded, bg), bg) >= 4.5
                ? faded : Qt.rgba(ink.r, ink.g, ink.b, 1)
    }

    // ------------------------------------------------------- contrast helpers
    // WCAG 2.1 relative luminance / contrast ratio. Used by the --verify a11y
    // cases to check the palette rather than trusting the audit's numbers.
    function channelLuminance(v) {
        return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)
    }

    function relativeLuminance(c) {
        return 0.2126 * channelLuminance(c.r)
                + 0.7152 * channelLuminance(c.g)
                + 0.0722 * channelLuminance(c.b)
    }

    function contrastRatio(c1, c2) {
        const a = relativeLuminance(c1)
        const b = relativeLuminance(c2)
        return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
    }

    // Flatten a translucent fill (e.g. accentSoft) over an opaque background.
    function composite(fg, bg) {
        return Qt.rgba(fg.r * fg.a + bg.r * (1 - fg.a),
                       fg.g * fg.a + bg.g * (1 - fg.a),
                       fg.b * fg.a + bg.b * (1 - fg.a),
                       1)
    }

    function setStyleByName(name) {
        const n = ("" + name).toLowerCase()
        if (n === "glass" || n === "studio glass" || n === "studioglass")
            style = Theme.Style.Glass
        else if (n === "broadcast")
            style = Theme.Style.Broadcast
        else
            style = Theme.Style.Graphite
    }

    // ------------------------------------------------------- resolved palette

    readonly property string themeName: highContrast ? "High Contrast" : active.name
    readonly property string themeKey: active.key
    readonly property string tagline: active.tagline

    readonly property bool glassy: !highContrast && active.glass && glassLevel > 0
    readonly property bool fullGlass: !highContrast && active.glass && glassLevel >= 2
    // theme.rs paint_backdrop: full glass 1.0, light glass 0.6, flat 0.
    readonly property real glassStrength: fullGlass ? 1.0 : (glassy ? 0.6 : 0.0)

    readonly property color bg: highContrast ? "#000000" : active.bg
    readonly property color panel: highContrast ? "#0a0a0a" : active.panel
    readonly property color surface: highContrast ? "#1c1c1c" : active.surface
    readonly property color border: highContrast ? "#bdbdbd" : active.border
    readonly property color text: highContrast ? "#ffffff" : active.text
    readonly property color muted: highContrast ? "#d4d4d4" : active.muted
    readonly property color faint: highContrast ? muted : active.faint
    // high contrast lightens the accent by 25 % in gamma space.
    readonly property color accent: highContrast ? lerp(active.accent, Qt.rgba(1, 1, 1, 1), 0.25) : active.accent
    readonly property color accent2: active.accent2
    // Resolved ink for text on the accent/danger fills.
    //
    // Do NOT rename this back to `onAccentInk`: QML parses a root-level
    // `onXxx` property as a signal handler and silently drops its binding, so
    // `Theme.onAccentInk` stayed black for every theme (found while adding the
    // a11y contrast check; qml.exe 6.8.3 reproduces it outside the app). The
    // palette objects keep the token name and `accentInk` is the single
    // resolved value every component reads.
    readonly property color accentInk: highContrast ? inkOn(accent) : active.onAccentInk

    // The three static Glass glows, in paint order. Empty on the flat shells.
    readonly property var blobs: active.blobs

    // theme.rs line_soft(): 17 % lavender hairline on Glass, 60 % border on the
    // flat shells, plain border under high contrast.
    readonly property color lineSoft: highContrast
                                      ? border
                                      : (active.glass ? active.border : shade(active.border, 0.75))

    // theme.rs chrome()/panel_fill(): on Studio Glass the panel is a violet
    // film at 88 % (§3.5) so text sits on a known background instead of
    // whatever blob is behind it, and the chrome is a lighter film at 72 % so
    // the blobs still read through the window edges. Graphite/Broadcast stay
    // fully opaque.
    readonly property color chrome: glassy ? Qt.rgba(0x17 / 255, 0x11 / 255, 0x2a / 255, 0.72) : bg
    readonly property color panelFill: glassy ? Qt.rgba(0x1a / 255, 0x13 / 255, 0x30 / 255, 0.88) : panel
    readonly property real chromeFillAlpha: glassy ? 0.72 : 1
    readonly property real panelFillAlpha: glassy ? 0.88 : 1

    // Glass body/sheen films from theme.rs:623-688.
    readonly property real glassBodyTopAlpha: 6 / 255
    readonly property real glassBodyEdgeAlpha: 14 / 255
    readonly property real glassSheenAlpha: 8 / 255
    readonly property real glassSheenEdgeAlpha: 16 / 255

    // Hover/pressed fills: surface -> white in gamma space, as in theme.rs:468-472.
    readonly property color hoverSurface: lerp(surface, Qt.rgba(1, 1, 1, 1), 0.08)
    readonly property color pressedSurface: lerp(surface, Qt.rgba(1, 1, 1, 1), 0.14)
    readonly property color hoverBorder: lerpPremul(lineSoft, Qt.rgba(1, 1, 1, 1), 0.14)

    // Resting input boundary (WCAG 1.4.11, 3:1). `border` is a hairline that
    // separates surfaces, not the edge that identifies a control: on the panel
    // it is 1.31:1 (Graphite), 1.38 Glass, 1.35 Broadcast, and the field fill
    // itself is only 1.11:1 from the panel, so a resting text field read as a
    // blank patch of panel (docs/A11Y-GAPS.md §3). 68 % along the existing
    // border -> faint ramp is the first step that clears 3:1 against both the
    // fill and the panel (3.03 / 3.58 / 3.21 on the fill, 3.37 / 3.89 / 3.55 on
    // the panel) without reading as a second, louder outline. Hover steps one
    // notch further, so a hovered field is never dimmer than a resting one
    // (4.27 / 5.02 / 4.49).
    readonly property color fieldEdge: lerp(border, faint, 0.68)
    readonly property color fieldEdgeHover: lerp(fieldEdge, muted, 0.5)

    // Selection fill: theme.rs `accent().linear_multiply(0.35)`, i.e. the
    // palette accent at 35 % alpha over the panel.
    readonly property color selectionFill: Qt.rgba(accent.r, accent.g, accent.b, 0.35)
    readonly property color accentSoft: Qt.rgba(accent.r, accent.g, accent.b, 0.20)
    readonly property color accentDim: Qt.rgba(accent.r, accent.g, accent.b, 0.42)

    // Selection edge (WCAG 1.4.11, 3:1). `accentDim` (42 %) measures 2.32
    // Graphite / 2.23 Glass / 1.80 Broadcast against the panel, so a selected
    // button's state rested on its DemiBold label alone. 75 % of the same
    // accent keeps the hue the selected fill already has (accentSoft) and
    // clears 3:1 on the panel and on a surface in all three shells: 4.76 /
    // 4.41 / 3.36 on panel, 4.44 / 4.00 / 3.12 on surface. It stays the accent
    // hue on purpose: selection already reads as accent (the fill), so this is
    // only a stronger edge, not a second meaning (unlike the focus ring, which
    // docs/wip/focus/Decision.md keeps off Broadcast's tally red).
    readonly property color selectedEdge: Qt.rgba(accent.r, accent.g, accent.b, 0.75)

    // Convenience track colour (mirrors the old ui-qt Theme.qml); not a
    // theme.rs token.
    readonly property color track: glassy ? Qt.rgba(1, 1, 1, 0.09) : surface

    // theme.rs window shadow: black alpha 110, y offset 10, blur 40.
    readonly property color shadow: Qt.rgba(0, 0, 0, 110 / 255)

    // Geometry tokens.
    readonly property real radius: active.radius          // radiusPanel
    readonly property real radiusSm: active.radiusSm      // radiusControl
    readonly property real radiusXs: active.radiusXs      // radiusBadge
    readonly property real radiusPanel: active.radius
    readonly property real radiusControl: active.radiusSm
    readonly property real radiusBadge: active.radiusXs
    readonly property real tabHeight: Math.round(active.tabHeight * textScale)
    // pad/gap stay as aliases for one release (docs/UI-REFRESH.md §3.1): they
    // now resolve to the spacing scale, not to per-theme values.
    readonly property real pad: space4
    readonly property real gap: space3
    readonly property bool uppercaseHeaders: active.uppercaseHeaders

    // ------------------------------------------------------- elevation (§3.5)
    // Level 0 (docks) never gets a shadow: no extra blended quads in the 60 fps
    // path. Only popups (level 1) and modals (level 2) carry one.
    readonly property color shadowPopup: Qt.rgba(0, 0, 0, 0.45)
    readonly property int shadowPopupY: 8
    readonly property int shadowPopupBlur: 24
    readonly property color shadowModal: Qt.rgba(0, 0, 0, 0.55)
    readonly property int shadowModalY: 18
    readonly property int shadowModalBlur: 48
    readonly property color modalFill: glassy ? "#1d1636" : active.panel
    readonly property color popupFill: glassy ? "#241d42" : "#0c0f18"
    readonly property color scrim: Qt.rgba(0, 0, 0, active.glass ? 0.45 : 0.55)
    readonly property color disabledText: faint

    // Semantic status colours are fixed across shells (theme.rs:354-365).
    readonly property color live: "#e5484d"
    readonly property color rec: "#e5484d"
    readonly property color ok: "#46c97a"

    // ---- design-kit aliases -------------------------------------------------------------
    // The mockups and the wave-1 components use the kit's names. These are aliases, not new
    // values: one place to change if the kit's vocabulary is renamed again. The kit's radius
    // ladder (3/6/8/12/14) maps onto badge (3-6), control (4-10), inner (control) and panel
    // (6-14) because each theme style has its own corner values.
    readonly property color line: lineSoft
    readonly property color good: ok
    // Keyboard focus ring. Accent everywhere except Broadcast, whose accent IS the tally red
    // (measured dE76 23.2 from live): a red ring would read as on air. See wip/focus/Decision.md.
    readonly property color focusRing: (highContrast || style === Theme.Style.Broadcast) ? text : accent
    readonly property real focusOffset: 2
    readonly property color bad: live
    readonly property real radiusMd: radiusSm
    readonly property real radiusLg: radius
    readonly property color warn: "#f2c04a"

    // ------------------------------------------------- shell compatibility API
    // The old ui-qt components read these short names. They are aliases, not
    // new tokens, so the parity values above stay authoritative.
    readonly property color hover: hoverSurface
    readonly property color pressed: pressedSurface
    readonly property bool glass: glassy
    // Windows "Show animations" (seed from main.cpp's systemReduceMotion). A
    // 0 ms Behavior/Flickable still lands on its final value, so this removes
    // motion without changing geometry.
    property bool reduceMotion: typeof systemReduceMotion !== "undefined"
                                ? systemReduceMotion : false
    readonly property int animMs: reduceMotion ? 0 : 90
    readonly property color meter: "#46c97a"
    readonly property color meterHot: "#f2c04a"
    readonly property color meterPeak: "#e5484d"

    // ------------------------------------------------- mockup-exact literals
    // The owner ordered 1:1 parity with docs/mockups/ui-studio-v4.html
    // (2026-12-06). The mockup's vibrance colours sit OUTSIDE theme.rs's fixed
    // status set (live/ok/warn above mirror theme.rs:354-365 and stay put), so
    // the surfaces the mockup draws read these hexes verbatim; nothing here is
    // mirrored in theme.rs. One place, no scattered literals.
    readonly property color mockLive: "#ff4d6d"     // --live: REC pill, tile dot, clip lamp
    readonly property color mockGood: "#37e0a0"    // --good: meter green zone
    readonly property color mockWarn: "#ffc04d"    // --warn: meter amber zone, PVW edge, .db.hot, M-on
    readonly property color mockWell: "#05070d"    // well fill: stat bars, fader rails, cmdk box
    readonly property color mockShell: "#070912"   // --shell: app-bar fill
    readonly property color mockInset: "#141c2e"   // hmeter inset ring
    readonly property color mockClipCap: "#241016" // unlit clip cap
    readonly property color mockBox: "#0b0e18"     // track chips + LUFS boxes
    readonly property color mockMaster: "#0d1019"  // master block fill
    readonly property color mockTrOff: "#3f4859"   // track-chip off ink, slash-eye
    readonly property color mockTrOn: "#cfe0ff"    // track-chip on ink
    readonly property color mockKnobA: "#5a6577"   // fader knob gradient, top
    readonly property color mockKnobB: "#2b3240"   // fader knob gradient, bottom
    readonly property color mockKnobEdge: "#39425a"
    readonly property color mockKeyA: "#151a26"    // M/S key gradient, top
    readonly property color mockKeyB: "#0f131d"    // M/S key gradient, bottom
    readonly property color mockHotInk: "#ffe6b0"  // M-on ink
    readonly property color mockMonInk: "#d8fbff"  // monitor-on ink
    readonly property color mockTag: "#5f6a7a"     // PGM/PVW corner tag ink
    readonly property color mockInk: "#eaf1ff"     // PGM scene-name ink, peak-hold bar
    readonly property color lockOff: "#5d6779"     // sources lock, off
    readonly property color lockOn: "#9db4ff"      // sources lock, on
    readonly property color clipInk: "#ff9dac"     // .chip.clip ink

    // The mockup's radius rungs below the 12/8/4 ladder: tiles/seg/master boxes
    // at 6, meter wells/seg tiles/keys at 3, bars/sparks at 2. Flat shells only;
    // Glass/Broadcast keep their own ladder for everything above.
    readonly property real radius6: 6
    readonly property real radius3: 3
    readonly property real radius2: 2
}
