import QtQuick
import QtQuick.Layouts

// One scene, drawn as a list row (default) or as a grid tile (`tile: true`).
//
// Row — docs/UI-REFRESH.md §2.4 / §3.6: 30 px, grip, status dot, name, LIVE pill
// or source count. Selection is a fill plus the 2 px leading accent bar;
// keyboard focus adds a 2 px text ring without moving the layout. Unchanged.
//
// Tile — docs/mockups/ui-studio-v4.html and ui-vertical-studio.html: one cell of
// the 2-column Scenes grid. A 40 px thumb area, an 11 px elided name, the active
// scene's accent border + glow and its live dot, and the canvas tag ("V") when
// the scene carries a vertical plan. The ABI has no per-scene image, so the thumb
// area is an inset placeholder with the source count — never an invented picture.
//
// Both shapes keep one contract: clicked() selects the scene and puts it live,
// doubleClicked() renames, contextRequested(x, y) opens the panel's menu, and the
// grip emits dragCommitted(from, to) for reorder. dragMoved(from, to) reports the
// candidate drop target while the pointer is down so the panel can draw the 2 px
// drop bar; it is emitted by the tile path only.
Item {
    id: row

    // ---------------------------------------------------------------- row shape
    property string label: ""
    property string meta: ""
    property bool selected: false
    // True only when this item is the current item AND the view has active
    // focus; renders a 2 px ring without touching the layout.
    property bool keyboardCurrent: false
    property bool live: false
    // Placeholder-thumb variant (0..2): the mockup's accent / cyan / amber set.
    property int variant: 0
    property int rowIndex: 0
    property int rowCount: 0
    // Row mode: the vertical offset the grip's DragHandler applies while
    // reordering.
    property real dragOffset: 0
    property int rowHeight: 32

    // --------------------------------------------------------------- tile shape
    property bool tile: false
    // "V" when the scene has a vertical (9:16) plan, "" otherwise. The panel
    // reads the collection document; this component only paints the tag.
    property string canvasTag: ""
    property int sourceCount: 0
    // Gaps live inside the cell, so an odd panel width can never make the grid
    // wider than its viewport.
    property int gutter: 8
    // Cell metrics, passed by the panel so the tile and the grid cannot drift.
    property int thumbHeight: 40
    property int nameHeight: 22
    // The view's cell size, for the drag maths only. The view owns width/height
    // (it rewrites them every layout pass), so these stay separate properties.
    property real cellWidth: 0
    property real cellHeight: 0
    property int columnCount: 2
    // 0 = no drop here, -1 = insert before this tile, 1 = insert after it.
    property int dropEdge: 0
    // Horizontal drag offset, tile mode only.
    property real dragOffsetX: 0
    // Last candidate drop target while dragging, or -1.
    property int dragTarget: -1

    readonly property bool dragging: row.dragOffset !== 0 || row.dragOffsetX !== 0

    implicitHeight: row.tile
                    ? row.thumbHeight + Theme.dividerWidth + row.nameHeight
                    : Theme.rowDock
    z: row.dragging ? 100 : 0

    Accessible.role: Accessible.ListItem
    Accessible.name: row.label + (row.meta !== "" ? ", " + row.meta : "")
    Accessible.selected: row.selected
    Accessible.description: row.live ? qsTr("live scene") : ""

    signal clicked()
    signal doubleClicked()
    signal contextRequested(real x, real y)
    signal dragCommitted(int from, int to)
    signal dragMoved(int from, int to)

    HoverHandler { id: hover }

    transform: Translate {
        x: row.dragOffsetX
        y: row.dragOffset
    }

    // The scene index this drag would land on, from the pointer's translation
    // over the grid's cells.
    function targetIndexFor(dx, dy) {
        if (!row.tile || row.cellWidth <= 0 || row.cellHeight <= 0
                || row.columnCount <= 0)
            return row.rowIndex
        const colDelta = Math.round(dx / row.cellWidth)
        const rowDelta = Math.round(dy / row.cellHeight)
        const to = row.rowIndex + rowDelta * row.columnCount + colDelta
        return Math.max(0, Math.min(row.rowCount - 1, to))
    }

    // ============================================================= row shape
    Item {
        id: rowContent
        anchors.fill: parent
        visible: !row.tile

        Rectangle {
            anchors.fill: parent
            radius: Theme.radiusSm
            color: row.selected ? Theme.accentSoft
                                : hover.hovered ? Theme.hover : "transparent"
            border.width: row.keyboardCurrent ? Theme.focusWidth : 0
            border.color: Theme.text
            opacity: row.dragging ? 0.85 : 1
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
                        const to = Math.max(0, Math.min(row.rowCount - 1,
                                                        row.rowIndex + delta))
                        if (to !== row.rowIndex)
                            row.dragCommitted(row.rowIndex, to)
                    }
                }
            }

            Rectangle {
                width: 6
                height: 6
                radius: 3
                color: row.live ? Theme.live
                                : (row.selected ? Theme.accent : Theme.lineSoft)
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

            // LIVE is a 34x16 tally pill; otherwise the source count at meta
            // size. The 9 px label is Theme.text, not Theme.live: red on the
            // 18 % red fill measured 3.67:1 (Glass) / 3.97:1 (Graphite) and even
            // on the bare panel Glass was 4.46:1. The 4 px dot and the pill tint
            // carry the tally; the word stays legible (11.25/11.33/14.80).
            Rectangle {
                visible: row.live
                implicitWidth: Theme.scaled(34)
                implicitHeight: Theme.scaled(16)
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

    // ============================================================ tile shape
    Item {
        id: tileBox
        anchors.fill: parent
        anchors.rightMargin: row.gutter
        anchors.bottomMargin: row.gutter
        visible: row.tile

        // Active ring: the mockup's `.tile.on` outline — `box-shadow:0 0 0 1px
        // var(--accent)` is a 1 px accent ring outside the tile edge. The soft
        // drop shadow in the mockup is a blur (GPU budget: no glow passes).
        Rectangle {
            anchors.fill: parent
            anchors.margins: -Theme.borderWidth
            radius: Theme.radiusControl + Theme.borderWidth
            color: "transparent"
            border.width: Theme.borderWidth
            border.color: Theme.accent
            visible: row.selected || row.live
        }

        Rectangle {
            id: tileFill
            anchors.fill: parent
            radius: Theme.radiusControl
            // The mockup keeps the tile fill and moves the border, so the active
            // tile is not a second selection wash on top of the thumb's tint.
            color: tileMouse.pressed ? Theme.pressed
                                    : hover.hovered ? Theme.hover : Theme.surface
            opacity: row.dragging ? 0.85 : 1
            clip: true
            Behavior on color { ColorAnimation { duration: Theme.animMs } }

            // ---- thumb area: the mockup's 40 px placeholder picture (`.tile
            // .thumb`, ui-studio-v4.html:59-61). The mockup draws three
            // placeholder variants (accent, cyan, amber); with no frames in the
            // collection JSON these gradients are the honest stand-in, cycling
            // per tile so the grid reads as a set instead of one repeated tile.
            readonly property var thumbVariants: [
                { a: "#101728", b: "#16203a", c: "#0b0f18" },
                { a: "#0d1520", b: "#13202c", c: "#080c12" },
                { a: "#12141a", b: "#1a1d24", c: "#0a0c10" }
            ]
            readonly property var thumbColors: thumbVariants[Math.abs(row.variant) % 3]
            readonly property color thumbWash: row.variant % 3 === 1 ? Theme.accent2
                                              : row.variant % 3 === 2 ? Theme.mockWarn
                                                                      : Theme.accent

            Rectangle {
                id: thumb
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                height: row.thumbHeight
                gradient: Gradient {
                    GradientStop { position: 0.0; color: tileFill.thumbColors.a }
                    GradientStop { position: 0.6; color: tileFill.thumbColors.b }
                    GradientStop { position: 1.0; color: tileFill.thumbColors.c }
                }

                // The mockup's radial wash at 30% 20% — two very low-alpha
                // bands approximate the falloff without a blur or shader pass.
                Rectangle {
                    anchors.left: parent.left
                    anchors.top: parent.top
                    width: parent.width * 0.5
                    height: parent.height * 0.5
                    color: Qt.rgba(tileFill.thumbWash.r, tileFill.thumbWash.g, tileFill.thumbWash.b, 0.06)
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.top: parent.top
                    width: parent.width * 0.75
                    height: parent.height * 0.75
                    color: Qt.rgba(tileFill.thumbWash.r, tileFill.thumbWash.g, tileFill.thumbWash.b, 0.035)
                }

                // The mockup's 5 px live dot (`.tile .dot`): top-right, --live.
                // The mockup's glow is a blur; the solid dot carries it.
                Rectangle {
                    visible: row.live
                    x: thumb.width - width - 4     // .tile .dot{right:4px;top:4px}
                    y: 4
                    width: 5
                    height: 5
                    radius: Theme.pill(height)
                    color: Theme.mockLive
                }
            }

            RowLayout {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: thumb.bottom
                anchors.bottom: parent.bottom
                anchors.leftMargin: 6              // .tile .nm{padding:5px 6px}
                anchors.rightMargin: 6
                anchors.topMargin: 5
                anchors.bottomMargin: 5
                spacing: Theme.space1

                Text {
                    Layout.fillWidth: true
                    text: row.label
                    elide: Text.ElideRight
                    maximumLineCount: 1
                    color: Theme.text
                    font.family: Theme.uiFont
                    // 11 px: the mockup's 10.5 rounded up. Qt 6.8.3 silently
                    // drops a fractional font.pixelSize, so the ramp is integer.
                    font.pixelSize: Theme.fontTable
                    font.weight: Font.Normal
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                }

                Text {
                    visible: row.canvasTag !== ""
                    text: row.canvasTag
                    color: Theme.accent
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    font.weight: Font.DemiBold
                }
            }
        }

        // The tile's 1 px hairline (2 px keyboard ring) is an overlay, not the
        // fill's own border: the fill clips its thumb, and a border drawn under
        // the thumb would lose its top edge.
        Rectangle {
            anchors.fill: tileFill
            radius: Theme.radiusControl
            color: "transparent"
            border.width: row.keyboardCurrent ? Theme.focusWidth : Theme.borderWidth
            border.color: row.keyboardCurrent ? Theme.text
                        : (row.selected || row.live) ? Theme.accent
                        : hover.hovered ? Theme.hoverBorder
                        : Theme.border
            Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
        }

        // Reorder grip: a 12 px column on the leading edge, above the click
        // target, so a press there drags and never selects. Mouse-only, exactly
        // like the row's grip; there is no keyboard reorder today.
        Item {
            id: tileGrip
            x: 0
            y: Math.round((tileBox.height - height) / 2)
            width: Theme.iconSm
            height: Theme.iconSm
            z: 2
            // The mockup draws no grip at rest; it appears on hover so the
            // reorder handle is still discoverable.
            opacity: hover.hovered ? 1 : 0

            Column {
                anchors.centerIn: parent
                spacing: Theme.space1
                Repeater {
                    model: 3
                    Rectangle {
                        width: 6
                        height: 1
                        color: Theme.faint
                    }
                }
            }

            DragHandler {
                id: tileDrag
                xAxis.enabled: true
                yAxis.enabled: true
                dragThreshold: 6
                // Never move the grip itself: the handler writes to this
                // throwaway target and the tile follows dragOffset/dragOffsetX.
                target: dragAnchor

                onTranslationChanged: {
                    if (!active)
                        return
                    row.dragOffsetX = translation.x
                    row.dragOffset = translation.y
                    row.dragTarget = row.targetIndexFor(translation.x,
                                                        translation.y)
                    row.dragMoved(row.rowIndex, row.dragTarget)
                }
                onActiveChanged: {
                    if (active) {
                        row.dragOffsetX = 0
                        row.dragOffset = 0
                        row.dragTarget = -1
                        return
                    }
                    const to = row.dragTarget
                    row.dragOffsetX = 0
                    row.dragOffset = 0
                    row.dragTarget = -1
                    row.dragMoved(-1, -1)
                    if (to >= 0 && to !== row.rowIndex)
                        row.dragCommitted(row.rowIndex, to)
                }
            }

            Item {
                id: dragAnchor
                // Not `visible: false`: the handler needs a live target to
                // write its own x/y into, so the tile can be moved from
                // `translation` without the grip itself following the pointer.
                width: 1
                height: 1
                opacity: 0
            }
        }

        // Insertion bar: which edge the scene would drop on, -1 before / 1 after.
        Rectangle {
            visible: row.dropEdge !== 0
            x: row.dropEdge < 0 ? 0 : tileFill.width - width
            y: 0
            width: Theme.focusWidth
            height: tileFill.height
            radius: 1
            color: Theme.accent
            z: 1
        }

        // Click target excludes the 12 px grip column, like the row's 20 px.
        MouseArea {
            id: tileMouse
            anchors.fill: parent
            anchors.leftMargin: Theme.iconSm
            visible: row.tile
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
                    row.contextRequested(mouse.x + Theme.iconSm, mouse.y)
            }
        }
    }
}
