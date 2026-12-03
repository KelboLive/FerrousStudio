import QtQuick
import QtQuick.Controls

TabButton {
    id: control

    hoverEnabled: true
    implicitHeight: 30
    leftPadding: 8
    rightPadding: 8

    contentItem: Text {
        text: control.text
        font.family: Theme.uiFont
        font.pixelSize: 11
        font.bold: control.checked
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        color: control.checked ? Theme.text
                               : control.hovered ? Theme.text : Theme.textDim
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    background: Rectangle {
        radius: 6
        color: control.checked ? Theme.surface
                               : control.hovered ? Theme.hover : "transparent"
        border.width: 1
        border.color: control.checked ? Theme.line : "transparent"
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
