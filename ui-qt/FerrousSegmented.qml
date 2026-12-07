import QtQuick
import QtQuick.Controls

// One bordered segmented control — the studio mockup's `.seg`
// (docs/mockups/ui-studio-v4.html:93-95): a 1 px outer border around a
// `--raise` well (Theme.surface, radius 6) with the current segment as a DARK
// `--panel` tile (radius 3) and bright ink, unselected segments transparent
// with muted ink.
//
// The 1.1.x form was the other way round: a surface-filled box with flush
// segments and an accent-soft wash on the current one, which docs/UI-REFRESH.md
// C04 flagged as "selected and unselected differ only by border colour + 20 %
// fill" — with five segments every one of them read as selected. The mockup's
// dark-tile-on-lighter-well keeps the same one-lit-tile reading, inverted.
//
// The public surface is unchanged: `model` / `currentIndex` / `segmentHeight` /
// `activated(int)`, `buttonAt(index)`, and the 1 px border + segmentHeight
// height (`segmentHeight + 2`), so Toolbar and FiltersPanel compile and keep
// their row heights. Two visible numbers do move, both by the kit's well: the
// control is 4 px wider (2 px of well each side, added to the summed segment
// widths) and the tiles are `segmentHeight - 4` tall. The segments stay
// FerrousButtons, so `buttonAt(i).visualFocus` and
// `buttonAt(i).background.border.width` still answer for the --verify cases.
Rectangle {
    id: root

    // [{ label: "Graphite", width: 72, accessibleName: "..." }, ...]
    property var model: []
    property int currentIndex: -1
    // Segment height; the container adds the 1 px border and the 2 px well.
    property int segmentHeight: Theme.controlSm

    signal activated(int index)

    implicitHeight: segmentHeight + Theme.borderWidth * 2
    implicitWidth: row.implicitWidth + (Theme.borderWidth + Theme.space1) * 2
    width: implicitWidth
    // The well is the mockup's `.seg` container (ui-studio-v4.html:93):
    // `background:var(--raise)` = Theme.surface, `1px var(--line)`, radius 6,
    // 2 px inset. The selection inverted vs the old kit: a DARK tile on the
    // lighter well (`.on { background:var(--panel) }`), not a raised surface.
    color: Theme.surface
    radius: Theme.radius6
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
        // The well is one inset around the run, not a gutter between segments:
        // per-segment gaps made the group read as separate buttons, which is
        // the C04 defect. Only the outer edge shows the 2 px.
        anchors.margins: Theme.borderWidth + Theme.space1
        spacing: 0

        Repeater {
            id: segmentRepeater

            model: root.model

            FerrousButton {
                id: segment

                required property int index
                required property var modelData

                text: modelData.label !== undefined ? modelData.label : ""
                compact: true
                // Mockup `.seg span`: 10 px (10.5 rounded to the integer ramp),
                // no weight shift on selection — the dark tile and bright ink
                // carry it alone.
                font.pixelSize: Theme.fontMeta
                font.weight: Font.Normal
                // The tile height: the container's segmentHeight less the 2 px
                // well on each side (see the header).
                implicitHeight: root.segmentHeight - Theme.space1 * 2
                implicitWidth: modelData.width !== undefined
                              ? modelData.width
                              : implicitContentWidth + Theme.space3 * 2
                selected: index === root.currentIndex
                Accessible.name: modelData.accessibleName !== undefined
                                 ? modelData.accessibleName
                                 : (modelData.label !== undefined ? modelData.label : "")
                Accessible.role: Accessible.PageTab
                Accessible.selected: selected
                onClicked: root.activated(index)

                // The tile is the background, and its keyboard ring is the
                // tile's own border: a Rectangle paints fill then border, so a
                // 2 px accent border reads as the ring over the tile edge. It
                // never draws over a neighbour, never moves anything, and
                // `background.border.width` still reports Theme.focusWidth only
                // while the segment has keyboard focus. The kit's outside 2 px
                // offset is not possible here — the run is joined, so all the
                // kit's 2 px lives in the container's well.
                background: Rectangle {
                    radius: Theme.radius3
                    color: {
                        if (segment.selected)
                            return segment.down ? Qt.darker(Theme.panel, 1.08)
                                                : Theme.panel
                        if (segment.down)
                            return Qt.darker(Theme.lerp(Theme.surface, Qt.rgba(1, 1, 1, 1), 0.045),
                                             1.08)
                        if (segment.hovered)
                            return Theme.lerp(Theme.surface, Qt.rgba(1, 1, 1, 1), 0.045)
                        return "transparent"
                    }
                    border.width: segment.visualFocus ? Theme.focusWidth : 0
                    border.color: Theme.accent
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                }
            }
        }
    }
}
