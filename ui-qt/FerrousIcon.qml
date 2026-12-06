import QtQuick

// FerrousIcon.qml — one icon from the vocabulary in docs/wip/ui-tail/ICON-SET.md.
//
// WHY THIS EXISTS. The shell draws icons as Segoe MDL2 Assets characters in a `Text`: 90 reference
// sites across 34 files, 47 private-use codepoints, and no single place that says which codepoint
// means what. In one panel the gear is "settings" and in the next it is "audio devices"; the palette
// and the source row disagree about what a streaming output looks like. This item is that single
// place for the meanings the shell already draws: a call site writes `name: "record"` instead of
// memorising "\uE7C8", and a typo fails loudly instead of rendering a tofu box in review.
//
// IT IS A STOP-GAP, ON PURPOSE. The designed set is the vector sheet in ui-qt/icons/ (40 svgs on a
// 24-unit grid, 1.7 stroke, kebab-case names, manifest.json). That sheet is not registered yet, its
// tint is a build-time step, and it has no asset for edit / more / minus — the three actions DockRail
// needs first (ICON-SET.md §7). So this file maps names to MDL2 codepoints and draws a `Text`.
//
// Why a Text and not the sheet's paths, when SourceRow already draws the lock as a Shape:
//   - a Text glyph is a cached font atlas; 90 of them cost nothing after the first rasterisation;
//   - a Shape is a per-item triangulation and upload — SourceRow justified exactly one on a repeated
//     row (docs/GPU-BUDGET.md), generalising it to every icon is a GPU regression with no decision;
//   - the sheet's real destination is a pre-tinted `Image` (icons/Icon.qml), not a Shape, so the
//     name a call site passes here survives that swap unchanged.
//
// WHEN THE SHEET LANDS. Replace the `Text` below with `Icon { name: root.name; size: root.size;
// color: root.tone; tinted: true }`. Every call site keeps its `name`; nothing outside this file
// changes. Do not wire both components at once.
//
// CONTRACT. Integer sizes from the Theme ladder (12/16/20/24, ICON-SET.md §2), a Theme token in
// `tone` (§3), no raw hex, no animation, no effect, no asset, no C++.
//
//     FerrousIcon { name: "record"; size: Theme.iconMd; tone: Theme.live }
//
// The glyph is decorative (Accessible.ignored), exactly like every existing icon Text: the button,
// row or chip around it carries Accessible.name, so a screen reader never hears a private-use
// character. An unknown name draws nothing and warns once per instance; the shell's zero-warning
// evidence gate then treats the typo as a review failure.

Item {
    id: root

    // A name from ICON-SET.md §4. This is the only property a call site should need.
    property string name: ""

    // A rung of the ladder, in pixels. Passed a Theme token; clamped so an icon never goes below
    // the 9 px text floor.
    property int size: Theme.iconMd

    // A Theme colour token. Structural meanings take Theme.muted / text / faint; only a state takes
    // a semantic one (live, warn, ok). There is no semantic default: an icon is structural unless
    // the caller says otherwise.
    property color tone: Theme.muted

    // Escape hatch: a raw MDL2 codepoint, for a meaning the table below does not have yet. Keep it
    // out of new call sites — add the name to the table and to ICON-SET.md instead.
    property string glyph: ""

    // The integer handed to the font. Qt 6.8.3 silently drops a fractional pixel size, so the
    // rounding is not cosmetic.
    readonly property int pixelSize: Math.max(Theme.fontMicro, Math.round(root.size))

    // What is actually drawn. Empty means "this name has no glyph yet".
    readonly property string resolvedGlyph: root.glyph !== "" ? root.glyph : root._lookup(root._key)

    // False when `name` is set but absent from the table, for tooling and tests.
    readonly property bool known: root.name === "" || root.glyph !== ""
                                  || root._lookup(root._key) !== ""

    readonly property string _key: root.name.trim().toLowerCase()

    // Once per instance, never per binding re-evaluation: a 40-icon panel with one bad name is one
    // warning, not forty.
    property bool _warned: false

    implicitWidth: root.pixelSize
    implicitHeight: root.pixelSize

    // The meaning lives on the control around the icon, not on the icon.
    Accessible.ignored: true

    // The vocabulary. One name, one meaning; the codepoint is what renders today, not the target.
    // Grouped as in ICON-SET.md §4. Comments mark the two codepoints that are provisional because
    // the vector sheet has the asset but the codepoint is a borrowed shape.
    function _lookup(n) {
        switch (n) {
        // transport
        case "record":        return "\uE7C8"
        case "replay":        return "\uE81C"
        case "play":          return "\uE768"
        case "stream":        return "\uE93E"
        // status
        case "check":         return "\uE73E"
        case "warning":       return "\uE7BA"
        case "info":          return "\uE946"
        case "diagnostics":   return "\uE946"   // provisional: borrows info, sheet has no asset
        // actions and chrome
        case "plus":          return "\uE710"
        case "minus":         return "\uE738"
        case "close":         return "\uE711"
        case "edit":          return "\uE70F"
        case "more":          return "\uE712"
        case "search":        return "\uE721"
        case "refresh":       return "\uE72C"
        case "filter":        return "\uE71C"
        case "power":         return "\uE7E8"
        case "scissors":      return "\uE8C6"
        case "settings":      return "\uE713"
        case "save":          return "\uE74E"
        case "restore":       return "\uE777"
        case "reset":         return "\uE7A7"
        case "import":        return "\uE896"
        case "colour":        return "\uE790"
        case "gauge":         return "\uE9D9"
        case "layout":        return "\uE8A1"
        // state and toggles
        case "eye":           return "\uE7B3"
        case "eye-off":       return "\uE7B4"
        case "lock":          return "\uE72E"
        // navigation
        case "chevron-down":  return "\uE70D"
        case "chevron-up":    return "\uE70E"
        case "chevron-right": return "\uE76C"
        // sources and media
        case "camera":        return "\uE722"
        case "vcam":          return "\uE714"
        case "display":       return "\uE7F4"
        case "microphone":    return "\uE720"
        case "speaker":       return "\uE8D6"
        case "browser":       return "\uE774"
        case "link":          return "\uE71B"
        case "source":        return "\uE8B7"   // provisional: a folder stands in for "a source"
        case "scene":         return "\uE8A5"   // provisional: sheet has the layer stack
        case "chat":          return "\uE8BD"
        case "transition":    return "\uE81E"
        }
        return ""
    }

    function _checkName() {
        if (root._warned || root.name === "" || root.glyph !== "" || root.resolvedGlyph !== "")
            return
        root._warned = true
        console.warn("[FerrousIcon] no glyph for \"" + root.name
                     + "\" — see docs/wip/ui-tail/ICON-SET.md §4")
    }

    onNameChanged: root._checkName()
    Component.onCompleted: root._checkName()

    Text {
        anchors.centerIn: parent
        text: root.resolvedGlyph
        color: root.tone
        font.family: Theme.iconFont
        font.pixelSize: root.pixelSize
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        // The glyph must not be elided or wrapped: a 12 px chevron in a 12 px box would otherwise
        // lose a stroke to the implicit width.
        wrapMode: Text.NoWrap
        elide: Text.ElideNone
    }
}
