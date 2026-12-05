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
Rectangle {
    id: root

    readonly property int previewPad: 10
    readonly property bool hasPlan: verticalBridge.placementCount > 0
    readonly property real fitScale: Math.max(0.0001, Math.min(
        (previewArea.width - previewPad * 2) / Math.max(1, verticalBridge.canvasWidth),
        (previewArea.height - previewPad * 2) / Math.max(1, verticalBridge.canvasHeight)))

    function presetIndex() {
        const list = verticalBridge.canvasPresets
        for (let i = 0; i < list.length; ++i) {
            if (list[i].id === verticalBridge.presetId)
                return i
        }
        return -1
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
    color: Theme.glassy ? Theme.panel : Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    component SectionLabel: Text {
        Layout.fillWidth: true
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        font.bold: true
        font.letterSpacing: 1
    }

    component MiniChip: Rectangle {
        property string label: ""
        property color highlight: Theme.border

        implicitWidth: chipLabel.implicitWidth + 14
        height: 18
        radius: Theme.radiusSm
        color: Theme.surface
        border.width: 1
        border.color: highlight

        Text {
            id: chipLabel
            anchors.centerIn: parent
            text: parent.label
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }
    }

    component FieldLabel: Text {
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        // ---------------------------------------------------------------- header
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                text: "VERTICAL CANVAS"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            MiniChip {
                label: verticalBridge.available ? "FFI ready" : "FFI unavailable"
                highlight: verticalBridge.available ? Theme.border : Theme.warn
            }

            MiniChip {
                label: verticalBridge.dirty ? "dirty" : (verticalBridge.valid ? "saved" : "invalid")
                highlight: verticalBridge.dirty ? Theme.accent2
                                                : (verticalBridge.valid ? Theme.ok : Theme.warn)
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
            }

            Item { Layout.fillWidth: true }

            Text {
                text: verticalBridge.sceneName === "" ? "no scene planned"
                                                      : verticalBridge.sceneName
                                                      + " · " + verticalBridge.placementCount
                                                      + " placement(s)"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }

        Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

        // ---------------------------------------------------------------- notice
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: noticeText.implicitHeight + 10
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: verticalPreview.live ? Theme.ok : Theme.warn

            Text {
                id: noticeText
                anchors.fill: parent
                anchors.margins: 5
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
                color: verticalPreview.live ? Theme.ok : Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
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
                radius: Theme.radiusSm
                color: Theme.bg
                border.width: 1
                border.color: Theme.border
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
                }

                Text {
                    anchors.top: parent.top
                    anchors.left: parent.left
                    anchors.margins: 6
                    text: verticalBridge.canvasWidth + " × " + verticalBridge.canvasHeight
                          + " · " + verticalBridge.aspectText
                          + (verticalBridge.presetId === "custom" ? " · custom" : "")
                          + " · editor canvas (output size: Settings → Video)"
                          + (verticalPreview.live
                             ? " · live texture " + verticalPreview.width + "×"
                               + verticalPreview.height
                             : "")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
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
                        color: Theme.panel
                        border.width: 1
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
                        controller: verticalPreview
                    }

                    // Top / bottom platform chrome (advisory; from the crate).
                    Rectangle {
                        x: 0
                        y: 0
                        width: parent.width
                        height: verticalBridge.safeTop * root.fitScale
                        visible: verticalBridge.safeAreaVisible && verticalBridge.safeTop > 0
                        color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.16)

                        Text {
                            anchors.centerIn: parent
                            visible: parent.height > 16
                            text: "platform chrome · " + verticalBridge.safeTop + " px (advisory)"
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    Rectangle {
                        x: 0
                        y: parent.height - verticalBridge.safeBottom * root.fitScale
                        width: parent.width
                        height: verticalBridge.safeBottom * root.fitScale
                        visible: verticalBridge.safeAreaVisible && verticalBridge.safeBottom > 0
                        color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.16)

                        Text {
                            anchors.centerIn: parent
                            visible: parent.height > 16
                            text: "platform chrome · " + verticalBridge.safeBottom + " px (advisory)"
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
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
                        border.width: 1
                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.65)
                    }

                    Repeater {
                        model: verticalBridge.placements

                        Item {
                            id: placementItem

                            property real dragX: 0
                            property real dragY: 0
                            readonly property real scale: root.fitScale
                            readonly property color boxColor: index % 2 === 0 ? Theme.accent
                                                                              : Theme.accent2

                            x: modelData.x * scale
                            y: modelData.y * scale
                            width: Math.max(2, modelData.width * scale)
                            height: Math.max(2, modelData.height * scale)
                            visible: modelData.visible
                            opacity: modelData.visible ? 1 : 0.45
                            transform: [
                                Rotation {
                                    origin.x: placementItem.width / 2
                                    origin.y: placementItem.height / 2
                                    angle: modelData.rotation
                                },
                                Translate {
                                    x: placementItem.dragX
                                    y: placementItem.dragY
                                }
                            ]

                            // Sources without a known native size have no faithful box:
                            // a dot marks their placement point instead.
                            Rectangle {
                                anchors.centerIn: parent
                                visible: !modelData.hasSize
                                width: 8
                                height: 8
                                radius: 4
                                color: modelData.dirty ? Theme.accent2 : Theme.accent
                                border.width: 1
                                border.color: Theme.text
                            }

                            Rectangle {
                                anchors.fill: parent
                                visible: modelData.hasSize
                                color: Qt.rgba(placementItem.boxColor.r,
                                               placementItem.boxColor.g,
                                               placementItem.boxColor.b,
                                               modelData.offCanvas ? 0.08 : 0.18)
                                border.width: modelData.dirty ? 2 : 1
                                border.color: modelData.offCanvas
                                              ? Theme.warn
                                              : (modelData.dirty ? Theme.accent2
                                                                 : placementItem.boxColor)
                                radius: 2
                            }

                            Text {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.margins: Theme.space1
                                width: Math.max(0, parent.width - 4)
                                text: modelData.name + (modelData.offCanvas ? " · off canvas" : "")
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                                visible: parent.height > 12
                            }

                            HoverHandler {
                                cursorShape: modelData.hasSize ? Qt.SizeAllCursor
                                                               : Qt.ArrowCursor
                            }

                            DragHandler {
                                id: mover
                                target: null
                                enabled: modelData.hasSize
                                onActiveChanged: {
                                    if (active)
                                        return
                                    const nextX = modelData.x + mover.translation.x / root.fitScale
                                    const nextY = modelData.y + mover.translation.y / root.fitScale
                                    placementItem.dragX = 0
                                    placementItem.dragY = 0
                                    if (Math.abs(mover.translation.x) > 1
                                        || Math.abs(mover.translation.y) > 1) {
                                        verticalBridge.setPlacementPosition(modelData.itemId,
                                                                            nextX, nextY)
                                    }
                                }
                                onTranslationChanged: {
                                    if (!active)
                                        return
                                    placementItem.dragX = translation.x
                                    placementItem.dragY = translation.y
                                }
                            }
                        }
                    }
                }
                } // previewArea
            }

            // ---------------------------------------------------------- controls
            Rectangle {
                Layout.preferredWidth: 340
                Layout.fillHeight: true
                radius: Theme.radiusSm
                color: Theme.panel
                border.width: 1
                border.color: Theme.border

                ColumnLayout {
                    anchors.fill: parent
                    anchors.margins: Theme.space3
                    spacing: Theme.space3

                    SectionLabel { text: "CANVAS" }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousCombo {
                            id: presetBox
                            Layout.fillWidth: true
                            compact: true
                            model: verticalBridge.canvasPresets
                            textRole: "label"
                            currentIndex: root.presetIndex()
                            enabled: verticalBridge.available
                            onActivated: function (index) {
                                const preset = verticalBridge.canvasPresets[index]
                                if (preset)
                                    verticalBridge.setPreset(preset.id)
                            }

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: "Canvas size from ferrous_vertical_presets_json()"
                        }

                        FerrousCombo {
                            id: modeBox
                            Layout.preferredWidth: 96
                            compact: true
                            model: ["fit", "fill", "stretch", "centre"]
                            enabled: verticalBridge.available
                            Component.onCompleted: root.syncModeBox()
                            onActivated: function (index) {
                                verticalBridge.setMode(model[index])
                                root.syncModeBox()
                            }

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: "Mapping used for sources without a placement yet"
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Text {
                            text: verticalBridge.canvasWidth + "×" + verticalBridge.canvasHeight
                                  + " · " + verticalBridge.aspectText
                                  + " · main " + verticalBridge.mainWidth + "×"
                                  + verticalBridge.mainHeight
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        Item { Layout.fillWidth: true }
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

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: verticalBridge.safeAreaNote
                        }

                        Item { Layout.fillWidth: true }
                    }

                    Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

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

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: "ferrous_vertical_defaults_json for the current mode"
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

                                    Layout.fillWidth: true
                                    implicitHeight: sourceColumn.implicitHeight + 10
                                    radius: Theme.radiusSm
                                    color: Theme.panelFill
                                    border.width: 1
                                    border.color: modelData.dirty ? Theme.accent2 : Theme.border

                                    ColumnLayout {
                                        id: sourceColumn
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.leftMargin: 6
                                        anchors.rightMargin: 6
                                        spacing: Theme.space2

                                        RowLayout {
                                            Layout.fillWidth: true
                                            spacing: Theme.space2

                                            Text {
                                                Layout.fillWidth: true
                                                text: modelData.name
                                                color: Theme.text
                                                font.family: Theme.uiFont
                                                font.pixelSize: Theme.fontMeta
                                                font.bold: true
                                                elide: Text.ElideRight
                                            }

                                            MiniChip {
                                                label: modelData.role
                                                highlight: modelData.hasSize ? Theme.border
                                                                             : Theme.warn
                                            }

                                            FerrousButton {
                                                text: modelData.visible ? "Visible" : "Hidden"
                                                compact: true
                                                checkable: true
                                                checked: modelData.visible
                                                onClicked: verticalBridge.setPlacementVisible(
                                                               modelData.itemId, checked)
                                            }

                                            FerrousButton {
                                                text: "Default"
                                                compact: true
                                                enabled: verticalBridge.available
                                                onClicked: verticalBridge.resetPlacement(
                                                               modelData.itemId)

                                                ToolTip.visible: hovered && !verifyMode
                                                ToolTip.text: "Reset this source to the mode's default"
                                            }
                                        }

                                        RowLayout {
                                            Layout.fillWidth: true
                                            spacing: Theme.space2

                                            FieldLabel { text: "x" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 58
                                                implicitHeight: 22
                                                from: -16384
                                                to: 16384
                                                step: 1
                                                decimals: 1
                                                value: modelData.x
                                                commitOnRelease: true
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementPosition(
                                                                modelData.itemId, v, modelData.y)
                                                }
                                            }

                                            FieldLabel { text: "y" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 58
                                                implicitHeight: 22
                                                from: -16384
                                                to: 16384
                                                step: 1
                                                decimals: 1
                                                value: modelData.y
                                                commitOnRelease: true
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementPosition(
                                                                modelData.itemId, modelData.x, v)
                                                }
                                            }

                                            FieldLabel { text: "scale" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 58
                                                implicitHeight: 22
                                                from: 0.01
                                                to: 16
                                                step: 0.01
                                                decimals: 2
                                                value: modelData.scaleX
                                                commitOnRelease: true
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
                                                implicitHeight: 22
                                                from: -180
                                                to: 180
                                                step: 1
                                                decimals: 1
                                                unit: "°"
                                                value: modelData.rotation
                                                commitOnRelease: true
                                                onCommitted: function (v) {
                                                    verticalBridge.setPlacementRotation(
                                                                modelData.itemId, v)
                                                }
                                            }

                                            FieldLabel { text: "crop l/t/r/b" }
                                            SettingsDragSpin {
                                                Layout.fillWidth: true
                                                Layout.preferredWidth: 42
                                                implicitHeight: 22
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropLeft
                                                commitOnRelease: true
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
                                                implicitHeight: 22
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropTop
                                                commitOnRelease: true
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
                                                implicitHeight: 22
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropRight
                                                commitOnRelease: true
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
                                                implicitHeight: 22
                                                from: 0
                                                to: 16384
                                                step: 1
                                                value: modelData.cropBottom
                                                commitOnRelease: true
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
                                                parts.push("box " + Math.round(modelData.width)
                                                           + "×" + Math.round(modelData.height)
                                                           + " px")
                                                if (modelData.hasSize)
                                                    parts.push("source " + modelData.sourceWidth
                                                               + "×" + modelData.sourceHeight)
                                                else
                                                    parts.push("size unknown")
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
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: Math.min(92, resultsColumn.implicitHeight + 10)
            visible: verticalBridge.errorCount + verticalBridge.warningCount > 0
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: verticalBridge.errorCount > 0 ? Theme.rec : Theme.warn
            clip: true

            ScrollView {
                anchors.fill: parent
                anchors.margins: 5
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
                            color: Theme.rec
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
                            color: Theme.warn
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
                color: verticalBridge.errorCount > 0 ? Theme.rec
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

                ToolTip.visible: hovered && !verifyMode
                ToolTip.text: "Discard local edits and plan again from the scene"
            }

            FerrousButton {
                text: verticalBridge.dirty ? "Apply" : "Applied"
                compact: true
                accent: verticalBridge.canApply
                enabled: verticalBridge.canApply
                onClicked: verticalBridge.apply()

                ToolTip.visible: hovered && !verifyMode
                ToolTip.text: "Write the placements into the scene (one collection update)"
            }
        }
    }
}
