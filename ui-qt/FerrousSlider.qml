import QtQuick
import QtQuick.Controls

// One Ferrous slider (docs/UI-REFRESH.md §3.6/§4 C10). Horizontal is the form
// slider: 4 px track, accentDim fill (accent while dragged), 12 px round handle.
// Vertical is the mixer fader: 6 px track and a 20x10 key.
//
// States: rest / hover (handle lightens, border accent) / pressed (accent) /
// focus (2 px text ring around the handle, so the ring never moves the layout) /
// disabled (disabledOpacity). `dimmed` greys the fill for a muted channel.
//
// Geometry uses visualPosition, which for a vertical slider is 0 at the top
// (the maximum) — the fill therefore grows from the bottom edge up to the key.
Slider {
    id: control

    // Fill goes faint (a muted strip, an unavailable master).
    property bool dimmed: false

    hoverEnabled: true
    implicitWidth: vertical ? 26 : 120
    implicitHeight: vertical ? 120 : 20
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    background: Rectangle {
        readonly property int thickness: control.vertical ? 6 : 4
        x: control.vertical ? (control.width - thickness) / 2 : control.leftPadding
        y: control.vertical ? control.topPadding : (control.height - thickness) / 2
        width: control.vertical ? thickness : control.availableWidth
        height: control.vertical ? control.availableHeight : thickness
        radius: thickness / 2
        color: Theme.track

        Rectangle {
            x: 0
            y: control.vertical ? control.visualPosition * parent.height : 0
            width: control.vertical ? parent.width
                                    : control.visualPosition * parent.width
            height: control.vertical ? parent.height - y : parent.height
            radius: parent.radius
            color: control.dimmed ? Theme.faint
                                  : control.pressed ? Theme.accent : Theme.accentDim
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }
    }

    handle: Rectangle {
        x: control.vertical ? control.leftPadding + (control.availableWidth - width) / 2
                            : control.leftPadding + control.visualPosition
                              * (control.availableWidth - width)
        y: control.vertical ? control.topPadding + control.visualPosition
                              * (control.availableHeight - height)
                            : control.topPadding + (control.availableHeight - height) / 2
        implicitWidth: control.vertical ? 20 : 12
        implicitHeight: control.vertical ? 10 : 12
        radius: control.vertical ? 3 : width / 2
        color: control.pressed ? Theme.accent
                               : control.hovered ? Qt.lighter(Theme.accent, 1.12)
                                                 : (control.vertical ? Theme.surface : Theme.text)
        border.width: Theme.borderWidth
        border.color: control.hovered || control.pressed ? Theme.accent : Theme.border
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }

        // 2 px keyboard ring outside the key; the key itself does not move.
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
}
