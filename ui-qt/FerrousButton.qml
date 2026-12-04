import QtQuick
import QtQuick.Controls

// Flat Ferrous button with explicit HoverHandler feedback.
//
// Hover/press colours animate over Theme.animMs (90 ms), matching the hover
// benchmark. The Button's own `hovered` is kept for keyboard/focus cases, but
// the HoverHandler is what drives the tint here.
Button {
    id: control

    property bool accent: false
    property bool danger: false
    property bool compact: false
    property bool selected: false

    hoverEnabled: true
    implicitHeight: compact ? 22 : 30
    leftPadding: compact ? 8 : 12
    rightPadding: compact ? 8 : 12
    font.family: Theme.uiFont
    font.pixelSize: compact ? 10 : 12
    font.weight: (accent || selected) ? Font.DemiBold : Font.Normal

    HoverHandler { id: hover }

    contentItem: Text {
        text: control.text
        font: control.font
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        color: {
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
            return hover.hovered ? Theme.text : Theme.muted;
        }
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    background: Rectangle {
        radius: Theme.radiusSm
        color: {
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
        border.width: control.visualFocus ? 2 : 1
        border.color: {
            if (control.visualFocus)
                return (control.accent || control.danger) ? Theme.accentInk : Theme.text;
            if (control.accent || control.danger)
                return "transparent";
            if (control.selected || control.checked || hover.hovered)
                return Theme.accent;
            return Theme.border;
        }
        Behavior on color { ColorAnimation { duration: Theme.animMs; easing.type: Easing.OutCubic } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
