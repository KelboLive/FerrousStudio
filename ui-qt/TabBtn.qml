import QtQuick
import QtQuick.Controls

// TabBar delegate: transparent when idle, accent underline when current.
TabButton {
    id: control

    hoverEnabled: true
    implicitHeight: Theme.tabHeight - 8
    leftPadding: 10
    rightPadding: 10

    HoverHandler { id: hover }

    contentItem: Text {
        text: control.text
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontTable
        font.weight: control.checked ? Font.DemiBold : Font.Normal
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        color: control.checked ? Theme.text
                               : hover.hovered ? Theme.text : Theme.muted
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    background: Rectangle {
        color: control.checked ? Theme.accentSoft
                               : hover.hovered ? Theme.hover
                                               : "transparent"
        radius: Theme.radiusSm

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 2
            height: 2
            radius: 1
            color: Theme.accent
            opacity: control.checked ? 1 : 0
            Behavior on opacity { NumberAnimation { duration: Theme.animMs } }
        }

        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }
}
