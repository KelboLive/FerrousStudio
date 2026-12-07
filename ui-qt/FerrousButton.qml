import QtQuick
import QtQuick.Controls

// Ferrous button — the one button every panel uses, restyled to the UI kit's
// state model (docs/mockups/ui-kit.html "Focus" cell, docs/mockups/README.md
// "State"):
//
//   rest      surface (or accent / rec / accentSoft) fill, 1 px border, muted label
//   hover     fill + 4.5 % white, hoverBorder, label at full contrast (90 ms)
//   pressed   1 px down, fill at -8 % brightness
//   focus     2 px accent ring, 2 px outside the fill; keyboard only
//   selected  accentSoft fill + accentDim border (also the `checked` look)
//   disabled  40 % opacity, hover ignored, no ring
//
// Fill alphas are never hand-rolled per call site: hover and press are derived
// from the rest fill (white overlay 0.045, shade 0.92), so accent, danger,
// selected and plain buttons all move by the same amount.
//
// Public surface is unchanged from the 1.1.x component (accent, danger,
// compact, selected, iconOnly, glyph, radius, plus stock Button: text,
// checkable/checked, enabled, Accessible.*, ToolTip.*, onClicked). The focus
// ring moved out of `background` into a sibling `focusRing` so it can be drawn
// 2 px outside the plate without changing layout; `background` is still the
// same Rectangle with the same border, and a call site that supplies its own
// `background` still wins and still owns its own focus treatment (no second
// ring is drawn — see `focusRing.visible`).
Button {
    id: control

    property bool accent: false
    property bool danger: false
    // The mockup's `.chip.live` fill (#ff4d6d) on the app bar's REC pill. A
    // separate flag from `danger` because danger stays the theme's own rec
    // token everywhere else; the label ink stays the AA-safe dark ink
    // (white on #ff4d6d is 3.2:1 — the mockup's white fails the text floor).
    property bool liveChip: false
    // The mockup's `.btn.ghost` (transparent fill, 1 px line): the app bar's
    // trailing key, the Scenes Configure button, the prevbar chips.
    property bool ghost: false
    property bool compact: false
    property bool selected: false
    // Icon-only button: 24x24 hit area with a 16 px Segoe MDL2 glyph. Always set
    // Accessible.name and a ToolTip on the call site.
    property bool iconOnly: false
    property string glyph: ""
    // A sheet icon name (ui-qt/icons); when set it replaces `glyph`/`text`.
    property string iconName: ""
    // Corner radius of the fill. Segmented controls pass 0 for inner segments.
    property real radius: Theme.radiusSm

    // White at `t` laid over `c`, keeping c's own alpha: the kit's hover is an
    // overlay, not a second fill, so a translucent selected wash keeps its alpha.
    function lift(c, t) {
        return Qt.rgba(c.r + (1 - c.r) * t,
                       c.g + (1 - c.g) * t,
                       c.b + (1 - c.b) * t,
                       c.a)
    }

    // The fill before hover/press. Accent and danger are fills, not tints.
    readonly property color restFill: {
        if (control.selected || control.checked)
            return Theme.accentSoft
        if (control.accent)
            return Theme.accent
        if (control.liveChip)
            return Theme.mockLive
        if (control.danger)
            return Theme.rec
        if (control.ghost)
            return "transparent"
        return Theme.surface
    }

    hoverEnabled: true
    // The label/icon ink, in one place so the MDL2 Text and the sheet Icon can
    // never disagree about state colour.
    readonly property color ink: {
        if (!control.enabled)
            return Theme.disabledText;
        // Dark ink on the red accent/danger fills: AA in all three themes
        // (Broadcast's white on #ff3b30 was 3.55:1).
        if (control.danger)
            return "#120306";
        if (control.liveChip)
            return "#120306";
        if (control.accent)
            return Theme.accentInk;
        if (control.selected || control.checked)
            return Theme.text;
        // `down` and `visualFocus` keep the label at full contrast even if
        // the pointer left the control mid-press: muted on the pressed fill
        // measured 3.77:1 (Graphite) / 3.95:1 (Broadcast).
        return (control.visualFocus || hover.hovered || control.down) ? Theme.text
                                                                      : Theme.muted;
    }
    implicitHeight: iconOnly ? Theme.controlSm : (compact ? Theme.controlSm : 30)
    implicitWidth: iconOnly ? Theme.controlSm : implicitContentWidth + leftPadding + rightPadding
    leftPadding: iconOnly ? 0 : (compact ? Theme.space3 : Theme.space4)
    rightPadding: iconOnly ? 0 : (compact ? Theme.space3 : Theme.space4)
    font.family: Theme.uiFont
    font.pixelSize: compact || iconOnly ? Theme.fontTable : Theme.fontBody
    font.weight: (accent || selected) ? Font.DemiBold : Font.Normal
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    // Press: the whole control (plate, label, ring) drops 1 px. A transform, so
    // nothing reflows; instant, because a 1 px move eased over 60 ms reads as a
    // wobble rather than as contact.
    transform: Translate { y: control.down && control.enabled ? 1 : 0 }

    HoverHandler { id: hover; enabled: control.enabled }

    // 2 px accent ring, 2 px outside the plate (ui-kit "Focus": outline 2 px,
    // offset 2 px, radius = the control's). Behind the plate (z: -1) so the
    // fill masks its inner edge and only the offset ring is visible; nothing
    // about it is part of the control's geometry.
    Rectangle {
        id: focusRing
        z: -1
        anchors.fill: parent
        anchors.margins: -(Theme.focusWidth + Theme.space1)
        radius: control.radius
        color: "transparent"
        border.width: Theme.focusWidth
        // Dark ink would disappear against the panel; on an accent/danger fill
        // the ring is text-coloured, on every other fill it is the accent.
        border.color: (control.accent || control.danger || control.liveChip) ? Theme.text : Theme.accent
        // visualFocus is activeFocus restricted to the keyboard (Tab / shortcut),
        // so a mouse click focuses the button without drawing the ring. A call
        // site that replaces `background` draws its own focus treatment
        // (Settings rail, FerrousSegmented) and must not get a second ring.
        visible: control.visualFocus && control.enabled && control.background === plate
    }

    contentItem: Item {
        implicitWidth: control.iconName !== "" ? Theme.iconMd : label.implicitWidth
        implicitHeight: control.iconName !== "" ? Theme.iconMd : label.implicitHeight

        Text {
            id: label
            visible: control.iconName === ""
            anchors.centerIn: parent
            text: control.glyph !== "" ? control.glyph : control.text
            font: control.glyph !== ""
                  ? Qt.font({ family: Theme.iconFont, pixelSize: Theme.iconMd })
                  : control.font
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
            elide: Text.ElideRight
            color: control.ink
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        Icon {
            anchors.centerIn: parent
            visible: control.iconName !== ""
            name: control.iconName
            size: Theme.iconMd
            color: control.ink
            tinted: true
        }
    }

    background: Rectangle {
        id: plate
        radius: control.radius
        color: {
            // Disabled is the 40 % item opacity above, applied once. The fill no
            // longer dims itself on top of that (0.40 fill x 0.40 item = 0.16).
            if (!control.enabled)
                return control.restFill;
            // A transparent rest fill cannot be "lifted" (lift keeps the alpha),
            // so the ghost's hover/press are the kit's own wallpaper values.
            if (control.ghost) {
                if (control.down)
                    return Theme.pressed;
                if (hover.hovered)
                    return Theme.hover;
                return "transparent";
            }
            if (control.down)
                return Theme.shade(control.restFill, 0.92);
            if (hover.hovered)
                return control.lift(control.restFill, 0.045);
            return control.restFill;
        }
        border.width: Theme.borderWidth
        border.color: {
            if (!control.enabled)
                return Theme.border;
            if (control.accent || control.danger || control.liveChip)
                return "transparent";
            if (control.selected || control.checked)
                return Theme.selectedEdge;
            if (hover.hovered || control.down)
                return Theme.hoverBorder;
            return Theme.border;
        }
        Behavior on color { ColorAnimation { duration: Theme.animMs; easing.type: Easing.OutCubic } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
