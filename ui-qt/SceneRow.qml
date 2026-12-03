import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One row in the Scenes list: accent marker, name, optional metadata.
Item {
    id: row

    property string label: ""
    property string meta: ""
    property bool selected: false
    property bool live: false

    implicitHeight: 30

    HoverHandler { id: hover }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: row.selected ? Theme.accentSoft
                            : hover.hovered ? Theme.hover : "transparent"
        border.width: row.selected ? 1 : 0
        border.color: Theme.accentDim
        Behavior on color { ColorAnimation { duration: Theme.animMs } }

        Rectangle {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.margins: 4
            width: 2
            radius: 1
            color: Theme.accent
            opacity: row.selected ? 1 : 0
            Behavior on opacity { NumberAnimation { duration: Theme.animMs } }
        }

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 10
            anchors.rightMargin: 8
            spacing: 8

            Rectangle {
                width: 6
                height: 6
                radius: 3
                color: row.live ? Theme.live : (row.selected ? Theme.accent : Theme.lineSoft)
                border.width: row.live ? 0 : 1
                border.color: Theme.border
            }

            Text {
                Layout.fillWidth: true
                text: row.label
                elide: Text.ElideRight
                color: (row.selected || hover.hovered) ? Theme.text : Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 12
                font.weight: row.selected ? Font.DemiBold : Font.Normal
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }

            Text {
                text: row.meta
                visible: text !== ""
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
            }
        }
    }

    MouseArea {
        anchors.fill: parent
        cursorShape: Qt.PointingHandCursor
        onClicked: row.clicked()
    }

    signal clicked()
}
