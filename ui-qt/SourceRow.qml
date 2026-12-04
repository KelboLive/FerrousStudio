import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One row in the Sources list: visibility toggle, kind badge, name, lock and a
// drag grip. The eye calls ferrous_source_set_visible; the grip reorders with
// ferrous_source_move. Clicking selects the source for the Properties panel.
//
// The eye is a 16 px Segoe MDL2 glyph in muted/faint, never the accent: in
// Broadcast six saturated red eyes drowned the tally light (§3.9). The kind
// badge only prints when it differs from the name, so "Test Pattern  Test
// Pattern" cannot happen again.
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
    // Row state chip: "" (nothing), "TEST" for a synthetic kind, "opening", or the engine error.
    property string stateText: ""
    property string stateTone: ""
    property string stateDetail: ""

    implicitHeight: Theme.rowDock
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
        border.width: row.keyboardCurrent ? Theme.focusWidth : 0
        border.color: Theme.text
        opacity: row.dragOffset !== 0 ? 0.85 : 1
        Behavior on color { ColorAnimation { duration: Theme.animMs } }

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

        // Eye / visibility toggle, in its own click target.
        Item {
            Layout.preferredWidth: Theme.iconMd
            Layout.fillHeight: true

            Text {
                anchors.centerIn: parent
                // E7B3 "View" / E7B4 "Hide" from Segoe MDL2 Assets.
                text: row.sourceVisible ? "\uE7B3" : "\uE7B4"
                color: row.sourceVisible ? Theme.muted : Theme.faint
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconMd
                Accessible.name: row.sourceVisible ? qsTr("Hide %1").arg(row.label)
                                                   : qsTr("Show %1").arg(row.label)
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
            Layout.preferredWidth: Theme.iconSm
            Layout.fillHeight: true
            opacity: hover.hovered || row.selected ? 1 : 0.4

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

        Text {
            Layout.fillWidth: true
            text: row.label
            elide: Text.ElideRight
            color: row.sourceVisible
                   ? ((row.selected || hover.hovered) ? Theme.text : Theme.muted)
                   : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            font.weight: row.selected ? Font.DemiBold : Font.Normal
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        // Kind badge only when it adds information (the name is not the kind).
        Rectangle {
            visible: row.kindLabel !== "" && row.kindLabel !== row.label
            implicitWidth: kindText.implicitWidth + Theme.space3
            implicitHeight: 18
            radius: Theme.radiusBadge
            color: Theme.surface
            border.width: Theme.borderWidth
            border.color: Theme.border

            Text {
                id: kindText
                anchors.centerIn: parent
                text: row.kindLabel
                // Was 8 px faint: below the 9 px floor and 4.59:1 on surface.
                // fontMicro at `muted` is 5.83:1.
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
                width: Math.min(implicitWidth, 76)
            }
        }

        Rectangle {
            visible: row.stateText !== ""
            implicitWidth: stateLabel.implicitWidth + 8
            height: 16
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: row.stateTone === "synthetic" ? Theme.accentDim
                          : (row.stateTone === "error" ? Theme.warn : Theme.border)

            Text {
                id: stateLabel
                anchors.centerIn: parent
                text: row.stateText
                color: row.stateTone === "synthetic" ? Theme.accent
                       : (row.stateTone === "error" ? Theme.warn : Theme.muted)
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }

            ToolTip.visible: stateHover.hovered && row.stateDetail !== ""
            ToolTip.text: row.stateDetail
            HoverHandler { id: stateHover }
        }

        Text {
            text: row.locked ? "\uE72E" : ""
            visible: text !== ""
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconSm
            color: Theme.faint
            Accessible.name: qsTr("locked")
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
