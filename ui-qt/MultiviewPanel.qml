import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Multiview / projector panel (`multiview` dock).
//
// The canvas preview is drawn **only** from `multiviewBridge.tiles`, which is a
// projection of `ferrous.multiview.geometry/1`. No cell, gap, margin or tile
// size is recomputed here: the same config JSON and geometry JSON are what the
// future P1-6 auxiliary renderer will consume, so the preview cannot disagree
// with the output.
//
// This panel edits and previews configuration only. The P1-6 renderer that
// draws real scene textures into these rectangles does not exist yet, and no
// projector window is opened. See docs/PIPELINE-REBUILD-BRIEF.md P1-6.
Rectangle {
    id: root

    readonly property int tileCount: multiviewBridge.tileCount
    readonly property int projectorCount: multiviewBridge.projectorCount

    function sceneNames() {
        const names = []
        const scenes = engineBridge.scenes
        for (let i = 0; i < scenes.length; ++i)
            names.push(scenes[i].name)
        return names
    }

    function sceneFor(index) {
        const scenes = engineBridge.scenes
        if (scenes.length > 0)
            return scenes[index % scenes.length].name
        return "Scene " + (index + 1)
    }

    function addTile() {
        multiviewBridge.addTile(root.sceneFor(multiviewBridge.tileCount))
    }

    function gridText() {
        const grid = multiviewBridge.grid
        if (!grid || grid.columns === undefined)
            return "geometry unavailable"
        return grid.columns + " × " + grid.rows
               + " · tile " + grid.tileWidth + "×" + grid.tileHeight + " px"
               + " · gap " + grid.gap + " · margin " + grid.margin
               + (grid.auto ? " · auto" : " · manual")
    }

    function syncCanvas() {
        const w = Math.round(previewCanvas.width)
        const h = Math.round(previewCanvas.height)
        if (w >= 64 && h >= 36)
            multiviewBridge.setCanvasSize(w, h)
    }

    // A floating KDDW window has no shared glass backdrop, so the Studio Glass
    // palette needs the solid panel colour here; a translucent film over the
    // bright preview behind the float would wash out the controls. Graphite and
    // Broadcast resolve panelFill to the same opaque panel colour.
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

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        // --------------------------------------------------------------- header
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                text: "MULTIVIEW"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            MiniChip {
                label: multiviewBridge.available ? "FFI ready" : "FFI unavailable"
                highlight: multiviewBridge.available ? Theme.border : Theme.warn
            }

            MiniChip {
                label: multiviewBridge.valid ? "config valid"
                                           : (multiviewBridge.available ? "config invalid"
                                                                        : "read-only")
                highlight: multiviewBridge.valid ? Theme.ok : Theme.warn
            }

            MiniChip {
                label: "CONFIG PREVIEW"
                highlight: Theme.warn
            }

            Item { Layout.fillWidth: true }

            Text {
                text: multiviewBridge.tileCount + " tile(s) · "
                      + multiviewBridge.projectorCount + " projector(s)"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }
        }

        Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

        // --------------------------------------------------------------- notice
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: noticeText.implicitHeight + 10
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: Theme.warn

            Text {
                id: noticeText
                anchors.fill: parent
                anchors.margins: 5
                text: "Configuration editor only. The P1-6 auxiliary renderer is not built yet, "
                      + "so this panel previews the geometry JSON and never opens a projector "
                      + "window or draws a live scene texture."
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }
        }

        // ------------------------------------------------------------- content
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: Theme.space3

            // ------------------------------------------------------ canvas preview
            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.minimumWidth: 220
                Layout.minimumHeight: 180
                radius: Theme.radiusSm
                color: multiviewBridge.valid ? multiviewBridge.background : Theme.bg
                border.width: 1
                border.color: Theme.border
                clip: true

                Item {
                    id: previewCanvas
                    anchors.fill: parent
                    anchors.margins: 2

                    onWidthChanged: root.syncCanvas()
                    onHeightChanged: root.syncCanvas()
                    Component.onCompleted: root.syncCanvas()

                    Text {
                        anchors.centerIn: parent
                        width: Math.min(parent.width - 20, 360)
                        visible: multiviewBridge.tiles.length === 0
                        text: multiviewBridge.available
                              ? "No tiles yet. Add one on the right; the grid is computed by "
                                + "ferrous_multiview_geometry_json()."
                              : "Multiview bridge unavailable:\n" + multiviewBridge.detail
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                        horizontalAlignment: Text.AlignHCenter
                    }

                    // Canvas title-safe guide (`safe_area.rect` from the geometry).
                    Rectangle {
                        visible: multiviewBridge.safeArea && multiviewBridge.safeRect.width > 0
                        x: multiviewBridge.safeRect.x || 0
                        y: multiviewBridge.safeRect.y || 0
                        width: multiviewBridge.safeRect.width || 0
                        height: multiviewBridge.safeRect.height || 0
                        color: "transparent"
                        border.width: 1
                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.55)
                    }

                    // Empty cells from the geometry (sparse tile indices).
                    Repeater {
                        model: multiviewBridge.emptyCells

                        Rectangle {
                            x: modelData.x
                            y: modelData.y
                            width: modelData.width
                            height: modelData.height
                            color: Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.35)
                            border.width: 1
                            border.color: Theme.lineSoft

                            Text {
                                anchors.centerIn: parent
                                text: "empty " + (modelData.index + 1)
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }

                    // One delegate per geometry tile. `clip: true` makes a `cover`
                    // fit overflow exactly as the renderer will clip it.
                    Repeater {
                        model: multiviewBridge.tiles

                        Rectangle {
                            id: tileCell

                            x: modelData.x
                            y: modelData.y
                            width: modelData.width
                            height: modelData.height
                            color: Theme.shade(Theme.surface,
                                               modelData.index % 2 === 0 ? 1.0 : 0.84)
                            border.width: 1
                            border.color: Theme.border
                            clip: true

                            // The painted picture rect (`dest_rect`). For cover it is the
                            // clipped tile; for contain it is letterboxed inside it.
                            Rectangle {
                                x: modelData.destX - modelData.x
                                y: modelData.destY - modelData.y
                                width: modelData.destWidth
                                height: modelData.destHeight
                                color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.10)
                                border.width: 1
                                border.color: Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                      Theme.accent.b, 0.40)

                                Column {
                                    anchors.centerIn: parent
                                    spacing: Theme.space1

                                    Text {
                                        text: modelData.scene
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontTable
                                        font.bold: true
                                        elide: Text.ElideRight
                                        width: Math.max(20, tileCell.width - 16)
                                        horizontalAlignment: Text.AlignHCenter
                                    }

                                    Text {
                                        text: modelData.fit + " · P1-6 renders here"
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                        width: Math.max(20, tileCell.width - 16)
                                        horizontalAlignment: Text.AlignHCenter
                                    }
                                }
                            }

                            // Tile safe guide (`safe_rect`, 5 % inset).
                            Rectangle {
                                visible: multiviewBridge.safeArea
                                x: modelData.safeX - modelData.x
                                y: modelData.safeY - modelData.y
                                width: modelData.safeWidth
                                height: modelData.safeHeight
                                color: "transparent"
                                border.width: 1
                                border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.35)
                            }

                            // Label box (`label_rect` + `label_text`) exactly where the
                            // geometry puts it, inside the safe rect when enabled.
                            Rectangle {
                                visible: modelData.hasLabel
                                x: modelData.labelX - modelData.x
                                y: modelData.labelY - modelData.y
                                width: modelData.labelWidth
                                height: modelData.labelHeight
                                radius: 2
                                color: Qt.rgba(0, 0, 0, 0.55)

                                Text {
                                    anchors.fill: parent
                                    anchors.leftMargin: 4
                                    anchors.rightMargin: 4
                                    text: modelData.labelText
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    verticalAlignment: Text.AlignVCenter
                                    elide: Text.ElideRight
                                }
                            }

                            Text {
                                x: 4
                                y: 3
                                text: (modelData.index + 1)
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }
                }
            }

            // ----------------------------------------------------------- controls
            ScrollView {
                id: controlsScroll

                Layout.preferredWidth: Math.min(340, Math.max(260, root.width * 0.40))
                Layout.fillHeight: true
                clip: true
                contentWidth: availableWidth
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                ScrollBar.vertical.policy: ScrollBar.AsNeeded

                ColumnLayout {
                    width: controlsScroll.availableWidth
                    spacing: Theme.space2

                    // ------------------------------------------------------ grid
                    SectionLabel { text: "GRID" }

                    Text {
                        Layout.fillWidth: true
                        text: root.gridText()
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousButton {
                            id: autoGridBox
                            text: "Auto grid"
                            compact: true
                            checkable: true
                            checked: multiviewBridge.autoGrid
                            onClicked: multiviewBridge.setAutoGrid(checked)
                        }

                        Item { Layout.fillWidth: true }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2
                        visible: !multiviewBridge.autoGrid

                        Text {
                            text: "Columns"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }

                        SettingsDragSpin {
                            Layout.preferredWidth: 64
                            implicitHeight: 22
                            from: 0
                            to: 6
                            step: 1
                            value: multiviewBridge.columns
                            onCommitted: function (v) { multiviewBridge.setColumns(v) }
                        }

                        Text {
                            text: "Rows"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }

                        SettingsDragSpin {
                            Layout.preferredWidth: 64
                            implicitHeight: 22
                            from: 0
                            to: 6
                            step: 1
                            value: multiviewBridge.rows
                            onCommitted: function (v) { multiviewBridge.setRows(v) }
                        }

                        Item { Layout.fillWidth: true }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Text {
                            text: "Gap"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }

                        SettingsDragSpin {
                            Layout.preferredWidth: 70
                            implicitHeight: 22
                            from: 0
                            to: 64
                            step: 1
                            unit: "px"
                            value: multiviewBridge.gapPx
                            onCommitted: function (v) { multiviewBridge.setGapPx(v) }
                        }

                        Text {
                            text: "Margin"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }

                        SettingsDragSpin {
                            Layout.preferredWidth: 70
                            implicitHeight: 22
                            from: 0
                            to: 256
                            step: 1
                            unit: "px"
                            value: multiviewBridge.marginPx
                            onCommitted: function (v) { multiviewBridge.setMarginPx(v) }
                        }

                        Item { Layout.fillWidth: true }
                    }

                    Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

                    // ---------------------------------------------------- labels
                    SectionLabel { text: "LABELS & SAFE AREA" }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousButton {
                            id: labelsBox
                            text: "Labels"
                            compact: true
                            checkable: true
                            checked: multiviewBridge.labelsEnabled
                            onClicked: multiviewBridge.setLabelsEnabled(checked)
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            text: "Max"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }

                        SettingsDragSpin {
                            Layout.preferredWidth: 62
                            implicitHeight: 22
                            from: 1
                            to: 128
                            step: 1
                            value: multiviewBridge.maxChars
                            enabled: multiviewBridge.labelsEnabled
                            onCommitted: function (v) { multiviewBridge.setMaxChars(v) }
                        }
                    }

                    ComboBox {
                        id: labelPositionBox
                        Layout.fillWidth: true
                        implicitHeight: 24
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        model: ["top-left", "top-right", "bottom-left", "bottom-right"]
                        currentIndex: Math.max(0, model.indexOf(multiviewBridge.labelPosition))
                        enabled: multiviewBridge.labelsEnabled
                        onActivated: multiviewBridge.setLabelPosition(currentText)

                        ToolTip.visible: hovered && !verifyMode
                        ToolTip.text: "Label corner inside each tile (or its safe rect)"
                    }

                    FerrousButton {
                        id: safeAreaBox
                        text: "Title-safe guides"
                        compact: true
                        checkable: true
                        checked: multiviewBridge.safeArea
                        onClicked: multiviewBridge.setSafeArea(checked)

                        ToolTip.visible: hovered && !verifyMode
                        ToolTip.text: "Draw the geometry's 5 % safe area and per-tile safe rects"
                    }

                    Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

                    // ----------------------------------------------------- tiles
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: "TILES"
                            Layout.fillWidth: true
                        }

                        Text {
                            text: multiviewBridge.tileCount + " / 36"
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        FerrousButton {
                            text: "+ Tile"
                            compact: true
                            enabled: multiviewBridge.available && multiviewBridge.tileCount < 36
                            onClicked: root.addTile()

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: "Append a tile and re-validate the config"
                        }

                        FerrousButton {
                            text: "− Last"
                            compact: true
                            enabled: multiviewBridge.tileCount > 0
                            onClicked: multiviewBridge.removeTileAt(multiviewBridge.tileCount - 1)
                        }
                    }

                    Repeater {
                        model: multiviewBridge.tiles

                        Rectangle {
                            id: tileRow

                            Layout.fillWidth: true
                            implicitHeight: tileColumn.implicitHeight + 10
                            radius: Theme.radiusSm
                            color: Theme.panel
                            border.width: 1
                            border.color: Theme.border

                            ColumnLayout {
                                id: tileColumn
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
                                        text: "TILE " + (modelData.index + 1)
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        Layout.preferredWidth: 44
                                    }

                                    ComboBox {
                                        id: tileSceneBox
                                        Layout.fillWidth: true
                                        implicitHeight: 24
                                        editable: true
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        model: root.sceneNames()
                                        Component.onCompleted: editText = modelData.scene
                                        onActivated: multiviewBridge.setTileScene(
                                                         modelData.index, currentText)
                                        onAccepted: {
                                            if (editText !== modelData.scene)
                                                multiviewBridge.setTileScene(modelData.index,
                                                                             editText)
                                        }

                                        ToolTip.visible: hovered && !verifyMode
                                        ToolTip.text: "Scene shown in this tile (type a name or "
                                                      + "pick one from the collection)"
                                    }

                                    ComboBox {
                                        id: tileFitBox
                                        implicitWidth: 78
                                        implicitHeight: 24
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        model: ["contain", "cover", "stretch"]
                                        currentIndex: Math.max(0, model.indexOf(modelData.fit))
                                        onActivated: multiviewBridge.setTileFit(
                                                         modelData.index, currentText)
                                    }

                                    FerrousButton {
                                        text: "×"
                                        compact: true
                                        implicitWidth: 20
                                        implicitHeight: 18
                                        onClicked: multiviewBridge.removeTileAt(
                                                       modelData.index)
                                    }
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    Text {
                                        text: "Label"
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                    }

                                    TextField {
                                        id: tileLabelField
                                        Layout.fillWidth: true
                                        implicitHeight: 22
                                        text: modelData.labelOverride
                                        placeholderText: "scene name"
                                        selectByMouse: true
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        color: Theme.text
                                        leftPadding: 6
                                        rightPadding: 6
                                        topPadding: 0
                                        bottomPadding: 0
                                        background: Rectangle {
                                            color: Theme.surface
                                            radius: Theme.radiusSm
                                            border.width: 1
                                            border.color: tileLabelField.activeFocus
                                                          ? Theme.accent : Theme.border
                                        }
                                        onEditingFinished: multiviewBridge.setTileLabelOverride(
                                                                modelData.index, text)
                                    }

                                    FerrousButton {
                                        text: modelData.muted ? "Muted" : "Mute"
                                        compact: true
                                        selected: modelData.muted
                                        onClicked: multiviewBridge.setTileMuted(
                                                       modelData.index, !modelData.muted)

                                        ToolTip.visible: hovered && !verifyMode
                                        ToolTip.text: "Pass the mute flag through to the audio side"
                                    }
                                }
                            }
                        }
                    }

                    Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

                    // ------------------------------------------------- projectors
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: "PROJECTOR TARGETS"
                            Layout.fillWidth: true
                        }

                        FerrousButton {
                            text: "+ Projector"
                            compact: true
                            enabled: multiviewBridge.available && multiviewBridge.projectorCount < 16
                            onClicked: multiviewBridge.addProjector()
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: multiviewBridge.projectorCount === 0
                        text: "No projector targets. A projector is a window (or full screen) "
                              + "that shows one target. Configuration only for now."
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Repeater {
                        model: multiviewBridge.projectors

                        Rectangle {
                            id: projectorRow

                            Layout.fillWidth: true
                            implicitHeight: projectorColumn.implicitHeight + 10
                            radius: Theme.radiusSm
                            color: Theme.panel
                            border.width: 1
                            border.color: Theme.border

                            ColumnLayout {
                                id: projectorColumn
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                spacing: Theme.space2

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    TextField {
                                        id: projectorIdField
                                        Layout.preferredWidth: 92
                                        implicitHeight: 22
                                        text: modelData.id
                                        selectByMouse: true
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        color: Theme.text
                                        leftPadding: 5
                                        rightPadding: 5
                                        topPadding: 0
                                        bottomPadding: 0
                                        background: Rectangle {
                                            color: Theme.surface
                                            radius: Theme.radiusSm
                                            border.width: 1
                                            border.color: projectorIdField.activeFocus
                                                          ? Theme.accent : Theme.border
                                        }
                                        onEditingFinished: multiviewBridge.setProjectorId(
                                                                modelData.index, text)
                                    }

                                    ComboBox {
                                        id: targetBox
                                        Layout.fillWidth: true
                                        implicitHeight: 24
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        model: ["scene", "program", "multiview"]
                                        currentIndex: Math.max(0,
                                                               model.indexOf(modelData.target))
                                        onActivated: multiviewBridge.setProjectorTarget(
                                                         modelData.index, currentText)
                                    }

                                    FerrousButton {
                                        text: "×"
                                        compact: true
                                        implicitWidth: 20
                                        implicitHeight: 18
                                        onClicked: multiviewBridge.removeProjector(
                                                       modelData.index)
                                    }
                                }

                                ComboBox {
                                    Layout.fillWidth: true
                                    implicitHeight: 24
                                    visible: modelData.target === "scene"
                                    editable: true
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    model: root.sceneNames()
                                    Component.onCompleted: editText = modelData.scene
                                    onActivated: multiviewBridge.setProjectorScene(
                                                     modelData.index, currentText)
                                    onAccepted: {
                                        if (editText !== modelData.scene)
                                            multiviewBridge.setProjectorScene(modelData.index,
                                                                              editText)
                                    }
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    Text {
                                        text: "Display"
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                    }

                                    TextField {
                                        id: displayField
                                        Layout.fillWidth: true
                                        implicitHeight: 22
                                        text: modelData.display
                                        placeholderText: "default display"
                                        selectByMouse: true
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        color: Theme.text
                                        leftPadding: 5
                                        rightPadding: 5
                                        topPadding: 0
                                        bottomPadding: 0
                                        background: Rectangle {
                                            color: Theme.surface
                                            radius: Theme.radiusSm
                                            border.width: 1
                                            border.color: displayField.activeFocus
                                                          ? Theme.accent : Theme.border
                                        }
                                        onEditingFinished: multiviewBridge.setProjectorDisplay(
                                                                modelData.index, text)
                                    }

                                    FerrousButton {
                                        text: modelData.fullscreen ? "Fullscreen" : "Window"
                                        compact: true
                                        selected: modelData.fullscreen
                                        Layout.minimumWidth: 78
                                        onClicked: multiviewBridge.setProjectorFullscreen(
                                                       modelData.index, !modelData.fullscreen)

                                        ToolTip.visible: hovered && !verifyMode
                                        ToolTip.text: modelData.fullscreen
                                                      ? "Use the whole display and ignore the window rect"
                                                      : "Place the projector at the window rect"
                                    }
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2
                                    visible: !modelData.fullscreen && modelData.hasWindow

                                    Text {
                                        text: "x"
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                    SettingsDragSpin {
                                        Layout.preferredWidth: 62
                                        implicitHeight: 22
                                        from: -32768
                                        to: 32768
                                        step: 1
                                        value: modelData.x
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorX(modelData.index, v)
                                        }
                                    }

                                    Text {
                                        text: "y"
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                    SettingsDragSpin {
                                        Layout.preferredWidth: 62
                                        implicitHeight: 22
                                        from: -32768
                                        to: 32768
                                        step: 1
                                        value: modelData.y
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorY(modelData.index, v)
                                        }
                                    }

                                    Text {
                                        text: "w"
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                    SettingsDragSpin {
                                        Layout.preferredWidth: 66
                                        implicitHeight: 22
                                        from: 160
                                        to: 16384
                                        step: 1
                                        value: modelData.width
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorWidth(modelData.index, v)
                                        }
                                    }

                                    Text {
                                        text: "h"
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                    SettingsDragSpin {
                                        Layout.preferredWidth: 66
                                        implicitHeight: 22
                                        from: 90
                                        to: 16384
                                        step: 1
                                        value: modelData.height
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorHeight(modelData.index, v)
                                        }
                                    }

                                    Item { Layout.fillWidth: true }
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: modelData.targetLabel + " · " + modelData.windowText
                                          + (modelData.scene !== "" && modelData.target === "scene"
                                             ? " · " + modelData.scene : "")
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }
                            }
                        }
                    }

                    Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

                    // -------------------------------------------------- warnings
                    Repeater {
                        model: multiviewBridge.warnings

                        Text {
                            Layout.fillWidth: true
                            text: "• " + modelData.message
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }
                    }

                    // ---------------------------------------------------- errors
                    Repeater {
                        model: multiviewBridge.errors

                        Text {
                            Layout.fillWidth: true
                            text: "• " + (modelData.path !== "" ? modelData.path + " — " : "")
                                  + modelData.message
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }
                    }

                    Repeater {
                        model: multiviewBridge.lastLoadErrors

                        Text {
                            Layout.fillWidth: true
                            text: "rejected · "
                                  + (modelData.path !== "" ? modelData.path + " — " : "")
                                  + modelData.message
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousButton {
                            text: "Defaults"
                            compact: true
                            enabled: multiviewBridge.available
                            onClicked: multiviewBridge.reloadDefaults()

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: "Reload ferrous_multiview_config_json()"
                        }

                        Item { Layout.fillWidth: true }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: multiviewBridge.lastError !== "" ? multiviewBridge.lastError
                                                              : multiviewBridge.status
                        color: multiviewBridge.lastError !== "" ? Theme.warn : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                        maximumLineCount: 4
                        elide: Text.ElideRight
                    }
                }
            }
        }
    }
}
