import QtQuick
import QtQuick.Layouts

// One row in the Scenes list. The left grip is a real DragHandler: releasing
// it at another row emits dragCommitted(from, to), and the panel forwards that
// to ferrous_scene_move. Clicking the row selects it (and makes it live); double
// click opens the rename dialog.
Item {
    id: row

    property string label: ""
    property string meta: ""
    property bool selected: false
    // True only when this row is the current item AND the list has active
    // focus; renders a 2 px ring without touching the layout.
    property bool keyboardCurrent: false
    property bool live: false
    property int rowIndex: 0
    property int rowCount: 0
    property real dragOffset: 0
    property int rowHeight: 32

    implicitHeight: 30
    z: dragOffset !== 0 ? 100 : 0

    Accessible.role: Accessible.ListItem
    Accessible.name: row.label + (row.meta !== "" ? ", " + row.meta : "")
    Accessible.selected: row.selected
    Accessible.description: row.live ? qsTr("live scene") : ""

    signal clicked()
    signal doubleClicked()
    signal dragCommitted(int from, int to)

    HoverHandler { id: hover }

    transform: Translate { y: row.dragOffset }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: row.selected ? Theme.accentSoft
                            : hover.hovered ? Theme.hover : "transparent"
        border.width: row.keyboardCurrent ? 2 : (row.selected ? 1 : 0)
        border.color: row.keyboardCurrent ? Theme.text : Theme.accentDim
        opacity: row.dragOffset !== 0 ? 0.85 : 1
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 6
        anchors.rightMargin: 8
        spacing: 6

        // Drag grip: three short lines, like a reorder handle.
        Item {
            id: grip
            Layout.preferredWidth: 10
            Layout.fillHeight: true
            opacity: hover.hovered || row.selected ? 1 : 0.45

            Column {
                anchors.centerIn: parent
                spacing: 2
                Repeater {
                    model: 3
                    Rectangle {
                        width: 7
                        height: 1
                        color: Theme.faint
                    }
                }
            }

            DragHandler {
                id: drag
                xAxis.enabled: false
                yAxis.enabled: true
                onTranslationChanged: {
                    if (active)
                        row.dragOffset = translation.y
                }
                onActiveChanged: {
                    if (active) {
                        row.dragOffset = 0
                        return
                    }
                    const delta = Math.round(row.dragOffset / row.rowHeight)
                    row.dragOffset = 0
                    if (delta === 0)
                        return
                    const to = Math.max(0, Math.min(row.rowCount - 1, row.rowIndex + delta))
                    if (to !== row.rowIndex)
                        row.dragCommitted(row.rowIndex, to)
                }
            }
        }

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
            color: row.live ? Theme.live : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
        }
    }

    // Click target excludes the grip so drag and click never fight.
    MouseArea {
        anchors.fill: parent
        anchors.leftMargin: 20
        cursorShape: Qt.PointingHandCursor
        onClicked: row.clicked()
        onDoubleClicked: row.doubleClicked()
    }
}
