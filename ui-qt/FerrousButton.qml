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
            if (control.accent || control.danger)
                return Theme.accentInk;
            if (control.selected)
                return Theme.accent;
            if (control.checked)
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
        border.width: 1
        border.color: {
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
