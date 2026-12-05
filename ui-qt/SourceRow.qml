import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Shapes

// One row in the Sources list: visibility toggle, kind badge, name, lock and a
// drag grip. The eye calls ferrous_source_set_visible; the grip reorders with
// ferrous_source_move. Clicking selects the source for the Properties panel.
//
// Scene groups: the row indents by `depth` (one space5 step per level) and a group draws a
// chevron that collapses it; a member that is only invisible because an ancestor is hidden is
// dimmed rather than shown as individually hidden. The same row serves every depth: it is not
// forked per level.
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
    // Group tree (EngineBridge row fields).
    property int depth: 0
    property bool isGroup: false
    property int childCount: 0
    property bool collapsed: false
    // false when the item or any ancestor is hidden; `sourceVisible` stays the item's own flag.
    property bool effectiveVisible: true
    // Drag feedback from the panel: "into" rings a group row, "above"/"below" draw the insertion
    // line on a plain row, "" nothing.
    property string dropHint: ""
    // Part of a multi-selection (Ctrl+click) without being the current row.
    property bool multiSelected: false
    readonly property real indent: row.depth * Theme.space5
    // Width of everything left of the label; the click area starts after it.
    readonly property real leadWidth: Theme.space4 + row.indent + Theme.iconMd + Theme.space2
                                       + Theme.iconMd + Theme.space2 + Theme.iconSm + Theme.space2
    readonly property bool dimmed: row.sourceVisible && !row.effectiveVisible

    implicitHeight: Theme.rowDock
    z: dragOffset !== 0 ? 100 : 0

    Accessible.role: Accessible.ListItem
    Accessible.name: row.label + (row.kindLabel !== "" ? ", " + row.kindLabel : "")
    Accessible.description: (row.sourceVisible ? qsTr("visible") : qsTr("hidden"))
                            + (row.dimmed ? qsTr(", hidden by its group") : "")
                            + (row.locked ? qsTr(", locked") : "")
                            + (row.isGroup
                               ? (row.collapsed ? qsTr(", group, collapsed") : qsTr(", group, expanded"))
                                 + qsTr(", %n item(s)", "", row.childCount)
                               : "")
                            + (row.depth > 0 ? qsTr(", level %1").arg(row.depth + 1) : "")
    Accessible.selected: row.selected

    signal clicked()
    signal doubleClicked()
    signal visibilityToggled()
    signal lockToggled()
    signal dragCommitted(int from, int to)
    // The row under the dragged one changed (to === from: nothing to drop on).
    signal dragPreview(int from, int to)
    signal collapseToggled()
    signal contextRequested(real x, real y)
    // Ctrl+click: add/remove this row from the multi-selection.
    signal toggleSelected()

    HoverHandler { id: hover }

    transform: Translate { y: row.dragOffset }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: row.selected ? Theme.accentSoft
                            : (row.multiSelected ? Theme.hover
                                                 : (hover.hovered ? Theme.hover : "transparent"))
        // Focus ring (current row) and the drop-into ring share the border; a drop target is never
        // the dragged row, so they cannot collide.
        border.width: (row.keyboardCurrent || row.dropHint === "into") ? Theme.focusWidth : 0
        border.color: row.dropHint === "into" ? Theme.accent : Theme.text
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

        // Insertion line for a drop between rows.
        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: row.dropHint === "above" ? parent.top : undefined
            anchors.bottom: row.dropHint === "below" ? parent.bottom : undefined
            height: Theme.focusWidth
            visible: row.dropHint === "above" || row.dropHint === "below"
            color: Theme.accent
        }
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4 + row.indent
        anchors.rightMargin: Theme.space3
        spacing: Theme.space2

        // Group chevron (an empty slot of the same width on every other row, so names align).
        Item {
            Layout.preferredWidth: Theme.iconMd
            Layout.fillHeight: true

            Text {
                anchors.centerIn: parent
                visible: row.isGroup
                // E76C ChevronRight / E70D ChevronDown from Segoe MDL2 Assets.
                text: row.collapsed ? "\uE76C" : "\uE70D"
                color: Theme.muted
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconSm
                Accessible.ignored: true
            }

            MouseArea {
                anchors.fill: parent
                enabled: row.isGroup
                cursorShape: Qt.PointingHandCursor
                // The click target carries the name, not the glyph Text above
                // (a decorative character a screen reader would read as a
                // symbol). docs/A11Y-GAPS.md §1.
                Accessible.role: Accessible.Button
                Accessible.name: row.collapsed ? qsTr("Expand %1").arg(row.label)
                                               : qsTr("Collapse %1").arg(row.label)
                // Every non-group row keeps an empty slot of this width, so the
                // disabled target is not a control the reader should see.
                Accessible.ignored: !row.isGroup
                onClicked: row.collapseToggled()
            }
        }

        // Lock key: the redesigned glyph, not an MDL2 character. Muted when the source is free,
        // accent when locked. 14 px with a 1.4 stroke is the kit's 24 px / 1.7 scaled down.
        Item {
            id: lockKey
            Layout.preferredWidth: Theme.iconMd
            Layout.fillHeight: true

            Shape {
                anchors.centerIn: parent
                width: 14
                height: 14
                // The glyph is drawn in a 14-unit box; follow the text-size slider by scaling it
                // about its centre (identity at 100 %), stroke included.
                scale: Theme.scaled(14) / 14
                ShapePath {
                    fillColor: "transparent"
                    strokeColor: row.locked ? Theme.accent : (lockHover.hovered ? Theme.muted : Theme.faint)
                    strokeWidth: 1.4
                    capStyle: ShapePath.RoundCap
                    joinStyle: ShapePath.RoundJoin
                    PathSvg { path: "M4.2 6.4V4.8a2.8 2.8 0 015.6 0v1.6 M2.6 6.4h8.8v6.2H2.6z" }
                }
            }

            HoverHandler { id: lockHover }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: row.locked ? qsTr("Unlock %1").arg(row.label)
                                            : qsTr("Lock %1").arg(row.label)
                onClicked: row.lockToggled()
            }
        }
        // Eye / visibility toggle, in its own click target.
        Item {
            Layout.preferredWidth: Theme.iconMd
            Layout.fillHeight: true

            Text {
                anchors.centerIn: parent
                // E7B3 "View" / E7B4 "Hide" from Segoe MDL2 Assets.
                text: row.sourceVisible ? "\uE7B3" : "\uE7B4"
                color: row.sourceVisible ? (row.dimmed ? Theme.faint : Theme.muted) : Theme.faint
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconMd
                // Decorative: the name lives on the click target below.
                Accessible.ignored: true
            }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: row.sourceVisible ? qsTr("Hide %1").arg(row.label)
                                                   : qsTr("Show %1").arg(row.label)
                onClicked: row.visibilityToggled()
            }
        }

        // Drag grip.
        Item {
            id: grip
            Layout.preferredWidth: Theme.iconSm
            Layout.fillHeight: true
            opacity: row.locked ? 0.25 : (hover.hovered || row.selected ? 1 : 0.4)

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
                // A locked source does not reorder. The row stays selectable so it can be
                // unlocked, and so its filters and Properties still open.
                enabled: !row.locked
                xAxis.enabled: false
                yAxis.enabled: true
                onTranslationChanged: {
                    if (active) {
                        row.dragOffset = translation.y
                        const delta = Math.round(row.dragOffset / row.rowHeight)
                        row.dragPreview(row.rowIndex,
                                        Math.max(0, Math.min(row.rowCount - 1, row.rowIndex + delta)))
                    }
                }
                onActiveChanged: {
                    if (active) {
                        row.dragOffset = 0
                        return
                    }
                    const delta = Math.round(row.dragOffset / row.rowHeight)
                    row.dragOffset = 0
                    row.dragPreview(row.rowIndex, row.rowIndex)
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
            color: (row.sourceVisible && !row.dimmed)
                   ? ((row.selected || hover.hovered) ? Theme.text : Theme.muted)
                   : ((row.selected || hover.hovered) ? Theme.muted : Theme.faint)
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            font.weight: row.selected ? Font.DemiBold : Font.Normal
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        // Kind badge only when it adds information (the name is not the kind).
        Rectangle {
            visible: row.kindLabel !== "" && row.kindLabel !== row.label
            implicitWidth: kindText.implicitWidth + Theme.space3
            implicitHeight: Theme.scaled(18)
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
            height: Theme.scaled(16)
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

        // A collapsed group says how many items it hides, as a right-aligned number.
        Text {
            visible: row.isGroup
            text: row.childCount
            // faint on the hover/selected fill is 3.64:1 (9 px text); muted is 4.62:1.
            color: (row.selected || hover.hovered) ? Theme.muted : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            horizontalAlignment: Text.AlignRight
            Layout.minimumWidth: Theme.space5
            Accessible.ignored: true
        }

        Text {
            text: row.locked ? "\uE72E" : ""
            visible: text !== ""
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconSm
            color: Theme.faint
            // Decorative: the row's own description already ends ", locked".
            Accessible.ignored: true
        }
    }

    MouseArea {
        anchors.fill: parent
        anchors.leftMargin: row.leadWidth
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        cursorShape: Qt.PointingHandCursor
        onClicked: function (mouse) {
            if (mouse.button === Qt.RightButton)
                row.contextRequested(mouse.x + row.leadWidth, mouse.y)
            else if (mouse.modifiers & Qt.ControlModifier)
                row.toggleSelected()
            else
                row.clicked()
        }
        onDoubleClicked: function (mouse) {
            if (mouse.button === Qt.LeftButton)
                row.doubleClicked()
        }
    }
}
