import QtQuick
import QtQuick.Controls

// One Ferrous checkbox (docs/UI-REFRESH.md §4 C11): an 18 px rounded box with
// an accent fill + accentInk check when on, a 12 px label to the right, and a
// 2 px text ring on keyboard focus. The stock square box is gone.
//
// States (docs/UI-REFRESH.md §3.6): rest / hover (hover fill + hoverBorder) /
// pressed (pressed fill) / focus (2 px text ring) / invalid (warn border) /
// disabled (disabledOpacity).
CheckBox {
    id: control

    implicitHeight: Theme.controlSm
    spacing: Theme.space3
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    hoverEnabled: true
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    // Marks the box in the warn colour (a required acknowledgement not given).
    property bool invalid: false

    indicator: Rectangle {
        implicitWidth: 18
        implicitHeight: 18
        x: control.leftPadding
        y: control.topPadding + (control.availableHeight - height) / 2
        radius: Theme.radiusXs
        color: control.checked ? (control.down ? Qt.darker(Theme.accent, 1.18) : Theme.accent)
                               : control.down ? Theme.pressed
                                              : control.hovered ? Theme.hover : "transparent"
        border.width: control.checked ? 0 : Theme.borderWidth
        border.color: control.invalid ? Theme.warn
                                      : control.visualFocus ? Theme.text
                                                            : control.hovered ? Theme.hoverBorder
                                                                              : Theme.border
        Behavior on color { ColorAnimation { duration: Theme.animMs } }

        Text {
            anchors.centerIn: parent
            visible: control.checked
            text: "\uE73E"                      // Segoe MDL2 Assets: check mark
            color: Theme.accentInk
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconSm
        }

        // The 2 px keyboard ring: inside the 18 px box so nothing moves.
        Rectangle {
            anchors.fill: parent
            anchors.margins: -Theme.focusWidth
            radius: parent.radius + Theme.focusWidth
            color: "transparent"
            border.width: Theme.focusWidth
            border.color: Theme.text
            visible: control.visualFocus
        }
    }

    contentItem: Text {
        leftPadding: control.indicator.width + control.spacing
        text: control.text
        color: control.enabled ? (control.checked ? Theme.text : Theme.muted)
                               : Theme.disabledText
        font: control.font
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
    }
}
