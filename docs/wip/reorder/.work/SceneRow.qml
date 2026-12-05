import QtQuick
import QtQuick.Layouts

// One row in the Scenes list. The left grip is a real DragHandler: releasing
// it at another row emits dragCommitted(from, to), and the panel forwards that
// to ferrous_scene_move. Clicking the row selects it (and makes it live); double
// click opens the rename dialog. Reorder is also on Ctrl+Up/Down in the panel
// (commitSceneMove); the row advertises the keys in its accessible description.
//
// Selection is a fill plus the 2 px left accent bar (docs/UI-REFRESH.md §3.6);
// the four-sided 1 px box the audit flagged is gone. Keyboard focus adds a 2 px
// text ring on top without moving the layout.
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

    implicitHeight: Theme.rowDock
    z: dragOffset !== 0 ? 100 : 0

    Accessible.role: Accessible.ListItem
    Accessible.name: row.label + (row.meta !== "" ? ", " + row.meta : "")
    Accessible.selected: row.selected
    // The reorder keys are part of the description: Qt has no live-region announcement for the
    // move itself, so a screen-reader user hears what the row can do while on the row.
    Accessible.description: (row.live ? qsTr("live scene. ") : "")
                            + qsTr("Ctrl+Up and Ctrl+Down move this scene; Ctrl+Home and Ctrl+End move it to the top or bottom.")

    signal clicked()
    signal doubleClicked()
    signal contextRequested(real x, real y)
    signal dragCommitted(int from, int to)

    HoverHandler { id: hover }

    transform: Translate { y: row.dragOffset }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: row.selected ? Theme.accentSoft
                            : hover.hovered ? Theme.hover : "transparent"
        border.width: row.keyboardCurrent ? Theme.focusWidth : 0
        border.color: Theme.text
        opacity: row.dragOffset !== 0 ? 0.85 : 1
        Behavior on color { ColorAnimation { duration: Theme.animMs } }

        // Selected (not focus) marker: a 2 px accent bar on the leading edge.
        Rectangle {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: Theme.focusWidth
            radius: 1
            visible: row.selected
            color: Theme.accent
        }
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space3
        spacing: Theme.space2

        // Drag grip: three short lines, like a reorder handle.
        Item {
            id: grip
            Layout.preferredWidth: Theme.iconSm
            Layout.fillHeight: true
            opacity: hover.hovered || row.selected ? 1 : 0.45

            Column {
                anchors.centerIn: parent
                spacing: Theme.space1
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
            font.pixelSize: Theme.fontBody
            font.weight: row.selected ? Font.DemiBold : Font.Normal
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        // LIVE is a 34x16 tally pill; otherwise the source count at meta size.
        // The 9 px label is Theme.text, not Theme.live: red on the 18 % red
        // fill measured 3.67:1 (Glass) / 3.97:1 (Graphite) and even on the bare
        // panel Glass was 4.46:1. The 4 px dot and the pill tint carry the
        // tally; the word stays legible (11.25/11.33/14.80).
        Rectangle {
            visible: row.live
            implicitWidth: 34
            implicitHeight: 16
            radius: Theme.pill(height)
            color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.18)

            Row {
                anchors.centerIn: parent
                spacing: Theme.space1

                Rectangle {
                    width: 4
                    height: 4
                    radius: 2
                    color: Theme.live
                    anchors.verticalCenter: parent.verticalCenter
                }

                Text {
                    text: "LIVE"
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.weight: Font.DemiBold
                }
            }
        }

        Text {
            text: row.meta
            visible: !row.live && text !== ""
            // A selected or hovered row has a lighter fill: faint is 3.6:1
            // there, muted is 4.6:1 (Graphite). Keep faint at rest only.
            color: (row.selected || hover.hovered) ? Theme.muted : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
        }
    }

    // Click target excludes the grip so drag and click never fight.
    MouseArea {
        anchors.fill: parent
        anchors.leftMargin: 20
        cursorShape: Qt.PointingHandCursor
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        onClicked: function (mouse) {
            if (mouse.button === Qt.LeftButton)
                row.clicked()
        }
        onDoubleClicked: function (mouse) {
            if (mouse.button === Qt.LeftButton)
                row.doubleClicked()
        }
        onPressed: function (mouse) {
            if (mouse.button === Qt.RightButton)
                row.contextRequested(mouse.x + 20, mouse.y)
        }
    }
}
