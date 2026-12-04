import QtQuick
import QtQuick.Layouts

// One row in the Sources list: visibility toggle, kind badge, name, lock and a
// drag grip. The eye calls ferrous_source_set_visible; the grip reorders with
// ferrous_source_move. Clicking selects the source for the Properties panel.
Item {
    id: row

    property real sourceId: -1
    property string label: ""
    property string kindLabel: ""
    property bool sourceVisible: true
    property bool locked: false
    property bool selected: false
    // Keyboard focus ring flag (current item + list active focus).
    property bool keyboardCurrent: false
    property int rowIndex: 0
    property int rowCount: 0
    property real dragOffset: 0
    property int rowHeight: 30

    implicitHeight: 28
    z: dragOffset !== 0 ? 100 : 0

    Accessible.role: Accessible.ListItem
    Accessible.name: row.label + (row.kindLabel !== "" ? ", " + row.kindLabel : "")
    Accessible.description: (row.sourceVisible ? qsTr("visible") : qsTr("hidden"))
                            + (row.locked ? qsTr(", locked") : "")
    Accessible.selected: row.selected

    signal clicked()
    signal doubleClicked()
    signal visibilityToggled()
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

        // Eye / visibility toggle, in its own click target.
        Item {
            Layout.preferredWidth: 18
            Layout.fillHeight: true

            Text {
                anchors.centerIn: parent
                text: row.sourceVisible ? "◉" : "○"
                color: row.sourceVisible ? Theme.accent : Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 13
            }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: row.visibilityToggled()
            }
        }

        // Drag grip.
        Item {
            id: grip
            Layout.preferredWidth: 10
            Layout.fillHeight: true
            opacity: hover.hovered || row.selected ? 1 : 0.4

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

        Text {
            Layout.fillWidth: true
            text: row.label
            elide: Text.ElideRight
            color: row.sourceVisible
                   ? ((row.selected || hover.hovered) ? Theme.text : Theme.muted)
                   : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 11
            font.weight: row.selected ? Font.DemiBold : Font.Normal
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        Text {
            text: row.kindLabel
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 8
            elide: Text.ElideRight
            Layout.maximumWidth: 86
        }

        Text {
            text: row.locked ? "🔒" : ""
            visible: text !== ""
            font.pixelSize: 9
            color: Theme.faint
        }
    }

    MouseArea {
        anchors.fill: parent
        anchors.leftMargin: 44
        cursorShape: Qt.PointingHandCursor
        onClicked: row.clicked()
        onDoubleClicked: row.doubleClicked()
    }
}
