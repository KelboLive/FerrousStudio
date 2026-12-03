import QtQuick
import QtQuick.Layouts

// One row in the Scenes or Sources list. Hover feedback is an explicit
// HoverHandler plus a short ColorAnimation, exactly like a real QML panel.
Item {
    id: row

    property string label: ""
    property string meta: ""
    property bool selected: false
    property bool dot: false

    implicitHeight: 30

    HoverHandler { id: hover }

    Rectangle {
        anchors.fill: parent
        radius: 5
        color: row.selected ? Theme.surface
                            : (hover.hovered ? Theme.hover : "transparent")
        Behavior on color { ColorAnimation { duration: Theme.animMs } }

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            spacing: 8

            Rectangle {
                width: 6
                height: 6
                radius: 3
                color: row.dot ? Theme.meter : Theme.line
            }

            Text {
                Layout.fillWidth: true
                text: row.label
                elide: Text.ElideRight
                color: (row.selected || hover.hovered) ? Theme.text : Theme.textDim
                font.family: Theme.uiFont
                font.pixelSize: 12
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }

            Text {
                text: row.meta
                visible: text !== ""
                color: Theme.textDim
                font.family: Theme.uiFont
                font.pixelSize: 10
            }
        }
    }
}
