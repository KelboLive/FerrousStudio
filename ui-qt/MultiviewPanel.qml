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
// projector window is opened. See docs/PIPELINE-REBUILD-BRIEF.md P1-6 and
// docs/mockups/ui-data-docks.html §3.
//
// The preview keeps a 16:9 canvas at every dock size (the grid is a projection
// of the output canvas, not of the panel's shape). A wide dock puts the tile
// list beside the grid; the default 300 px tab stacks them, because 568 + 286
// px of mockup columns do not fit a tab.
Rectangle {
    id: root

    readonly property int tileCount: multiviewBridge.tileCount
    readonly property int projectorCount: multiviewBridge.projectorCount

    // The program scene is the only "on air" tile the shell knows: the engine
    // exposes no preview scene, so a tile is badged PGM only when it is the
    // active scene. PVW is not invented for a scene the engine does not hold.
    readonly property string programScene: engineBridge.activeSceneName

    readonly property bool wide: width >= 760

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
    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.glassy ? Theme.panel : Theme.panelFill
    radius: 0
    border.width: 0

    component SectionLabel: Text {
        Layout.fillWidth: true
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1.0
    }

    component FieldLabel: Text {
        Layout.fillWidth: true
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 0.4
        elide: Text.ElideRight
    }

    component Rule: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.dividerWidth
        color: Theme.lineSoft
    }

    component StatusChip: Rectangle {
        id: chip
        property string text: ""
        property color tone: Theme.faint

        implicitWidth: chipText.implicitWidth + Theme.space3
        implicitHeight: Theme.scaled(16)
        radius: Theme.pill(height)
        color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.11)
        border.width: 1
        border.color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.38)

        Text {
            id: chipText
            anchors.centerIn: parent
            text: chip.text
            color: chip.tone
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
        }
    }

    component SpinField: ColumnLayout {
        property string label: ""
        property real from: 0
        property real to: 100
        property real step: 1
        property string unit: ""
        property real value: 0
        property bool spinEnabled: true
        signal committed(real value)

        Layout.fillWidth: true
        Layout.preferredWidth: 64
        Layout.minimumWidth: 0
        spacing: 0

        FieldLabel { text: parent.label }

        SettingsDragSpin {
            Layout.fillWidth: true
            Layout.preferredWidth: 0
            Layout.minimumWidth: 0
            implicitHeight: Theme.controlSm
            from: parent.from
            to: parent.to
            step: parent.step
            unit: parent.unit
            value: parent.value
            enabled: parent.spinEnabled
            onCommitted: function (v) { parent.committed(v) }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space2

        // --------------------------------------------------------------- header
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            SectionLabel {
                text: qsTr("MULTIVIEW")
                Layout.fillWidth: true
            }

            StatusChip {
                text: qsTr("preview only")
                tone: Theme.warn
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            StatusChip {
                text: !multiviewBridge.available
                      ? qsTr("FFI unavailable")
                      : multiviewBridge.valid ? qsTr("config valid") : qsTr("config invalid")
                tone: multiviewBridge.available && multiviewBridge.valid
                      ? Theme.ok : Theme.warn
            }

            Item { Layout.fillWidth: true }

            Text {
                text: root.tileCount + (root.tileCount === 1 ? qsTr(" tile") : qsTr(" tiles"))
                      + " · " + root.projectorCount
                      + (root.projectorCount === 1 ? qsTr(" projector")
                                                   : qsTr(" projectors"))
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }

        Rule {}

        // ------------------------------------------------------------- content
        GridLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            columns: root.wide ? 2 : 1
            columnSpacing: Theme.space3
            rowSpacing: Theme.space3

            // ------------------------------------------------------ canvas preview
            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: root.wide
                Layout.preferredHeight: root.wide
                                       ? -1
                                       : Math.round((root.width - Theme.space4 * 2) * 9 / 16)
                Layout.minimumHeight: 150
                radius: Theme.radiusSm
                color: multiviewBridge.valid ? multiviewBridge.background : Theme.bg
                border.width: 1
                border.color: Theme.border
                clip: true

                // A 16:9 canvas centred in the card. The geometry is computed
                // for this item's size, so the preview and the future renderer
                // both see the output's aspect, not the dock's.
                Item {
                    id: previewCanvas
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.max(64, Math.min(parent.width - Theme.space2 * 2,
                                                 (parent.height - Theme.space2 * 2) * 16 / 9))
                    height: Math.max(36, width * 9 / 16)

                    onWidthChanged: root.syncCanvas()
                    onHeightChanged: root.syncCanvas()
                    Component.onCompleted: root.syncCanvas()

                    Text {
                        anchors.centerIn: parent
                        width: Math.min(parent.width - 20, 360)
                        visible: multiviewBridge.tiles.length === 0
                        text: multiviewBridge.available
                              ? qsTr("No tiles yet. Add one in the tile list; the grid is "
                                     + "computed by ferrous_multiview_geometry_json().")
                              : qsTr("Multiview bridge unavailable:\n") + multiviewBridge.detail
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                        horizontalAlignment: Text.AlignHCenter
                    }

                    // Canvas safe-area guide (`safe_area.rect` from the geometry).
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
                            color: Qt.rgba(Theme.surface.r, Theme.surface.g,
                                           Theme.surface.b, 0.35)
                            border.width: 1
                            border.color: Theme.lineSoft

                            Text {
                                anchors.centerIn: parent
                                text: qsTr("empty ") + (modelData.index + 1)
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

                            readonly property bool program: modelData.scene !== ""
                                                           && modelData.scene === root.programScene
                                                           && !modelData.muted

                            x: modelData.x
                            y: modelData.y
                            width: modelData.width
                            height: modelData.height
                            color: Theme.shade(Theme.surface,
                                               modelData.index % 2 === 0 ? 1.0 : 0.84)
                            border.width: tileCell.program ? 2 : 1
                            border.color: tileCell.program
                                          ? Qt.rgba(Theme.live.r, Theme.live.g,
                                                    Theme.live.b, 0.85)
                                          : (modelData.muted ? Theme.lineSoft : Theme.border)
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
                                    spacing: 0

                                    Text {
                                        text: modelData.scene
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontTable
                                        font.weight: Font.DemiBold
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
                                border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                      Theme.warn.b, 0.35)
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
                                    anchors.leftMargin: Theme.space2
                                    anchors.rightMargin: Theme.space2
                                    text: modelData.labelText
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    verticalAlignment: Text.AlignVCenter
                                    elide: Text.ElideRight
                                }
                            }

                            // Badges: PGM is on air (the only red on this
                            // panel); MUTED is a state, not an alarm.
                            Rectangle {
                                visible: tileCell.program
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.margins: 3
                                implicitWidth: pgmLabel.implicitWidth + 6
                                implicitHeight: Theme.scaled(14)
                                radius: 2
                                color: Theme.live

                                Text {
                                    id: pgmLabel
                                    anchors.centerIn: parent
                                    text: qsTr("PGM")
                                    color: Theme.inkOn(Theme.live)
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.weight: Font.Bold
                                    font.letterSpacing: 0.5
                                }
                            }

                            Rectangle {
                                visible: modelData.muted
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.margins: 3
                                implicitWidth: mutedLabel.implicitWidth + 6
                                implicitHeight: Theme.scaled(14)
                                radius: 2
                                color: Qt.rgba(Theme.bg.r, Theme.bg.g, Theme.bg.b, 0.72)
                                border.width: 1
                                border.color: Theme.lineSoft

                                Text {
                                    id: mutedLabel
                                    anchors.centerIn: parent
                                    text: qsTr("MUTED")
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }
                            }

                            Text {
                                x: 4
                                anchors.bottom: parent.bottom
                                anchors.bottomMargin: 2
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

                Layout.fillWidth: !root.wide
                Layout.fillHeight: true
                Layout.preferredWidth: root.wide ? 320 : 0
                Layout.minimumWidth: 0
                Layout.preferredHeight: root.wide
                                        ? -1
                                        : Math.round((root.width - Theme.space4 * 2) * 0.62)
                clip: true
                contentWidth: availableWidth
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                ScrollBar.vertical.policy: ScrollBar.AsNeeded

                ColumnLayout {
                    width: controlsScroll.availableWidth
                    spacing: Theme.space3

                    // ------------------------------------------------------ grid
                    SectionLabel { text: qsTr("GRID") }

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
                            text: qsTr("Auto grid")
                            compact: true
                            checkable: true
                            checked: multiviewBridge.autoGrid
                            onClicked: multiviewBridge.setAutoGrid(checked)
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            text: qsTr("safe areas ") + (multiviewBridge.safeArea
                                                          ? qsTr("on") : qsTr("off"))
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    GridLayout {
                        Layout.fillWidth: true
                        columns: 2
                        columnSpacing: Theme.space3
                        rowSpacing: Theme.space2

                        SpinField {
                            label: qsTr("COLUMNS")
                            from: 0
                            to: 6
                            step: 1
                            value: multiviewBridge.columns
                            spinEnabled: !multiviewBridge.autoGrid
                            onCommitted: function (v) { multiviewBridge.setColumns(v) }
                        }

                        SpinField {
                            label: qsTr("ROWS")
                            from: 0
                            to: 6
                            step: 1
                            value: multiviewBridge.rows
                            spinEnabled: !multiviewBridge.autoGrid
                            onCommitted: function (v) { multiviewBridge.setRows(v) }
                        }

                        SpinField {
                            label: qsTr("GAP")
                            from: 0
                            to: 64
                            step: 1
                            unit: "px"
                            value: multiviewBridge.gapPx
                            onCommitted: function (v) { multiviewBridge.setGapPx(v) }
                        }

                        SpinField {
                            label: qsTr("MARGIN")
                            from: 0
                            to: 256
                            step: 1
                            unit: "px"
                            value: multiviewBridge.marginPx
                            onCommitted: function (v) { multiviewBridge.setMarginPx(v) }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: multiviewBridge.autoGrid
                        text: qsTr("Auto grid derives columns and rows from the tile count; "
                                   + "the two fields are disabled while it is on.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Rule {}

                    // ---------------------------------------------------- labels
                    SectionLabel { text: qsTr("LABELS & SAFE AREA") }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousButton {
                            id: labelsBox
                            text: qsTr("Labels")
                            compact: true
                            checkable: true
                            checked: multiviewBridge.labelsEnabled
                            onClicked: multiviewBridge.setLabelsEnabled(checked)
                        }

                        Item { Layout.fillWidth: true }

                        FieldLabel {
                            Layout.fillWidth: false
                            text: qsTr("MAX")
                        }

                        SettingsDragSpin {
                            Layout.preferredWidth: 62
                            implicitHeight: Theme.controlSm
                            from: 1
                            to: 128
                            step: 1
                            value: multiviewBridge.maxChars
                            enabled: multiviewBridge.labelsEnabled
                            onCommitted: function (v) { multiviewBridge.setMaxChars(v) }
                        }
                    }

                    FerrousCombo {
                        id: labelPositionBox
                        Layout.fillWidth: true
                        compact: true
                        model: ["top-left", "top-right", "bottom-left", "bottom-right"]
                        currentIndex: Math.max(0, model.indexOf(multiviewBridge.labelPosition))
                        enabled: multiviewBridge.labelsEnabled
                        onActivated: multiviewBridge.setLabelPosition(currentText)

                        ToolTip.visible: hovered && !verifyMode
                        ToolTip.text: qsTr("Label corner inside each tile (or its safe rect)")
                    }

                    FerrousButton {
                        id: safeAreaBox
                        text: qsTr("Title-safe guides")
                        compact: true
                        checkable: true
                        checked: multiviewBridge.safeArea
                        onClicked: multiviewBridge.setSafeArea(checked)

                        ToolTip.visible: hovered && !verifyMode
                        ToolTip.text: qsTr("Draw the geometry's 5 % safe area and per-tile "
                                           + "safe rects")
                    }

                    Rule {}

                    // ----------------------------------------------------- tiles
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            Layout.fillWidth: true
                            text: qsTr("TILES")
                        }

                        Text {
                            text: multiviewBridge.tileCount + " / 36"
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        FerrousButton {
                            text: qsTr("+ Tile")
                            compact: true
                            enabled: multiviewBridge.available && multiviewBridge.tileCount < 36
                            onClicked: root.addTile()

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: qsTr("Append a tile and re-validate the config")
                        }

                        FerrousButton {
                            text: qsTr("− Last")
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
                            implicitHeight: tileColumn.implicitHeight + Theme.space3 * 2
                            radius: Theme.radiusXs
                            color: Theme.surface
                            border.width: 1
                            border.color: modelData.muted ? Theme.lineSoft : Theme.border

                            ColumnLayout {
                                id: tileColumn
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: Theme.space2
                                anchors.rightMargin: Theme.space2
                                spacing: Theme.space2

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    // The number is the contract: it matches the
                                    // index drawn in the grid.
                                    Rectangle {
                                        Layout.preferredWidth: Theme.scaled(16)
                                        Layout.preferredHeight: Theme.scaled(16)
                                        radius: Theme.radiusXs
                                        color: Theme.panel
                                        border.width: 1
                                        border.color: Theme.lineSoft

                                        Text {
                                            anchors.centerIn: parent
                                            text: (modelData.index + 1)
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    FerrousCombo {
                                        id: tileSceneBox
                                        Layout.fillWidth: true
                                        compact: true
                                        editable: true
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
                                        ToolTip.text: qsTr("Scene shown in this tile (type a "
                                                           + "name or pick one from the "
                                                           + "collection)")
                                    }

                                    FerrousCombo {
                                        id: tileFitBox
                                        compact: true
                                        implicitWidth: 88
                                        model: ["contain", "cover", "stretch"]
                                        currentIndex: Math.max(0, model.indexOf(modelData.fit))
                                        onActivated: multiviewBridge.setTileFit(
                                                         modelData.index, currentText)
                                    }

                                    FerrousButton {
                                        text: modelData.muted ? qsTr("Muted") : qsTr("Mute")
                                        compact: true
                                        selected: modelData.muted
                                        onClicked: multiviewBridge.setTileMuted(
                                                       modelData.index, !modelData.muted)

                                        ToolTip.visible: hovered && !verifyMode
                                        ToolTip.text: qsTr("Pass the mute flag through to the "
                                                           + "audio side")
                                    }

                                    FerrousButton {
                                        iconName: "close"
                                        iconOnly: true
                                        compact: true
                                        implicitWidth: Theme.controlSm
                                        implicitHeight: Theme.controlSm
                                        Accessible.name: qsTr("Remove tile %1")
                                                        .arg(modelData.index + 1)
                                        onClicked: multiviewBridge.removeTileAt(
                                                       modelData.index)
                                    }
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    FieldLabel {
                                        Layout.fillWidth: false
                                        text: qsTr("LABEL")
                                    }

                                    FerrousField {
                                        id: tileLabelField
                                        Layout.fillWidth: true
                                        compact: true
                                        text: modelData.labelOverride
                                        placeholderText: qsTr("scene name")
                                        onEditingFinished: multiviewBridge.setTileLabelOverride(
                                                                modelData.index, text)
                                    }
                                }
                            }
                        }
                    }

                    Rule {}

                    // ------------------------------------------------- projectors
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            Layout.fillWidth: true
                            text: qsTr("PROJECTORS")
                        }

                        FerrousButton {
                            text: qsTr("+ Projector")
                            compact: true
                            enabled: multiviewBridge.available && multiviewBridge.projectorCount < 16
                            onClicked: multiviewBridge.addProjector()
                        }
                    }

                    // The mockup's honesty banner: the renderer is absent, so
                    // nothing here opens a window or draws a scene texture.
                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: bannerText.implicitHeight + Theme.space3 * 2
                        radius: Theme.radiusXs
                        color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.08)
                        border.width: 1
                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.34)

                        RowLayout {
                            anchors.fill: parent
                            anchors.margins: Theme.space3
                            spacing: Theme.space2

                            Icon {
                                name: "warning"   // sheet: triangle + exclamation
                                size: Theme.iconSm
                                color: Theme.warn
                                tinted: true
                                Layout.alignment: Qt.AlignTop
                            }

                            Text {
                                id: bannerText
                                Layout.fillWidth: true
                                text: qsTr("The projector renderer is not in this build. "
                                           + "Geometry and displays save; Open is disabled "
                                           + "until it is.")
                                color: Theme.warn
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: Theme.fontMeta
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: multiviewBridge.projectorCount === 0
                        text: qsTr("No projector targets. A projector is a window (or full "
                                   + "screen) that shows one target. Configuration only for "
                                   + "now.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Repeater {
                        model: multiviewBridge.projectors

                        Rectangle {
                            id: projectorCard

                            Layout.fillWidth: true
                            implicitHeight: projectorColumn.implicitHeight + Theme.space3 * 2
                            radius: Theme.radiusXs
                            color: Theme.surface
                            border.width: 1
                            border.color: Theme.lineSoft

                            ColumnLayout {
                                id: projectorColumn
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: Theme.space2
                                anchors.rightMargin: Theme.space2
                                spacing: Theme.space2

                                // Card head: display glyph, target, window text.
                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    Rectangle {
                                        Layout.preferredWidth: Theme.scaled(44)
                                        Layout.preferredHeight: Theme.scaled(28)
                                        radius: Theme.radiusXs
                                        color: Theme.bg
                                        border.width: 1
                                        border.color: Theme.fieldEdge

                                        Text {
                                            anchors.centerIn: parent
                                            text: modelData.fullscreen ? qsTr("FULL")
                                                                       : qsTr("WIN")
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 0

                                        Text {
                                            Layout.fillWidth: true
                                            text: modelData.id !== "" ? modelData.id
                                                                      : qsTr("Projector %1")
                                                                        .arg(modelData.index + 1)
                                            color: Theme.text
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            font.weight: Font.DemiBold
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            text: modelData.targetLabel + " · "
                                                  + modelData.windowText
                                                  + (modelData.scene !== ""
                                                     && modelData.target === "scene"
                                                     ? " · " + modelData.scene : "")
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            elide: Text.ElideRight
                                        }
                                    }

                                    FerrousButton {
                                        iconName: "close"
                                        iconOnly: true
                                        compact: true
                                        implicitWidth: Theme.controlSm
                                        implicitHeight: Theme.controlSm
                                        Accessible.name: qsTr("Remove projector %1")
                                                        .arg(modelData.index + 1)
                                        onClicked: multiviewBridge.removeProjector(
                                                       modelData.index)
                                    }
                                }

                                Rule {}

                                FerrousCombo {
                                    id: targetBox
                                    Layout.fillWidth: true
                                    compact: true
                                    model: ["scene", "program", "multiview"]
                                    currentIndex: Math.max(0,
                                                           model.indexOf(modelData.target))
                                    onActivated: multiviewBridge.setProjectorTarget(
                                                     modelData.index, currentText)
                                }

                                FerrousCombo {
                                    Layout.fillWidth: true
                                    compact: true
                                    visible: modelData.target === "scene"
                                    editable: true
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

                                FerrousField {
                                    id: projectorIdField
                                    Layout.fillWidth: true
                                    compact: true
                                    placeholderText: qsTr("projector id")
                                    text: modelData.id
                                    onEditingFinished: multiviewBridge.setProjectorId(
                                                            modelData.index, text)
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    FieldLabel {
                                        Layout.fillWidth: false
                                        text: qsTr("DISPLAY")
                                    }

                                    FerrousField {
                                        id: displayField
                                        Layout.fillWidth: true
                                        compact: true
                                        text: modelData.display
                                        placeholderText: qsTr("default display")
                                        onEditingFinished: multiviewBridge.setProjectorDisplay(
                                                                modelData.index, text)
                                    }

                                    FerrousButton {
                                        text: modelData.fullscreen ? qsTr("Fullscreen")
                                                                   : qsTr("Window")
                                        compact: true
                                        selected: modelData.fullscreen
                                        Layout.minimumWidth: 74
                                        onClicked: multiviewBridge.setProjectorFullscreen(
                                                       modelData.index, !modelData.fullscreen)

                                        ToolTip.visible: hovered && !verifyMode
                                        ToolTip.text: modelData.fullscreen
                                                      ? qsTr("Use the whole display and ignore "
                                                             + "the window rect")
                                                      : qsTr("Place the projector at the window "
                                                             + "rect")
                                    }
                                }

                                GridLayout {
                                    Layout.fillWidth: true
                                    visible: !modelData.fullscreen && modelData.hasWindow
                                    columns: root.wide ? 4 : 2
                                    columnSpacing: Theme.space2

                                    SpinField {
                                        label: "x"
                                        from: -32768
                                        to: 32768
                                        step: 1
                                        value: modelData.x
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorX(modelData.index, v)
                                        }
                                    }

                                    SpinField {
                                        label: "y"
                                        from: -32768
                                        to: 32768
                                        step: 1
                                        value: modelData.y
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorY(modelData.index, v)
                                        }
                                    }

                                    SpinField {
                                        label: "w"
                                        from: 160
                                        to: 16384
                                        step: 1
                                        value: modelData.width
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorWidth(modelData.index, v)
                                        }
                                    }

                                    SpinField {
                                        label: "h"
                                        from: 90
                                        to: 16384
                                        step: 1
                                        value: modelData.height
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorHeight(modelData.index, v)
                                        }
                                    }
                                }
                            }
                        }
                    }

                    Rule {}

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
                            text: qsTr("rejected · ")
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
                            text: qsTr("Defaults")
                            compact: true
                            enabled: multiviewBridge.available
                            onClicked: multiviewBridge.reloadDefaults()

                            ToolTip.visible: hovered && !verifyMode
                            ToolTip.text: qsTr("Reload ferrous_multiview_config_json()")
                        }

                        Item { Layout.fillWidth: true }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: multiviewBridge.lastError === ""
                        text: multiviewBridge.status
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                        maximumLineCount: 4
                        elide: Text.ElideRight
                    }

                    // The bridge's own failure text, when there is one.
                    FerrousBanner {
                        Layout.fillWidth: true
                        active: multiviewBridge.lastError !== ""
                        tone: "warn"
                        title: multiviewBridge.lastError
                    }
                }
            }
        }
    }
}
