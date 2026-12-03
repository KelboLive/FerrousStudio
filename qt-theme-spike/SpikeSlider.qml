import QtQuick
import QtQuick.Controls

// Themed horizontal slider (egui slider width 130, 4 px track).
Slider {
    id: control

    implicitHeight: 22
    leftPadding: 0
    rightPadding: 0

    background: Item {
        x: control.leftPadding
        y: control.topPadding + control.availableHeight / 2 - height / 2
        width: control.availableWidth
        height: 4

        Rectangle {
            anchors.fill: parent
            radius: 2
            color: Theme.track
        }
        Rectangle {
            width: control.visualPosition * parent.width
            height: parent.height
            radius: 2
            color: Theme.accent
        }
    }

    handle: Rectangle {
        x: control.leftPadding + control.visualPosition * (control.availableWidth - width)
        y: control.topPadding + control.availableHeight / 2 - height / 2
        width: 14
        height: 14
        radius: 7
        color: control.hovered || control.pressed ? Theme.text : Theme.surface
        border.width: 1
        border.color: control.pressed ? Theme.accent : Theme.lineSoft
    }
}
