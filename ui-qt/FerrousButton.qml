import QtQuick
import QtQuick.Controls

// Flat Ferrous button with the documented state model (docs/UI-REFRESH.md §3.6):
//
//   rest      surface fill, 1 px border, muted label
//   hover     hoverSurface + hoverBorder, text label
//   pressed   pressedSurface, text label (no motion)
//   focus     2 px text ring (accentInk on an accent/danger fill); the ring lives
//             on the anchored background, so it never changes the layout
//   selected  accentSoft fill + accentDim border, full-contrast label
//   disabled  fill and border at 40 %, faint label, hover ignored
//
// The only fill alphas are hover 0.08, pressed 0.14, selected 0.20 and disabled
// 0.40 — no component invents another one.
Button {
    id: control

    property bool accent: false
    property bool danger: false
    property bool compact: false
    property bool selected: false
    // Icon-only button: 24x24 hit area with a 16 px Segoe MDL2 glyph. Always set
    // Accessible.name and a ToolTip on the call site.
    property bool iconOnly: false
    property string glyph: ""
    // Corner radius of the fill. Segmented controls pass 0 for inner segments.
    property real radius: Theme.radiusSm

    hoverEnabled: true
    implicitHeight: iconOnly ? Theme.controlSm : (compact ? Theme.controlSm : 30)
    implicitWidth: iconOnly ? Theme.controlSm : implicitContentWidth + leftPadding + rightPadding
    leftPadding: iconOnly ? 0 : (compact ? Theme.space3 : Theme.space4)
    rightPadding: iconOnly ? 0 : (compact ? Theme.space3 : Theme.space4)
    font.family: Theme.uiFont
    font.pixelSize: compact || iconOnly ? Theme.fontTable : Theme.fontBody
    font.weight: (accent || selected) ? Font.DemiBold : Font.Normal
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    HoverHandler { id: hover; enabled: control.enabled }

    contentItem: Text {
        text: control.glyph !== "" ? control.glyph : control.text
        font: control.glyph !== ""
              ? Qt.font({ family: Theme.iconFont, pixelSize: Theme.iconMd })
              : control.font
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        color: {
            if (!control.enabled)
                return Theme.disabledText;
            // Keyboard focus is signalled by the 2 px ring below; the label goes
            // to full text contrast in every non-filled state so the ring never
            // relies on colour alone.
            if (control.visualFocus && !(control.accent || control.danger))
                return Theme.text;
            // Dark ink on the red accent/danger fills: AA in all three themes
            // (Broadcast's white on #ff3b30 was 3.55:1).
            if (control.danger)
                return "#120306";
            if (control.accent)
                return Theme.accentInk;
            if (control.selected || control.checked)
                return Theme.text;
            // `down` keeps the label at full contrast even if the pointer left
            // the control mid-press: muted on the pressed fill measured 3.77:1
            // (Graphite) / 3.95:1 (Broadcast).
            return (hover.hovered || control.down) ? Theme.text : Theme.muted;
        }
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    background: Rectangle {
        radius: control.radius
        color: {
            if (!control.enabled)
                return Qt.rgba(control.selected ? Theme.accent.r : Theme.surface.r,
                               control.selected ? Theme.accent.g : Theme.surface.g,
                               control.selected ? Theme.accent.b : Theme.surface.b,
                               control.selected ? 0.20 : 0.40);
            if (control.accent) {
                if (control.down)
                    return Qt.darker(Theme.accent, 1.18);
                if (hover.hovered)
                    return Qt.lighter(Theme.accent, 1.12);
                return Theme.accent;
            }
            if (control.danger) {
                if (control.down)
                    return Qt.darker(Theme.rec, 1.18);
                if (hover.hovered)
                    return Qt.lighter(Theme.rec, 1.12);
                return Theme.rec;
            }
            if (control.selected || control.checked)
                return Theme.accentSoft;
            if (control.down)
                return Theme.pressed;
            if (hover.hovered)
                return Theme.hover;
            return Theme.surface;
        }
        // 2 px keyboard ring. The background is anchored to the control, so the
        // width change cannot move the layout (no padding change).
        border.width: control.visualFocus ? Theme.focusWidth : Theme.borderWidth
        border.color: {
            if (!control.enabled)
                return Qt.rgba(Theme.border.r, Theme.border.g, Theme.border.b, 0.40);
            if (control.visualFocus)
                return (control.accent || control.danger) ? Theme.accentInk : Theme.text;
            if (control.accent || control.danger)
                return "transparent";
            if (control.selected || control.checked)
                return Theme.accentDim;
            if (hover.hovered)
                return Theme.hoverBorder;
            return Theme.border;
        }
        Behavior on color { ColorAnimation { duration: Theme.animMs; easing.type: Easing.OutCubic } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
