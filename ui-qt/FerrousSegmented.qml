import QtQuick
import QtQuick.Controls

// One bordered segmented control (docs/UI-REFRESH.md §3.6/§4 C02/C04):
// 1 px outer border, no inner gaps, no per-segment border, selected segment gets
// the accentSoft fill. Used by the toolbar theme switch and the Glass level
// switch, which both used to read as a row of separate boxes.
Rectangle {
    id: root

    // [{ label: "Graphite", width: 72, accessibleName: "..." }, ...]
    property var model: []
    property int currentIndex: -1
    // Segment height; the container adds the 1 px border.
    property int segmentHeight: Theme.controlSm

    signal activated(int index)

    implicitHeight: segmentHeight + Theme.borderWidth * 2
    implicitWidth: row.implicitWidth + Theme.borderWidth * 2
    width: implicitWidth
    color: Theme.surface
    radius: Theme.radiusSm
    border.width: Theme.borderWidth
    border.color: Theme.border

    // The --verify a11y cases read .visualFocus and .background.border.width
    // from the segment buttons; keep them addressable by index.
    function buttonAt(index) {
        return segmentRepeater.itemAt(index)
    }

    Row {
        id: row
        anchors.fill: parent
        anchors.margins: Theme.borderWidth
        spacing: 0

        Repeater {
            id: segmentRepeater

            model: root.model

            FerrousButton {
                required property int index
                required property var modelData

                text: modelData.label !== undefined ? modelData.label : ""
                compact: true
                implicitHeight: root.segmentHeight
                implicitWidth: modelData.width !== undefined
                              ? modelData.width
                              : implicitContentWidth + Theme.space3 * 2
                // Corners: only the outer segments keep the container radius.
                radius: index === 0 ? Theme.radiusSm
                        : index === segmentRepeater.count - 1 ? Theme.radiusSm : 0
                selected: index === root.currentIndex
                // The segments share the container's 1 px outline; their own
                // border would draw the six vertical rules the audit flagged.
                Accessible.name: modelData.accessibleName !== undefined
                                 ? modelData.accessibleName
                                 : (modelData.label !== undefined ? modelData.label : "")
                Accessible.role: Accessible.PageTab
                Accessible.selected: selected
                onClicked: root.activated(index)

                background: Rectangle {
                    radius: parent.radius
                    color: {
                        if (parent.selected)
                            return Theme.accentSoft
                        if (parent.down)
                            return Theme.pressed
                        if (parent.hovered)
                            return Theme.hover
                        return "transparent"
                    }
                    border.width: parent.visualFocus ? Theme.focusWidth : 0
                    border.color: Theme.text
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                }
            }
        }
    }
}
