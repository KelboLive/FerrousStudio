import QtQuick
import QtQuick.Controls

// Bottom status bar. The token strip is intentionally visible in the spike:
// it lets a reviewer compare the seven core colours plus the two accents
// against theme.rs at a glance (and in the saved screenshots).
Item {
    id: root

    implicitHeight: 30

    Rectangle {
        anchors.fill: parent
        color: Theme.chrome
    }
    Rectangle {
        anchors.top: parent.top
        anchors.left: parent.left
        anchors.right: parent.right
        height: 1
        color: Theme.lineSoft
    }

    Text {
        anchors.left: parent.left
        anchors.leftMargin: 14
        anchors.verticalCenter: parent.verticalCenter
        text: "● Engine online     59.94 fps     8.2 ms"
        color: Theme.muted
        font.family: Theme.monoFont
        font.pixelSize: Math.round(Theme.fontSmall)
    }

    Row {
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.verticalCenter: parent.verticalCenter
        spacing: 8

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: "TOKENS"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Math.round(9)
            font.weight: Font.DemiBold
        }

        Row {
            anchors.verticalCenter: parent.verticalCenter
            spacing: 4

            Repeater {
                model: [
                    { name: "bg", color: Theme.bg },
                    { name: "panel", color: Theme.panel },
                    { name: "surface", color: Theme.surface },
                    { name: "border", color: Theme.border },
                    { name: "text", color: Theme.text },
                    { name: "muted", color: Theme.muted },
                    { name: "faint", color: Theme.faint },
                    { name: "accent", color: Theme.accent },
                    { name: "accent2", color: Theme.accent2 }
                ]
                delegate: Rectangle {
                    required property var modelData
                    width: 12
                    height: 12
                    radius: 2
                    color: modelData.color
                    border.width: 1
                    border.color: Theme.lineSoft

                    MouseArea {
                        id: hover
                        anchors.fill: parent
                        hoverEnabled: true
                    }
                    ToolTip.visible: hover.containsMouse
                    ToolTip.delay: 350
                    ToolTip.text: modelData.name + "  " + modelData.color
                }
            }
        }
    }

    Text {
        anchors.right: parent.right
        anchors.rightMargin: 14
        anchors.verticalCenter: parent.verticalCenter
        text: "CPU 12%    GPU 41%    " + Theme.themeName + "    v0.1 theme spike"
        color: Theme.muted
        font.family: Theme.monoFont
        font.pixelSize: Math.round(Theme.fontSmall)
    }
}
