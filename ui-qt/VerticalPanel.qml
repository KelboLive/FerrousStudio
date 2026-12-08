import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Vertical canvas editor (`vertical` dock).
//
// The geometry the editor starts from comes from
// `ferrous_vertical_plan_json(scene, w, h)`; every edit is validated by
// `ferrous_vertical_validate_json` and Apply writes the scene's `vertical`
// array through `ferrous_engine_set_collection`, then reads it back.
//
// The canvas below draws the engine's "vertical" shared-preview target while
// that target is live (the already-composed vertical frame, imported as a
// scene-graph texture — no second render and no CPU read-back), with the
// placement boxes (x/y/scale/rotation, crop-aware), the advisory safe-area
// bands from the crate's presets and a label per source on top of it. When the
// target is unavailable the same boxes are the schematic preview, with the
// reason in the notice below the header. The engine renders from the same
// placements once they are applied.
//
// Layering is deliberate and is the rule the design asks for
// (docs/mockups/ui-editing-docks.html, "Vertical canvas"):
//   frame -> live texture -> thirds -> trim bands -> safe window -> boxes.
// The texture stays at the bottom of that stack, so a band or a box is always
// readable over the picture. Selection (the 8 handles) is local UI state only:
// it never touches the placement model, and the bridge remains the source of
// truth for every number on this page.
//
// Every plan row is drawn, whatever state it is in: a source the plan leaves out
// of the vertical canvas (`visible: false`) is a faded box, and a source whose
// size is not known yet is a placeholder box with its name and "no picture yet"
// instead of nothing at all. The overlay is told `editPlacements`, so the same
// boxes stay selectable and draggable in those states (CanvasEditor.qml); the
// remove affordance (x in the box header, Delete/Backspace, the row's Remove)
// stages `visible: false` through the bridge, so Apply still writes it and
// Revert still restores it.
Rectangle {
    id: root

    // KDDW moves the guest into a second native window when the dock floats.
    // The shared-texture node belongs to the old window's RHI; hiding the item
    // while floating avoids the stale window/RHI path (the schematic remains).
    property bool dockFloating: false

    readonly property int previewPad: 10
    readonly property bool hasPlan: verticalBridge.placementCount > 0
    readonly property real fitScale: Math.max(0.0001, Math.min(
        (previewArea.width - previewPad * 2) / Math.max(1, verticalBridge.canvasWidth),
        (previewArea.height - previewPad * 2) / Math.max(1, verticalBridge.canvasHeight)))

    // The placement the canvas draws the 8 handles around. UI-only: set by a
    // tap on a box or on a row's name, never written back to the engine.
    property real selectedId: 0
    // Crop mode for the canvas overlay (`C` or the editor's own toggle). It is
    // UI state only: crop edits stage in the plan like every other edit.
    property bool cropRequested: false
    // True while the shared overlay owns a gesture; the active schematic box
    // stands down so the live overlay box is the only one moving.
    property bool canvasGestureActive: false

    // The selected placement, or the first one that can be drawn, so the editor
    // always shows the design's selected state after a re-plan. Every row is
    // drawable now (a removed row is a faded box, a size-less row is a
    // placeholder), so a selection exists even on a scene whose only source the
    // plan left out: before this, a hidden row made the selection -1 and the
    // whole canvas un-draggable.
    function activePlacementId() {
        const rows = verticalBridge.placements
        for (let i = 0; i < rows.length; ++i) {
            if (Number(rows[i].itemId) === Number(selectedId))
                return Number(rows[i].itemId)
        }
        for (let i = 0; i < rows.length; ++i) {
            if (rows[i].visible === true)
                return Number(rows[i].itemId)
        }
        return rows.length > 0 ? Number(rows[0].itemId) : -1
    }

    readonly property real activeId: activePlacementId()

    // The box a placement whose source has no known size is drawn (and dragged)
    // as. Preview geometry only: nothing writes a scale or a crop for it, and
    // the real size replaces it as soon as the engine reports one.
    function placeholderBox() {
        const canvasWidth = Math.max(1, verticalBridge.canvasWidth)
        const canvasHeight = Math.max(1, verticalBridge.canvasHeight)
        // 42 % of the canvas width at 16:9: big enough to read a name and grab,
        // small enough to stay out of the way until the real box replaces it.
        const width = Math.min(canvasWidth, Math.max(24, Math.round(canvasWidth * 0.42)))
        const height = Math.min(canvasHeight, Math.max(24, Math.round(width * 9 / 16)))
        return { width: width, height: height }
    }

    // A row with a real box. The plan reports `hasSize` from the size array, so
    // a plan that assumed 0×0 would otherwise draw a 2 px box that cannot be
    // hit: treat that as "no picture yet" too.
    function rowSized(row) {
        return row !== null && row !== undefined && row.hasSize === true
               && Number(row.width) > 0 && Number(row.height) > 0
    }

    // The verify harness reads the overlay's own hit test so it can prove the
    // drag path without synthesising mouse events.
    function canvasHitId(cx, cy) {
        const hit = verticalCanvasEditor.itemAt(Number(cx), Number(cy))
        return hit === null ? 0 : Number(hit.id)
    }

    // ...and its flags (plan-aware hit test, remove affordance) for the same
    // reason: the case asserts what the canvas was told, not a pixel.
    function canvasEditorState() {
        return {
            editable: verticalCanvasEditor.editable,
            editPlacements: verticalCanvasEditor.editPlacements,
            removable: verticalCanvasEditor.removable,
            items: verticalCanvasEditor.items.length
        }
    }

    // A source locked in the Sources panel is not editable on the canvas either.
    // The plan rows do not carry the flag, so read the collection the tree uses.
    readonly property var lockedSourceIds: {
        const table = {}
        const list = engineBridge.sources
        for (let i = 0; i < list.length; ++i) {
            if (list[i].locked === true)
                table[String(list[i].id)] = true
        }
        return table
    }

    // The plan's placements as CanvasEditor's model: canvas pixels, float
    // precision kept (the plan stores floats), crop and native size included.
    // A row without a real box carries the placeholder rect the surface draws,
    // so the overlay hit-tests exactly what the owner sees.
    readonly property var canvasItems: {
        const rows = verticalBridge.placements
        const locked = root.lockedSourceIds
        const placeholder = root.placeholderBox()
        const items = []
        for (let i = 0; i < rows.length; ++i) {
            const row = rows[i]
            const sized = root.rowSized(row)
            items.push({
                id: Number(row.itemId),
                name: String(row.name !== undefined ? row.name : ""),
                x: Number(row.x),
                y: Number(row.y),
                scaleX: Number(row.scaleX),
                scaleY: Number(row.scaleY),
                rotation: Number(row.rotation || 0),
                cropLeft: Number(row.cropLeft || 0),
                cropTop: Number(row.cropTop || 0),
                cropRight: Number(row.cropRight || 0),
                cropBottom: Number(row.cropBottom || 0),
                sourceWidth: Number(row.sourceWidth || 0),
                sourceHeight: Number(row.sourceHeight || 0),
                placeholderWidth: sized ? 0 : placeholder.width,
                placeholderHeight: sized ? 0 : placeholder.height,
                hasSize: sized,
                visible: row.visible === true,
                locked: locked[String(row.itemId)] === true,
                isGroup: String(row.kind || "") === "group"
            })
        }
        return items
    }

    // Crop is in source pixels; a left/top crop also moves the placement so the
    // kept picture stays where it was (the plan anchors the box at x/y).
    function commitPlacementCrop(id, left, top, right, bottom) {
        const rows = verticalBridge.placements
        let row = null
        for (let i = 0; i < rows.length; ++i) {
            if (Number(rows[i].itemId) === Number(id))
                row = rows[i]
        }
        if (row === null)
            return
        const l = Math.round(left)
        const t = Math.round(top)
        const r = Math.round(right)
        const b = Math.round(bottom)
        const deltaLeft = l - Number(row.cropLeft || 0)
        const deltaTop = t - Number(row.cropTop || 0)
        if (deltaLeft !== 0 || deltaTop !== 0) {
            verticalBridge.setPlacementPosition(id,
                                                Number(row.x) + deltaLeft * Number(row.scaleX),
                                                Number(row.y) + deltaTop * Number(row.scaleY))
        }
        verticalBridge.setPlacementCrop(id, l, t, r, b)
    }

    function modeIndex() {
        const index = ["fit", "fill", "stretch", "centre"].indexOf(verticalBridge.mode)
        return index < 0 ? 0 : index
    }

    // The bridge is the source of truth for the mapping mode. `currentIndex` cannot be a binding:
    // a user selection assigns it internally, which silently breaks the binding, and the combo then
    // stops following the bridge. The verify case caught exactly that (it showed the old mode).
    function syncModeBox() {
        const index = root.modeIndex()
        if (modeBox.currentIndex !== index)
            modeBox.currentIndex = index
    }

    Connections {
        target: verticalBridge
        function onCanvasChanged() { root.syncModeBox() }
        // The combo is the bridge's view of `mode`, so it has to follow a mode change too. It only
        // listened for canvas changes, which is why a mode written by the bridge (or by the verify
        // case) left the combo showing the previous value until the canvas was switched.
        function onModeChanged() { root.syncModeBox() }
    }

    // A floating KDDW window has no shared glass backdrop, so Studio Glass uses
    // the solid panel colour here (same rule as MultiviewPanel).
    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.glassy ? Theme.panel : Theme.panelFill
    radius: 0
    border.width: 0

    // ---------------------------------------------------------------- pieces
    component SectionLabel: Text {
        Layout.fillWidth: true
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.bold: true
        font.letterSpacing: 1
    }

    // Status chip from the kit (radius 3, 9 px tracked mono). A `strong` chip
    // is a state that needs attention and carries its tone; a plain one is a
    // quiet fact and stays on the hairline.
    component MiniChip: Rectangle {
        property string label: ""
        property color highlight: Theme.border
        property bool strong: false

        implicitWidth: chipLabel.implicitWidth + Theme.space3 * 2
        implicitHeight: Theme.scaled(18)
        radius: Theme.radiusXs
        color: strong ? Qt.rgba(highlight.r, highlight.g, highlight.b, 0.14)
                      : "transparent"
        border.width: Theme.borderWidth
        border.color: strong ? Qt.rgba(highlight.r, highlight.g, highlight.b, 0.55)
                             : Theme.lineSoft

        Text {
            id: chipLabel
            anchors.centerIn: parent
            text: parent.label
            color: parent.strong ? parent.highlight : Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 0.5
            Accessible.role: Accessible.StaticText
            Accessible.name: parent.label
        }
    }

    component FieldLabel: Text {
        color: Theme.muted
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
    }

    // A platform trim band is a fill with an edge and the pixel count printed
    // inside (a number from the crate, not a guess at a percentage). Amber,
    // never red: it is advisory, not a failure.
    component TrimBand: Rectangle {
        id: band

        property string name: ""
        property int pixels: 0
        property bool fromBottom: false

        color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.10)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.40)

        Text {
            x: Theme.space1
            y: band.fromBottom ? band.height - height - Theme.space1 : Theme.space1
            width: band.width - Theme.space2
            text: band.name + " · " + band.pixels + " px"
            color: Theme.warn
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: band.name + ", " + band.pixels + " pixels, advisory"
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        // ---------------------------------------------------------------- header
        // One 30 px header: name, the two states, the canvas fact. The dock's
        // KDDW title bar owns the tab; this is the editing header underneath it.
        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.rowDock
            spacing: Theme.space2

            Text {
                text: "Vertical canvas"
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTitle
                font.weight: Font.DemiBold
                elide: Text.ElideRight
                Layout.maximumWidth: Math.max(120, root.width * 0.42)
            }

            MiniChip {
                // Live means the shared vertical ring is delivering frames; the
                // schematic is the fallback, never the default.
                label: verticalPreview.live
                       ? "LIVE VERTICAL" + (verticalPreview.fps > 0
                                            ? " · " + Math.round(verticalPreview.fps) + " fps"
                                            : "")
                       : "SCHEMATIC PREVIEW"
                highlight: verticalPreview.live ? Theme.ok : Theme.warn
                strong: true
            }

            MiniChip {
                label: verticalBridge.dirty ? "dirty" : (verticalBridge.valid ? "saved" : "invalid")
                highlight: verticalBridge.dirty ? Theme.accent2
                                                : (verticalBridge.valid ? Theme.ok : Theme.warn)
                strong: verticalBridge.dirty || !verticalBridge.valid
            }

            MiniChip {
                label: verticalBridge.available ? "FFI ready" : "FFI unavailable"
                highlight: verticalBridge.available ? Theme.faint : Theme.warn
                strong: !verticalBridge.available
            }

            Item { Layout.fillWidth: true }

            MiniChip {
                label: verticalBridge.aspectText + " · " + verticalBridge.canvasWidth
                       + " × " + verticalBridge.canvasHeight
                       + (verticalBridge.presetId === "custom" ? " · custom" : "")
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ---------------------------------------------------------------- notice
        // The honesty line: schematic is written down here as well as in the
        // header chip, and the fallback's own reason is carried verbatim.
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: noticeText.implicitHeight + Theme.space2 * 2
            radius: Theme.radiusXs
            color: Qt.rgba(tone.r, tone.g, tone.b, 0.07)
            border.width: Theme.borderWidth
            border.color: Qt.rgba(tone.r, tone.g, tone.b, 0.30)

            readonly property color tone: verticalPreview.live ? Theme.ok : Theme.warn

            Rectangle {
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: Theme.focusWidth
                color: parent.tone
            }

            Text {
                id: noticeText
                // Not anchors.fill: the strip's height comes from this text's implicit height,
                // and filling the parent as well makes Qt break the loop by dropping the width,
                // so the sentence ran past the right edge and was clipped by the dock.
                x: Theme.space3
                y: Theme.space2
                width: Math.max(0, parent.width - Theme.space3 - Theme.space2)
                text: verticalPreview.live
                      ? "Live vertical canvas. The picture is the engine's already-composed vertical "
                        + "frame, imported as a shared BGRA8 texture; the boxes and safe-area bands "
                        + "below are the placements drawn on top of it."
                      : "Schematic preview. "
                        + (verticalPreview.reasonText !== ""
                           ? verticalPreview.reasonText + " "
                           : "")
                        + "These are the scene's vertical placement boxes and the advisory "
                        + "safe-area bands, not a live vertical frame. The engine renders the same "
                        + "placements; Apply stores them in the scene."
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
            }
        }

        // --------------------------------------------------------------- content
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: Theme.space3

            // -------------------------------------------------------- canvas
            Rectangle {
                id: previewHost
                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.minimumWidth: 260
                Layout.minimumHeight: 320
                radius: Theme.radiusXs
                color: Theme.bg
                border.width: Theme.borderWidth
                border.color: Theme.lineSoft
                clip: true

                Text {
                    anchors.centerIn: parent
                    width: Math.min(parent.width - 24, 300)
                    visible: !root.hasPlan
                    text: !verticalBridge.available
                          ? "Vertical bridge unavailable:\n" + verticalBridge.detail
                          : (verticalBridge.sceneName === ""
                             ? "Waiting for the engine and the scene plan.\n"
                               + verticalBridge.status
                             : "No placement to draw. The scene has no source with a picture.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                    horizontalAlignment: Text.AlignHCenter
                    lineHeight: Theme.leadingMeta
                    lineHeightMode: Text.FixedHeight
                }

                Text {
                    anchors.top: parent.top
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.margins: 6
                    text: verticalBridge.canvasWidth + " × " + verticalBridge.canvasHeight
                          + " · " + verticalBridge.aspectText
                          + " · editor canvas (output size: Settings → Video)"
                          + (verticalPreview.live
                             ? " · live texture " + verticalPreview.width + "×"
                               + verticalPreview.height
                             : "")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }

                Item {
                    id: previewArea
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.topMargin: 20
                    anchors.bottomMargin: 6
                    anchors.leftMargin: Theme.space1
                    anchors.rightMargin: Theme.space1

                    // The canvas frame is the vertical canvas, aspect-correct.
                    Item {
                        id: canvasFrame
                        width: verticalBridge.canvasWidth * root.fitScale
                        height: verticalBridge.canvasHeight * root.fitScale
                        anchors.centerIn: parent
                        clip: true

                        Rectangle {
                            anchors.fill: parent
                            color: Theme.bg
                            border.width: Theme.borderWidth
                            border.color: Theme.border
                        }

                        // Live vertical picture: the engine's shared BGRA8 ring for the
                        // "vertical" target, imported as a scene-graph texture (the same
                        // protocol as the horizontal Preview pane: shared fence waited
                        // before sampling, free_value signalled after submission, no CPU
                        // read-back and no second render of the scene). The item is
                        // aspect-correct by construction — the frame is the canvas — so
                        // it fills the frame exactly. It stays visible so it keeps
                        // acquiring; it draws nothing while the ring is not delivering,
                        // which reveals the schematic beneath.
                        VerticalTextureItem {
                            id: verticalTexture
                            anchors.fill: parent
                            visible: !root.dockFloating
                            controller: verticalPreview
                        }

                        // Thirds, painted on the frame (not on the texture): a rule of
                        // thirds is a framing aid, and it never becomes a second pass.
                        Repeater {
                            model: 2

                            Rectangle {
                                required property int index
                                x: Math.round((index + 1) * parent.width / 3)
                                width: Theme.dividerWidth
                                height: parent.height
                                color: Qt.rgba(Theme.text.r, Theme.text.g, Theme.text.b, 0.05)
                            }
                        }

                        Repeater {
                            model: 2

                            Rectangle {
                                required property int index
                                y: Math.round((index + 1) * parent.height / 3)
                                width: parent.width
                                height: Theme.dividerWidth
                                color: Qt.rgba(Theme.text.r, Theme.text.g, Theme.text.b, 0.05)
                            }
                        }

                        // Top / bottom platform chrome (advisory; from the crate).
                        // Above the texture so the covered rows stay visible, below
                        // the boxes so a placement is never hidden by a band.
                        TrimBand {
                            id: topTrim
                            x: 0
                            y: 0
                            width: parent.width
                            height: verticalBridge.safeTop * root.fitScale
                            visible: verticalBridge.safeAreaVisible && verticalBridge.safeTop > 0
                            name: "top trim"
                            pixels: verticalBridge.safeTop
                        }

                        TrimBand {
                            id: bottomTrim
                            x: 0
                            y: parent.height - height
                            width: parent.width
                            height: verticalBridge.safeBottom * root.fitScale
                            visible: verticalBridge.safeAreaVisible && verticalBridge.safeBottom > 0
                            name: "bottom trim"
                            pixels: verticalBridge.safeBottom
                            fromBottom: true
                        }

                        // The safe rows a face should stay inside.
                        Rectangle {
                            x: 0
                            y: verticalBridge.safeTop * root.fitScale
                            width: parent.width
                            height: Math.max(0, parent.height
                                                - (verticalBridge.safeTop + verticalBridge.safeBottom)
                                                  * root.fitScale)
                            visible: verticalBridge.safeAreaVisible && verticalBridge.safeTop
                                     + verticalBridge.safeBottom > 0
                            color: "transparent"
                            border.width: Theme.borderWidth
                            border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.35)
                        }

                        // Canvas facts inside the frame: dimensions in the corner,
                        // the aspect as a chip. A scrim keeps 9 px legible over a
                        // bright capture; they step out of the trim labels' way on
                        // a small frame.
                        Rectangle {
                            anchors.left: parent.left
                            anchors.top: parent.top
                            anchors.margins: Theme.space1
                            visible: parent.width > 260
                            width: canvasDim.implicitWidth + Theme.space3
                            height: canvasDim.implicitHeight + Theme.space1
                            radius: Theme.radiusXs
                            color: Theme.scrim

                            Text {
                                id: canvasDim
                                anchors.centerIn: parent
                                text: verticalBridge.canvasWidth + " × " + verticalBridge.canvasHeight
                                color: Qt.rgba(Theme.text.r, Theme.text.g, Theme.text.b, 0.80)
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                Accessible.role: Accessible.StaticText
                                Accessible.name: verticalBridge.canvasWidth + " by "
                                                 + verticalBridge.canvasHeight + " canvas pixels"
                            }
                        }

                        Rectangle {
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.margins: Theme.space1
                            width: aspectLabel.implicitWidth + Theme.space3
                            height: aspectLabel.implicitHeight + Theme.space1
                            radius: Theme.radiusXs
                            color: Theme.scrim
                            border.width: Theme.borderWidth
                            border.color: Theme.lineSoft

                            Text {
                                id: aspectLabel
                                anchors.centerIn: parent
                                text: verticalBridge.aspectText
                                color: Theme.text
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.bold: true
                                Accessible.role: Accessible.StaticText
                                Accessible.name: "Aspect " + verticalBridge.aspectText
                            }
                        }

                        Repeater {
                            model: verticalBridge.placements

                            Item {
                                id: placementItem

                                required property int index
                                required property var modelData

                                readonly property real scale: root.fitScale
                                readonly property bool active: root.activeId === Number(modelData.itemId)
                                readonly property bool sized: root.rowSized(modelData)
                                readonly property var placeholder: root.placeholderBox()
                                readonly property color boxColor: modelData.offCanvas ? Theme.warn
                                                                                       : Theme.accent
                                // The box the overlay hit-tests: the plan's own box, or the
                                // placeholder for a source that has not reported a size yet.
                                readonly property real boxWidth: sized ? modelData.width
                                                                       : placeholder.width
                                readonly property real boxHeight: sized ? modelData.height
                                                                        : placeholder.height

                                x: modelData.x * scale
                                y: modelData.y * scale
                                width: Math.max(2, boxWidth * scale)
                                height: Math.max(2, boxHeight * scale)
                                // The active placement stands down while a gesture is in
                                // flight: the shared overlay draws the live box and this
                                // schematic would otherwise sit still under it. A row the
                                // plan leaves out of the canvas is drawn faded rather than
                                // dropped: it is still a placement, and it has to stay
                                // visible (and draggable) to be brought back.
                                visible: !(placementItem.active && root.canvasGestureActive)
                                opacity: modelData.visible ? 1 : 0.45
                                transform: Rotation {
                                    origin.x: placementItem.width / 2
                                    origin.y: placementItem.height / 2
                                    angle: modelData.rotation
                                }

                                // A source with no size yet keeps its placement point marked,
                                // and the placeholder box around it is what the owner drags.
                                Rectangle {
                                    anchors.centerIn: parent
                                    visible: !placementItem.sized
                                    width: 8
                                    height: 8
                                    radius: 4
                                    color: placementItem.active ? Theme.accent : Theme.muted
                                    border.width: Theme.borderWidth
                                    border.color: Theme.text
                                }

                                // Selected: accent edge + 18 % wash. Quiet: a faint
                                // outline so the layer stack stays legible. Dirty keeps
                                // its accent2 edge (the bridge's state, not the design's).
                                // A row the plan leaves out (or that was removed here) keeps
                                // a dashed muted edge: it is still there, just not on air.
                                Rectangle {
                                    anchors.fill: parent
                                    color: Qt.rgba(placementItem.boxColor.r,
                                                   placementItem.boxColor.g,
                                                   placementItem.boxColor.b,
                                                   placementItem.active ? 0.18
                                                                        : (modelData.offCanvas ? 0.10
                                                                                               : 0.06))
                                    border.width: modelData.dirty ? Theme.focusWidth : Theme.borderWidth
                                    border.color: placementItem.active
                                                  ? placementItem.boxColor
                                                  : (!modelData.visible
                                                     ? Qt.rgba(Theme.muted.r, Theme.muted.g,
                                                               Theme.muted.b, 0.70)
                                                     : (modelData.offCanvas
                                                        ? Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                                  Theme.warn.b, 0.70)
                                                        : (modelData.dirty
                                                           ? Theme.accent2
                                                           : Qt.rgba(Theme.muted.r, Theme.muted.g,
                                                                     Theme.muted.b, 0.35))))
                                    radius: Theme.radiusXs
                                }

                                // The label follows the box, and it is never the thing that
                                // goes missing: a small placement elides its name, it does not
                                // disappear (a bare rectangle reads as a bug). The scrim keeps
                                // 9 px legible over a bright live frame. It is a sibling, not a
                                // Column child: sizing it from the Column's height inside the
                                // Column would be a binding loop.
                                Rectangle {
                                    x: Theme.space3 - Theme.space1
                                    y: Theme.space3 - Theme.space1
                                    width: boxLabel.width + Theme.space2
                                    height: boxLabel.height + Theme.space2
                                    visible: boxLabel.visible
                                    radius: Theme.radiusXs
                                    color: Qt.rgba(Theme.scrim.r, Theme.scrim.g,
                                                   Theme.scrim.b, 0.45)
                                }

                                Column {
                                    id: boxLabel

                                    x: Theme.space3
                                    y: Theme.space3
                                    // The selected box also carries the x in its header (drawn by
                                    // the overlay); the label reserves that square so the name
                                    // never runs under it.
                                    width: Math.max(0, parent.width - Theme.space3 * 2
                                                    - (placementItem.active
                                                       ? Theme.scaled(20) : 0))
                                    spacing: 0
                                    visible: parent.height > 10

                                    Text {
                                        width: parent.width
                                        text: modelData.name
                                              + (!placementItem.sized ? " · no picture yet" : "")
                                              + (!modelData.visible ? " · removed" : "")
                                              + (modelData.offCanvas ? " · off canvas" : "")
                                              + (root.lockedSourceIds[String(modelData.itemId)]
                                                 === true ? " · locked" : "")
                                        color: placementItem.active ? Theme.text : Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }

                                    Text {
                                        width: parent.width
                                        visible: placementItem.height > 34
                                        text: placementItem.sized
                                              ? modelData.role + " · " + modelData.behaviour
                                              : "drag to place it; the picture sizes it"
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }
                                }
                            }
                        }

                        // One shared overlay (CanvasEditor.qml) owns every gesture on
                        // this canvas: click to select, drag to move, the eight handles
                        // to resize, the handle above to rotate, crop mode, snapping
                        // guides, keyboard nudge and the remove affordance (the x in the
                        // selected box's header, Delete/Backspace). It draws above the
                        // live texture and the schematic boxes (this is the last child of
                        // the frame) and every commit still goes through the plan, so
                        // Apply stays the only engine write.
                        CanvasEditor {
                            id: verticalCanvasEditor
                            objectName: "verticalCanvasEditor"
                            anchors.fill: parent
                            editable: verticalBridge.available && root.hasPlan
                            // The plan is the model: a row it leaves out, or one whose
                            // source has no size yet, is still a placement the owner has to
                            // be able to pick up (this was why the canvas could not be
                            // dragged at all on such a scene).
                            editPlacements: true
                            removable: verticalBridge.available && root.hasPlan
                            canvasWidth: verticalBridge.canvasWidth
                            canvasHeight: verticalBridge.canvasHeight
                            items: root.canvasItems
                            selectedId: root.activeId
                            // The plan keeps float precision; the program rounds.
                            integerPixels: false
                            minScale: 0.01
                            maxScale: 16
                            cropMode: root.cropRequested
                            onGestureChanged: root.canvasGestureActive =
                                              verticalCanvasEditor.gesture !== ""
                            onSelectionRequested: function (id) { root.selectedId = id }
                            onSelectionCleared: {
                                root.cropRequested = false
                                root.selectedId = 0
                            }
                            onCropModeRequested: function (on) { root.cropRequested = on }
                            onMoveCommitted: function (id, x, y) {
                                verticalBridge.setPlacementPosition(id, x, y)
                            }
                            onResizeCommitted: function (id, x, y, scaleX, scaleY) {
                                verticalBridge.setPlacementScale(id, scaleX, scaleY)
                                verticalBridge.setPlacementPosition(id, x, y)
                            }
                            onRotateCommitted: function (id, degrees) {
                                verticalBridge.setPlacementRotation(id, degrees)
                            }
                            onCropCommitted: function (id, left, top, right, bottom) {
                                root.commitPlacementCrop(id, left, top, right, bottom)
                            }
                            // Removing a placement is not representable: the plan is derived
                            // from the scene, and the FFI has no "delete a vertical placement"
                            // call. What the scene *does* model is "this source is not on the
                            // vertical canvas" - `visible: false` in the scene's `vertical`
                            // array - so the x, Delete/Backspace and the row's Remove stage
                            // exactly that, through the same setter the row's toggle uses.
                            // Apply writes it, Revert restores the saved plan.
                            onRemoveRequested: function (id) {
                                verticalBridge.setPlacementVisible(id, false)
                            }
                        }
                    }
                } // previewArea
            }

            // ---------------------------------------------------------- controls
            // The editor column is the mockup's second column: targets, the
            // mapping, then the placement rows. No card around it, so the
            // canvas is the only framed surface (as in the mockup).
            Rectangle {
                Layout.preferredWidth: 340
                Layout.fillHeight: true
                color: "transparent"

                ColumnLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space3
                    anchors.rightMargin: Theme.space1
                    spacing: Theme.space3

                    SectionLabel { text: "TARGETS" }

                    // The crate's canvas presets are the platform targets: a
                    // switch re-plans the placements and stages a diff like any
                    // other edit. The numbers are the preset's own.
                    Flow {
                        id: targetFlow
                        Layout.fillWidth: true
                        Layout.preferredHeight: implicitHeight
                        spacing: Theme.space2

                        Repeater {
                            model: verticalBridge.canvasPresets

                            FerrousButton {
                                required property var modelData

                                compact: true
                                radius: Theme.radiusXs
                                font.pixelSize: Theme.fontTable
                                text: modelData.aspect + " · " + modelData.width
                                      + "×" + modelData.height
                                selected: modelData.id === verticalBridge.presetId
                                enabled: verticalBridge.available
                                onClicked: verticalBridge.setPreset(modelData.id)

                                Accessible.name: modelData.label + " canvas, safe area "
                                                 + modelData.safeTop + " top, "
                                                 + modelData.safeBottom + " bottom"
                                FerrousToolTip {
                                    text: modelData.note + " · safe "
                                                  + modelData.safeTop + " / " + modelData.safeBottom
                                                  + " px (advisory)"
                                    shown: parent.hovered && !verifyMode
                                }
                            }
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FieldLabel { text: "mode" }

                        FerrousCombo {
                            id: modeBox
                            Layout.fillWidth: true
                            Layout.preferredWidth: 140
                            compact: true
                            model: ["fit", "fill", "stretch", "centre"]
                            enabled: verticalBridge.available
                            Component.onCompleted: root.syncModeBox()
                            onActivated: function (index) {
                                verticalBridge.setMode(model[index])
                                root.syncModeBox()
                            }

                            FerrousToolTip {
                                text: "Mapping used for sources without a placement yet"
                                shown: parent.hovered && !verifyMode
                            }
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousButton {
                            text: "Safe-area guides"
                            compact: true
                            checkable: true
                            checked: verticalBridge.safeAreaVisible
                            onClicked: verticalBridge.setSafeAreaVisible(checked)

                            FerrousToolTip {
                                text: verticalBridge.safeAreaNote
                                shown: parent.hovered && !verifyMode
                            }
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            text: verticalBridge.safeTop + " / " + verticalBridge.safeBottom
                                  + " px · advisory"
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: verticalBridge.sceneName === "" ? "no scene planned"
                                                              : verticalBridge.sceneName
                                                                + " · " + verticalBridge.placementCount
                                                                + " placement(s)"
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }

                    Text {
                        Layout.fillWidth: true
                        text: verticalBridge.canvasWidth + "×" + verticalBridge.canvasHeight
                              + " · " + verticalBridge.aspectText
                              + " · main " + verticalBridge.mainWidth + "×"
                              + verticalBridge.mainHeight
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredHeight: Theme.dividerWidth
                        color: Theme.lineSoft
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: "PLACEMENTS"
                            Layout.fillWidth: true
                        }

                        FerrousButton {
                            text: "Reset to mode"
                            compact: true
                            enabled: verticalBridge.available && verticalBridge.placementCount > 0
                            onClicked: verticalBridge.resetToMode()

                            FerrousToolTip {
                                text: "ferrous_vertical_defaults_json for the current mode"
                                shown: parent.hovered && !verifyMode
                            }
                        }
                    }

                    Flickable {
                        id: placementScroll
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        clip: true
                        contentWidth: width
                        contentHeight: rowsColumn.height
                        boundsBehavior: Flickable.StopAtBounds
                        ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

                        ColumnLayout {
                            id: rowsColumn
                            width: placementScroll.width
                            spacing: Theme.space2

                            Repeater {
                                model: verticalBridge.placements

                                Rectangle {
                                    id: sourceRow

                                    required property var modelData

                                    readonly property bool rowActive: root.activeId === modelData.itemId

                                    Layout.fillWidth: true
                                    implicitHeight: sourceColumn.implicitHeight + Theme.space3
                                    radius: Theme.radiusXs
                                    color: rowActive ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                               Theme.accent.b, 0.10)
                                                     : Theme.panelFill
                                    border.width: Theme.borderWidth
                                    border.color: rowActive ? Theme.selectedEdge
                                                            : (modelData.dirty ? Theme.accent2
                                                                               : Theme.lineSoft)

                                    // The list and the rectangle are the same data:
                                    // a 2 px accent bar marks the row whose box
                                    // carries the handles.
                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.top: parent.top
                                        anchors.bottom: parent.bottom
                                        anchors.topMargin: Theme.space2
                                        anchors.bottomMargin: Theme.space2
                                        width: Theme.focusWidth
                                        radius: Theme.radiusXs
                                        color: Theme.accent
                                        visible: sourceRow.rowActive
                                    }

                                    ColumnLayout {
                                        id: sourceColumn
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.leftMargin: Theme.space3
                                        anchors.rightMargin: Theme.space2
                                        spacing: Theme.space2

                                        RowLayout {
                                            Layout.fillWidth: true
                                            spacing: Theme.space2

                                            Text {
                                                Layout.fillWidth: true
                                                text: modelData.name
                                                color: sourceRow.rowActive ? Theme.text : Theme.muted
                                                font.family: Theme.uiFont
                                                font.pixelSize: Theme.fontTable
                                                font.bold: true
                                                elide: Text.ElideRight

                                                TapHandler {
                                                    onTapped: root.selectedId = modelData.itemId
                                                }

                                                HoverHandler { cursorShape: Qt.PointingHandCursor }

                                                FerrousToolTip {
                                                    text: "Select this placement in the canvas"
                                                    shown: hoverHandler.hovered
                                                                     && !verifyMode
                                                }

                                                HoverHandler { id: hoverHandler }
                                            }

                                            MiniChip {
                                                label: modelData.role
                                                highlight: modelData.hasSize ? Theme.border
                                                                             : Theme.warn
                                                strong: !modelData.hasSize
                                            }

                                            FerrousButton {
                                                text: modelData.visible ? "Visible" : "Hidden"
                                                compact: true
                                                checkable: true
                                                checked: modelData.visible
                                                onClicked: verticalBridge.setPlacementVisible(
                                                               modelData.itemId, checked)

                                                FerrousToolTip {
                                                    text: modelData.visible
                                                          ? "Hide this source on the vertical canvas "
                                                            + "(staged; Apply writes it)"
                                                          : "Show this source on the vertical canvas "
                                                            + "again"
                                                    shown: parent.hovered && !verifyMode
                                                }
                                            }

                                            // A visible remove affordance, not only a menu: "not on
                                            // the vertical canvas" is a flag the scene owns
                                            // (`visible` in its `vertical` array), so this hides the
                                            // placement from the plan instead of deleting the source.
                                            // Staged like every other edit: Apply writes it, Revert
                                            // restores the saved plan.
                                            FerrousButton {
                                                text: "Remove"
                                                compact: true
                                                enabled: verticalBridge.available
                                                         && modelData.visible
                                                onClicked: verticalBridge.setPlacementVisible(
                                                               modelData.itemId, false)

                                                FerrousToolTip {
                                                    text: "Take this source off the vertical canvas "
                                                          + "(the scene keeps the source; Apply writes "
                                                          + "it, Revert restores it)"
                                                    shown: parent.hovered && !verifyMode
                                                }
                                            }

                                            FerrousButton {
                                                text: "Default"
                                                compact: true
                                                enabled: verticalBridge.available
                                                onClicked: verticalBridge.resetPlacement(
                                                               modelData.itemId)

                                                FerrousToolTip {
                                                    text: "Reset this source to the mode's default"
                                                    shown: parent.hovered && !verifyMode
                                                }
                                            }
                                        }

                                        RowLayout {
                                            Layout.fillWidth: true
                                            spacing: Theme.space2

                                            FieldLabel { text: "x" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 58
                                                implicitHeight: Theme.controlSm
                                                from: -16384
                                                to: 16384
                                                step: 1
                                                decimals: 1
                                                value: modelData.x
                                                commitOnRelease: true
                                                accessibleName: "x position, canvas pixels"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementPosition(
                                                                modelData.itemId, v, modelData.y)
                                                }
                                            }

                                            FieldLabel { text: "y" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 58
                                                implicitHeight: Theme.controlSm
                                                from: -16384
                                                to: 16384
                                                step: 1
                                                decimals: 1
                                                value: modelData.y
                                                commitOnRelease: true
                                                accessibleName: "y position, canvas pixels"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementPosition(
                                                                modelData.itemId, modelData.x, v)
                                                }
                                            }

                                            FieldLabel { text: "scale" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 58
                                                implicitHeight: Theme.controlSm
                                                from: 0.01
                                                to: 16
                                                step: 0.01
                                                decimals: 2
                                                value: modelData.scaleX
                                                commitOnRelease: true
                                                accessibleName: "scale, times"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementScale(
                                                                modelData.itemId, v, v)
                                                }
                                            }
                                        }

                                        RowLayout {
                                            Layout.fillWidth: true
                                            spacing: Theme.space2

                                            FieldLabel { text: "rot" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 62
                                                implicitHeight: Theme.controlSm
                                                from: -180
                                                to: 180
                                                step: 1
                                                decimals: 1
                                                unit: "°"
                                                value: modelData.rotation
                                                commitOnRelease: true
                                                accessibleName: "rotation, degrees"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementRotation(
                                                                modelData.itemId, v)
                                                }
                                            }

                                            FieldLabel { text: "crop l/t/r/b" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 42
                                                implicitHeight: Theme.controlSm
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropLeft
                                                commitOnRelease: true
                                                accessibleName: "crop left, canvas pixels"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementCrop(
                                                                modelData.itemId, v,
                                                                modelData.cropTop,
                                                                modelData.cropRight,
                                                                modelData.cropBottom)
                                                }
                                            }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 42
                                                implicitHeight: Theme.controlSm
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropTop
                                                commitOnRelease: true
                                                accessibleName: "crop top, canvas pixels"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementCrop(
                                                                modelData.itemId,
                                                                modelData.cropLeft, v,
                                                                modelData.cropRight,
                                                                modelData.cropBottom)
                                                }
                                            }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 42
                                                implicitHeight: Theme.controlSm
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropRight
                                                commitOnRelease: true
                                                accessibleName: "crop right, canvas pixels"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementCrop(
                                                                modelData.itemId,
                                                                modelData.cropLeft,
                                                                modelData.cropTop, v,
                                                                modelData.cropBottom)
                                                }
                                            }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 42
                                                implicitHeight: Theme.controlSm
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropBottom
                                                commitOnRelease: true
                                                accessibleName: "crop bottom, canvas pixels"
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementCrop(
                                                                modelData.itemId,
                                                                modelData.cropLeft,
                                                                modelData.cropTop,
                                                                modelData.cropRight, v)
                                                }
                                            }
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            text: {
                                                const parts = []
                                                if (modelData.hasSize)
                                                    parts.push("box "
                                                               + Math.round(modelData.width)
                                                               + "×" + Math.round(modelData.height)
                                                               + " px")
                                                if (modelData.hasSize)
                                                    parts.push("source " + modelData.sourceWidth
                                                               + "×" + modelData.sourceHeight)
                                                else
                                                    parts.push("no picture yet · the canvas draws a "
                                                               + "placeholder you can move")
                                                if (modelData.hasSize)
                                                    parts.push(Math.round(
                                                                   modelData.visibleFraction
                                                                   * 100) + "% on canvas")
                                                parts.push(modelData.behaviour)
                                                if (modelData.hiddenReason !== "")
                                                    parts.push("hidden: " + modelData.hiddenReason)
                                                return parts.join(" · ")
                                            }
                                            color: modelData.offCanvas ? Theme.warn : Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            elide: Text.ElideRight
                                        }
                                    }
                                }
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: verticalBridge.placementCount === 0
                                text: "No placements. Plan a scene with at least one source."
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: verticalBridge.planNotes.length > 0
                                text: verticalBridge.planNotes.map(function (note) {
                                    return note.name !== "" ? note.name + ": " + note.message
                                                            : note.message
                                }).join("\n")
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                            }
                        }
                    }
                }
            }
        }

        // ------------------------------------------------------------- results
        // Invalid is amber, never red (docs/mockups/README.md "Invalid is
        // amber"); red is reserved for on air and destructive actions.
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: Math.min(92, resultsColumn.implicitHeight + Theme.space2 * 2)
            visible: verticalBridge.errorCount + verticalBridge.warningCount > 0
            radius: Theme.radiusXs
            color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.07)
            border.width: Theme.borderWidth
            border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.40)
            clip: true

            ScrollView {
                anchors.fill: parent
                anchors.margins: Theme.space2
                clip: true

                ColumnLayout {
                    id: resultsColumn
                    width: parent.width
                    spacing: Theme.space1

                    Repeater {
                        model: verticalBridge.errors

                        Text {
                            Layout.fillWidth: true
                            text: modelData.path + " · " + modelData.code + " · "
                                  + modelData.message
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }
                    }

                    Repeater {
                        model: verticalBridge.warnings

                        Text {
                            Layout.fillWidth: true
                            text: modelData.path + " · " + modelData.code + " · "
                                  + modelData.message
                                  + (modelData.source !== "" ? " [" + modelData.source + "]"
                                                             : "")
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }
                    }
                }
            }
        }

        // ---------------------------------------------------------------- footer
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: verticalBridge.applyStatus !== ""
                      ? verticalBridge.applyStatus
                      : (verticalBridge.lastError !== "" ? verticalBridge.lastError
                                                         : verticalBridge.status)
                color: verticalBridge.errorCount > 0 ? Theme.warn
                                                     : (verticalBridge.applyStatus !== ""
                                                        ? Theme.ok : Theme.muted)
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }

            FerrousButton {
                text: "Revert"
                compact: true
                enabled: verticalBridge.dirty
                onClicked: verticalBridge.reload()

                FerrousToolTip {
                    text: "Discard local edits and plan again from the scene"
                    shown: parent.hovered && !verifyMode
                }
            }

            FerrousButton {
                text: verticalBridge.dirty ? "Apply" : "Applied"
                compact: true
                accent: verticalBridge.canApply
                enabled: verticalBridge.canApply
                onClicked: verticalBridge.apply()

                FerrousToolTip {
                    text: "Write the placements into the scene (one collection update)"
                    shown: parent.hovered && !verifyMode
                }
            }
        }
    }
}
