import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Multiview / projector panel (`multiview` dock).
//
// The canvas is drawn from `multiviewBridge.tiles`, which is a projection of
// `ferrous.multiview.geometry/1`. No cell, gap, margin or tile size is recomputed
// here: the same config JSON and geometry JSON are what the auxiliary renderer
// consumes, so the preview cannot disagree with the output.
//
// The grid is **live**, and since tier (b) each tile shows its own picture
// (docs/wip/perf/MULTIVIEW-DESIGN.md §4.3). `MultiviewTextureItem` leases the engine's **tile
// sheet**: one ring at `columns * tile_w` by `rows * tile_h`, in which the engine composes the
// source named for each tile alone, at tile size, into that tile's cell. Every tile samples its own
// cell (the geometry's `dest_rect`/`uv`, remapped into the cell) — so N tiles can show N different
// sources while the programme compose is untouched: the sheet is not a canvas target and never
// joins `force_base`. When the shell or the adapter cannot serve the sheet the item falls back to
// T0 (§4.1: the shared programme ring in every tile) and the chip says so — it never labels the
// programme picture as per-scene.
//
// The geometry/schematic tiles remain the honest fallback for every state a ring cannot serve
// (FFI or engine absent, a CPU compositor, an adapter mismatch, a stalled ring): the picture is
// only hidden by the live item while `hasFrame` is true, and the chip carries the item's own state
// text. Projectors stay real: a projector card opens a ProjectorWindow (ProjectorWindow.qml) that
// draws the same ring through ProjectorOutputController. A scene or multiview projector is refused
// with the engine reason instead of faked. See docs/wip/ui-parity/PROJECTOR-OUTPUT.md.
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

    // ------------------------------------------------------------ geometry
    // The multiview mockup's tally red for an on-air tile (`.tile.pgm`
    // rgba(255,77,109,.85)) — the same fixed product red as the Live badge,
    // which is why it is not re-derived from a theme accent (Broadcast's accent
    // *is* the tally red; the tile must not change meaning with the shell).
    readonly property color tallyRed: "#ff4d6d"

    // Tile cards are 3 px, not the 8 px control radius: the grid is a picture
    // of the output, not a stack of cards (ui-data-docks.html `.tile`).
    readonly property real tileRadius: Math.min(3, Theme.radiusXs)

    // The mockup's four grid presets. `1+5` is one big tile and five small
    // ones, which the geometry engine does not plan yet (grid.rs plans a
    // uniform columns × rows); the chip is present and disabled with the
    // reason, rather than silently producing a different grid.
    readonly property var gridPresets: [
        { label: "2\u00d72", columns: 2, rows: 2, supported: true },
        { label: "3\u00d72", columns: 3, rows: 2, supported: true },
        { label: "3\u00d73", columns: 3, rows: 3, supported: true },
        { label: "1+5", columns: 3, rows: 2, supported: false }
    ]

    // Preset chips and the grid preset need room; below this the header folds
    // them into one menu so the 30 px row never wraps.
    readonly property bool chipsFit: root.width >= 420

    // ---- live grid (T0, docs/wip/perf/MULTIVIEW-DESIGN.md §4.1) ------------------
    // The programme picture itself: the grid samples the shared D3D12 ring the compositor is
    // already publishing, one texture with one quad per tile at the geometry's dest_rect/uv. No
    // engine compose, no copy and no read-back runs for this dock, and the ring ownership is
    // withdrawn the moment the dock closes, another tab becomes current, or the window is
    // minimised (the item watches its own effective visibility and the window's).
    //
    // The item is C++ (`MultiviewTextureItem`): QML cannot name an item this build registers no
    // module type for, so the engine bridge hands one over. `hasFrame` is the item's own report of
    // the last ring lease, never a promise: until it is true the schematic below is what is drawn,
    // and the chip says why it is not.
    property var liveGrid: null
    readonly property bool livePicture: root.liveGrid !== null
                                        && root.liveGrid.hasFrame === true
    readonly property string liveGridState: root.liveGrid !== null
                                            ? String(root.liveGrid.stateText) : ""

    function ensureLiveGrid() {
        if (root.liveGrid === null && engineBridge !== null)
            root.liveGrid = engineBridge.createMultiviewGridItem(previewCanvas)
        root.syncLiveGrid()
    }

    // The tile rows the panel already draws are the geometry's, and their destX/destY/destWidth/
    // destHeight plus u0..v1 are exactly the `dest_rect`/`uv` of the sheet document for the same
    // config and sheet: crates/ferrous-multiview/src/sheet.rs re-projects the geometry and its
    // tests pin the equality. One placement source, no second grid implementation.
    function syncLiveGrid() {
        if (root.liveGrid === null)
            return
        root.liveGrid.tiles = multiviewBridge.tiles
        root.liveGrid.sheetWidth = multiviewBridge.canvasWidth
        root.liveGrid.sheetHeight = multiviewBridge.canvasHeight
        // Tier (b): one picture per tile at tile size, composed into one sheet. The item samples
        // each tile's own cell, so it needs the resolved grid (the geometry's, which is what the
        // engine places the cells with: `index % columns`, `index / columns`; the config's
        // `columns` is 0 while Auto grid derives it). While the bridge cannot serve a sheet the
        // item stays on T0's programme ring and says so (`live programme (no tile sheet)`).
        const cells = multiviewBridge.grid
        const columns = (cells && cells.columns !== undefined && cells.columns > 0)
                        ? cells.columns : multiviewBridge.columns
        const rows = (cells && cells.rows !== undefined && cells.rows > 0)
                     ? cells.rows : multiviewBridge.rows
        root.liveGrid.tileColumns = columns
        root.liveGrid.tileRows = rows
        root.liveGrid.tileSheet = true
    }

    Connections {
        target: multiviewBridge

        // Re-arms the item if construction could not create it (no bridge yet) and feeds it the
        // new geometry rows. Cheap: assignment, no geometry is derived here.
        function onGeometryChanged() { root.ensureLiveGrid() }
    }

    // The last tile row whose menu is open.
    property int selectedTile: -1
    function applyPreset(columns, rows) {
        if (!multiviewBridge.available)
            return
        multiviewBridge.setAutoGrid(false)
        multiviewBridge.setColumns(columns)
        multiviewBridge.setRows(rows)
    }

    function presetActive(preset) {
        return multiviewBridge.available && !multiviewBridge.autoGrid
                && multiviewBridge.columns === preset.columns
                && multiviewBridge.rows === preset.rows
                && preset.supported === true
    }

    function openTileMenu(index, anchor) {
        root.selectedTile = index
        const row = root.tileAt(index)
        tileMenu.tileIndex = index
        tileLabelField.text = row !== null && row.labelOverride !== undefined
                              ? row.labelOverride : ""
        const point = anchor.mapToItem(root, 0, anchor.height + Theme.space1)
        tileMenu.x = Math.max(Theme.space2, Math.min(point.x,
                                                    root.width - tileMenu.width - Theme.space2))
        tileMenu.y = Math.min(point.y, Math.max(Theme.space2,
                                                root.height - tileMenu.height - Theme.space2))
        tileMenu.open()
    }

    function tileAt(index) {
        const tiles = multiviewBridge.tiles
        if (index < 0 || index >= tiles.length)
            return null
        return tiles[index]
    }


    // The projector controller (Main.qml owns it: one instance per shell, so an open projector
    // window outlives the Multiview dock).
    property var projectorController: null
    readonly property int openProjectorCount: projectorController
                                              ? projectorController.openCount : 0

    // The source projector is a QML singleton owned by the engine (Main.qml is not this change's
    // to edit), so the panel only hands it the two things it cannot know: the engine bridge and a
    // window component. The controller owns the window it builds from this component, which is
    // what lets an open projector outlive this dock.
    Component {
        id: sourceProjectorComponent

        SourceProjectorWindow {
        }
    }

    Component.onCompleted: {
        SourceProjectorController.engineObject = engineBridge
        SourceProjectorController.setWindowFactory(sourceProjectorComponent)
        // The live grid item needs the preview canvas, which exists by now (children complete
        // before their parent). Its ring stays off until the dock is actually visible.
        root.ensureLiveGrid()
    }

    // The controller's own state for one multiview projector row, or null when it is closed.
    // Reading `projectorStates` here is what makes the card re-evaluate when the controller's
    // 250 ms tick changes something.
    function projectorState(index) {
        const c = root.projectorController
        if (c === null)
            return null
        return c.projectorStates[String(index)] || null
    }

    function projectorOpen(index) {
        const c = root.projectorController
        if (c === null)
            return false
        // Read through the notifiable map (not the imperative isIndexOpen()) so every binding that
        // calls this re-evaluates when a window opens or closes.
        const state = c.projectorStates[String(index)]
        return state !== undefined && state !== null && state.open === true
    }

    function projectorRefusal(target) {
        const c = root.projectorController
        return c !== null ? c.openRefusal(target) : qsTr("projector controller is not connected")
    }

    // Why the Open key cannot act, in the same words the tooltip uses, so a
    // disabled key is never silent for a keyboard/screen-reader user.
    function projectorOpenDescription(index, target) {
        if (root.projectorOpen(index))
            return qsTr("Closes the projector window. The target row stays configured.")
        const c = root.projectorController
        if (c === null)
            return qsTr("Unavailable: the projector controller is not connected.")
        const refusal = root.projectorRefusal(target)
        if (refusal !== "")
            return qsTr("Unavailable: %1").arg(refusal)
        if (root.openProjectorCount >= c.maxOpen)
            return qsTr("Unavailable: %1 windows are already open, the most this build allows.")
                   .arg(c.maxOpen)
        return qsTr("Opens a window on the program ring.")
    }

    function openProjector(row) {
        if (root.projectorController === null)
            return
        root.projectorController.openProjector(row.index, row.id, row.target, row.scene,
                                               row.display, row.fullscreen,
                                               row.x, row.y, row.width, row.height)
    }

    function closeProjector(index) {
        if (root.projectorController !== null)
            root.projectorController.closeProjectorIndex(index)
    }

    // ------------------------------------------------------ source projector
    // The active scene's projectable items: the engine's own list, minus groups (a group is a
    // container, not a picture). A hidden item is still projectable - the engine's watch forces
    // the single item visible when it composes it - so visibility is not a filter here.
    function sourceRows() {
        const rows = engineBridge.sourceRows
        const out = []
        for (let i = 0; i < rows.length; ++i) {
            if (rows[i].isGroup === true)
                continue
            out.push(rows[i])
        }
        return out
    }

    function sourceRowName(row) {
        return row.name !== undefined && String(row.name) !== ""
               ? String(row.name) : qsTr("source %1").arg(Number(row.id))
    }

    function sourceProjectorOpen(row) {
        return SourceProjectorController.active
               && Number(SourceProjectorController.sourceId) === Number(row.id)
    }

    function sourceProjectorRefusal(row) {
        return SourceProjectorController.openRefusal(Number(row.id))
    }

    // Why the row's key cannot act, in the controller's own words: a disabled key is never silent
    // for a keyboard or screen-reader user.
    function sourceProjectorDescription(row) {
        if (root.sourceProjectorOpen(row))
            return qsTr("Closes the source projector window.")
        const refusal = root.sourceProjectorRefusal(row)
        if (refusal !== "")
            return qsTr("Unavailable: %1").arg(refusal)
        if (SourceProjectorController.active)
            return qsTr("Replaces the open source projector: the engine composes one watched "
                        + "source at a time, so this window moves to the new item.")
        return qsTr("Opens a window showing only this source, composed alone at about 30 fps.")
    }

    function openSourceProjector(row) {
        // A 960x540 window centred on the first screen, like the egui shell's 800x450 default.
        const screens = Qt.application.screens
        const screen = screens.length > 0 ? screens[0] : null
        const w = Math.max(320, screen ? Math.min(960, screen.width - 80) : 960)
        const h = Math.max(180, Math.round(w * 9 / 16))
        const x = screen ? Math.round(screen.x + (screen.width - w) / 2) : 120
        const y = screen ? Math.round(screen.y + (screen.height - h) / 2) : 120
        SourceProjectorController.open(Number(row.id), root.sourceRowName(row), "", false,
                                       x, y, w, h)
    }

    function sceneNames() {
        const names = []
        const scenes = engineBridge.scenes
        for (let i = 0; i < scenes.length; ++i)
            names.push(scenes[i].name)
        return names
    }

    // Qt's own screen names: what @ProjectorWindow matches `display` against, so a fullscreen
    // projector lands on the display the card names and a removed display can be reported.
    function screenNames() {
        const names = []
        const screens = Qt.application.screens
        for (let i = 0; i < screens.length; ++i) {
            if (String(screens[i].name) !== "")
                names.push(String(screens[i].name))
        }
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
        // Spoken name for the drag-spin (its visible label is a sibling, often a
        // bare "x"/"y"). Falls back to the visible label.
        property string accessibleName: ""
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
            accessibleName: parent.accessibleName !== "" ? parent.accessibleName : parent.label
            onCommitted: function (v) { parent.committed(v) }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space2

        // --------------------------------------------------------------- header
        // One 30 px row. The KDDW title bar is the dock's header (mockup
        // `.dockh`); the old body title ("MULTIVIEW") and the separate status
        // row are folded into this one, which is the 55 px of second title the
        // pixel audit measured. Everything the row carries is state: the
        // renderer note, the config verdict, the four grid presets and the
        // tile/projector count.
        Item {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.rowDock

            RowLayout {
                anchors.fill: parent
                spacing: Theme.space2

                StatusChip {
                    Layout.alignment: Qt.AlignVCenter
                    // Tier (b): every tile samples its own picture (the engine composes one per
                    // tile at tile size into the grid's sheet). Until the bridge can serve that
                    // sheet the item keeps T0 - the programme canvas in every tile - and the chip
                    // names which one is actually on screen, never the one that is not.
                    text: root.livePicture ? root.liveGridState
                                           : (root.liveGridState !== "" ? root.liveGridState
                                                                        : qsTr("grid schematic"))
                    tone: root.livePicture ? Theme.ok : Theme.warn
                    Accessible.description: root.livePicture
                                           ? (root.liveGridState === qsTr("live tile sheet")
                                              ? qsTr("Every tile samples its own source, composed at "
                                                     + "tile size by the engine's grid.")
                                              : qsTr("Every tile samples the on-air programme ring; "
                                                     + "per-scene tiles need the engine's tile sheet."))
                                           : qsTr("Geometry schematic: no shared ring is being "
                                                  + "drawn into this canvas.")
                }

                StatusChip {
                    Layout.alignment: Qt.AlignVCenter
                    visible: root.width >= 320
                    text: !multiviewBridge.available
                          ? qsTr("FFI unavailable")
                          : multiviewBridge.valid ? qsTr("config valid")
                                                  : qsTr("config invalid")
                    tone: multiviewBridge.available && multiviewBridge.valid
                          ? Theme.ok : Theme.warn
                }

                Item { Layout.fillWidth: true }

                Repeater {
                    model: root.chipsFit ? root.gridPresets : []

                    FerrousButton {
                        required property var modelData

                        Layout.alignment: Qt.AlignVCenter
                        text: modelData.label
                        compact: true
                        ghost: !root.presetActive(modelData)
                        selected: root.presetActive(modelData)
                        enabled: multiviewBridge.available && modelData.supported === true
                        Accessible.name: qsTr("%1 grid preset").arg(modelData.label)
                        Accessible.description: !multiviewBridge.available
                                                ? qsTr("Unavailable: the multiview service is not connected.")
                                                : modelData.supported !== true
                                                  ? qsTr("Unavailable: 1+5 needs the irregular-grid planner; "
                                                         + "ferrous-multiview plans uniform grids only.")
                                                  : qsTr("Sets a %1 grid for the multiview canvas.")
                                                    .arg(modelData.label)
                        onClicked: root.applyPreset(modelData.columns, modelData.rows)

                        FerrousToolTip {
                            text: modelData.supported === true
                                          ? qsTr("Set a %1 grid").arg(modelData.label)
                                          : qsTr("1+5 needs the irregular-grid planner; "
                                                 + "ferrous-multiview plans uniform grids only")
                            shown: parent.hovered && !verifyMode
                        }
                    }
                }

                FerrousButton {
                    id: gridMenuButton

                    Layout.alignment: Qt.AlignVCenter
                    visible: !root.chipsFit
                    text: qsTr("Grid \u25BE")
                    compact: true
                    enabled: multiviewBridge.available
                    Accessible.name: qsTr("Grid presets")
                    Accessible.description: multiviewBridge.available
                                            ? qsTr("Opens the grid preset menu.")
                                            : qsTr("Unavailable: the multiview service is not connected.")
                    onClicked: gridMenu.open()
                }

                Text {
                    Layout.alignment: Qt.AlignVCenter
                    visible: root.width >= 560
                    text: root.tileCount + (root.tileCount === 1 ? qsTr(" tile")
                                                                 : qsTr(" tiles"))
                          + " \u00b7 " + root.projectorCount
                          + (root.projectorCount === 1 ? qsTr(" projector")
                                                       : qsTr(" projectors"))
                    color: Theme.muted
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.dividerWidth
                color: Theme.lineSoft
            }

            FerrousMenu {
                id: gridMenu
                parent: gridMenuButton
                y: gridMenuButton.height + Theme.space2
                width: 180

                Repeater {
                    model: root.gridPresets

                    FerrousMenuItem {
                        required property var modelData

                        text: modelData.label
                        enabled: multiviewBridge.available && modelData.supported === true
                        onTriggered: root.applyPreset(modelData.columns, modelData.rows)
                    }
                }
            }
        }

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
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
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

                    // ---- tile cards (below the live picture) -------------------
                    // One card per geometry tile: the fill only, so a live picture above it is not
                    // covered. In `contain` the card shows through as the letterbox bars, exactly
                    // as the output canvas will show its background.
                    Repeater {
                        model: multiviewBridge.tiles

                        Rectangle {
                            x: modelData.x
                            y: modelData.y
                            width: modelData.width
                            height: modelData.height
                            color: Theme.shade(Theme.surface,
                                               modelData.index % 2 === 0 ? 1.0 : 0.84)
                            radius: root.tileRadius
                        }
                    }

                    // ---- schematic picture (fallback, below the live grid) ------
                    // The `dest_rect` wash plus the scene/fit text: what the panel drew before the
                    // grid was live. Hidden only while the live picture covers the same rect, and
                    // kept for every state the ring cannot serve (no shared ring, an adapter
                    // mismatch, a CPU compositor). No cell, gap, margin or tile size is recomputed:
                    // every rect here is the geometry's.
                    Repeater {
                        model: multiviewBridge.tiles

                        Rectangle {
                            x: modelData.destX
                            y: modelData.destY
                            width: modelData.destWidth
                            height: modelData.destHeight
                            visible: !root.livePicture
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
                                    width: Math.max(20, modelData.destWidth - 16)
                                    horizontalAlignment: Text.AlignHCenter
                                }

                                Text {
                                    text: modelData.fit
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                    width: Math.max(20, modelData.destWidth - 16)
                                    horizontalAlignment: Text.AlignHCenter
                                }
                            }
                        }
                    }

                    // The live grid itself (T0) is a C++ item created by
                    // `engineBridge.createMultiviewGridItem(previewCanvas)`: one ring texture, one
                    // quad per tile at the geometry's dest_rect/uv, z 1 (above the cards and the
                    // schematic, below the overlays).

                    // ---- overlays (above the live picture) ----------------------
                    // The tile border, titlesafe guide, label box, badges and index stay QML: the
                    // engine has no text renderer (MULTIVIEW-DESIGN.md §6 item 6), and a badge that
                    // the picture can cover is not a badge.
                    Repeater {
                        model: multiviewBridge.tiles

                        Item {
                            readonly property bool program: modelData.scene !== ""
                                                           && modelData.scene === root.programScene
                                                           && !modelData.muted

                            x: modelData.x
                            y: modelData.y
                            width: modelData.width
                            height: modelData.height
                            z: 2

                            Rectangle {
                                anchors.fill: parent
                                color: "transparent"
                                radius: root.tileRadius
                                border.width: parent.program ? 2 : 1
                                border.color: parent.program
                                              ? Qt.rgba(root.tallyRed.r, root.tallyRed.g,
                                                        root.tallyRed.b, 0.85)
                                              : (modelData.muted ? Theme.lineSoft : Theme.border)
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
                                visible: parent.program
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.margins: 3
                                implicitWidth: pgmLabel.implicitWidth + 6
                                implicitHeight: Theme.scaled(14)
                                radius: 2
                                color: Qt.rgba(root.tallyRed.r, root.tallyRed.g,
                                               root.tallyRed.b, 0.85)

                                Text {
                                    id: pgmLabel
                                    anchors.centerIn: parent
                                    text: qsTr("PGM")
                                    color: Theme.inkOn(root.tallyRed)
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
                            // The spin has no description slot of its own; the name
                            // carries the disabled reason so Auto grid is never a
                            // silent refusal.
                            accessibleName: multiviewBridge.autoGrid
                                            ? qsTr("Columns, unavailable while Auto grid is on")
                                            : qsTr("Columns")
                            from: 0
                            to: 6
                            step: 1
                            value: multiviewBridge.columns
                            spinEnabled: !multiviewBridge.autoGrid
                            onCommitted: function (v) { multiviewBridge.setColumns(v) }
                        }

                        SpinField {
                            label: qsTr("ROWS")
                            accessibleName: multiviewBridge.autoGrid
                                            ? qsTr("Rows, unavailable while Auto grid is on")
                                            : qsTr("Rows")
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
                            accessibleName: multiviewBridge.labelsEnabled
                                            ? qsTr("Maximum label characters")
                                            : qsTr("Maximum label characters, unavailable while labels are off")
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
                        Accessible.name: qsTr("Label position")
                        Accessible.description: multiviewBridge.labelsEnabled
                                                ? qsTr("Which corner of each tile shows the label.")
                                                : qsTr("Unavailable while labels are off.")
                        onActivated: multiviewBridge.setLabelPosition(currentText)

                        FerrousToolTip {
                            text: qsTr("Label corner inside each tile (or its safe rect)")
                            shown: parent.hovered && !verifyMode
                        }
                    }

                    FerrousButton {
                        id: safeAreaBox
                        text: qsTr("Title-safe guides")
                        compact: true
                        checkable: true
                        checked: multiviewBridge.safeArea
                        onClicked: multiviewBridge.setSafeArea(checked)

                        FerrousToolTip {
                            text: qsTr("Draw the geometry's 5 % safe area and per-tile "
                                               + "safe rects")
                            shown: parent.hovered && !verifyMode
                        }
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
                            Accessible.description: !multiviewBridge.available
                                                    ? qsTr("Unavailable: the multiview service is not connected.")
                                                    : multiviewBridge.tileCount >= 36
                                                      ? qsTr("Unavailable: 36 tiles is the most this build stores.")
                                                      : qsTr("Appends a tile and re-validates the config.")
                            onClicked: root.addTile()

                            FerrousToolTip {
                                text: qsTr("Append a tile and re-validate the config")
                                shown: parent.hovered && !verifyMode
                            }
                        }

                        FerrousButton {
                            text: qsTr("− Last")
                            compact: true
                            enabled: multiviewBridge.tileCount > 0
                            Accessible.name: qsTr("Remove the last tile")
                            Accessible.description: multiviewBridge.tileCount > 0
                                                    ? qsTr("Removes the last tile from the config.")
                                                    : qsTr("Unavailable: there are no tiles to remove.")
                            onClicked: multiviewBridge.removeTileAt(multiviewBridge.tileCount - 1)
                        }
                    }

                    // The mockup's 27 px one-line rows: number (the contract
                    // with the grid), the scene, the fit, and one row menu.
                    // Mute and the label overlay live in that menu so the row
                    // stays one line; the scene and fit stay on the row because
                    // they are the two things a tile is.
                    Repeater {
                        model: multiviewBridge.tiles

                        Rectangle {
                            id: tileRow

                            readonly property bool current: root.selectedTile === modelData.index

                            Layout.fillWidth: true
                            Layout.preferredHeight: 27
                            radius: Theme.radius6
                            color: tileRow.current
                                   ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                             Theme.accent.b, 0.14)
                                   : (tileRowHover.hovered ? Theme.hover : "transparent")
                            border.width: modelData.muted ? Theme.borderWidth : 0
                            border.color: Theme.lineSoft

                            HoverHandler { id: tileRowHover }

                            // 2 px accent edge, the same selection language as
                            // the filter chain and the source list.
                            Rectangle {
                                visible: tileRow.current
                                x: 0
                                y: Theme.space1
                                width: Theme.focusWidth
                                height: tileRow.height - 2 * Theme.space1
                                radius: Theme.space1
                                color: Theme.accent
                            }

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: Theme.space2
                                anchors.rightMargin: Theme.space2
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
                                    Layout.minimumWidth: 0
                                    compact: true
                                    editable: true
                                    model: root.sceneNames()
                                    Component.onCompleted: editText = modelData.scene
                                    Accessible.name: qsTr("Tile %1 scene").arg(modelData.index + 1)
                                    Accessible.description: qsTr("Type a scene name or pick one "
                                                                 + "from the collection.")
                                    onActivated: multiviewBridge.setTileScene(
                                                     modelData.index, currentText)
                                    onAccepted: {
                                        if (editText !== modelData.scene)
                                            multiviewBridge.setTileScene(modelData.index,
                                                                         editText)
                                    }

                                    FerrousToolTip {
                                        text: qsTr("Scene shown in this tile (type a "
                                                           + "name or pick one from the "
                                                           + "collection)")
                                        shown: parent.hovered && !verifyMode
                                    }
                                }

                                FerrousCombo {
                                    id: tileFitBox
                                    Layout.preferredWidth: 68
                                    compact: true
                                    // 9 px mono, dense padding: the 27 px row's
                                    // fit column shows the whole word
                                    // ("contain", not "cont…"), as the mockup's
                                    // 54 px `.tilerow .fit` does.
                                    font.pixelSize: Theme.fontMicro
                                    leftPadding: Theme.space2
                                    rightPadding: Theme.space4
                                    model: ["contain", "cover", "stretch"]
                                    currentIndex: Math.max(0, model.indexOf(modelData.fit))
                                    Accessible.name: qsTr("Tile %1 fit").arg(modelData.index + 1)
                                    onActivated: multiviewBridge.setTileFit(
                                                     modelData.index, currentText)
                                }

                                Text {
                                    visible: modelData.muted
                                    text: qsTr("MUTED")
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 0.5
                                }

                                Item {
                                    id: tileMenuKey

                                    Layout.preferredWidth: 14
                                    Layout.fillHeight: true
                                    activeFocusOnTab: true
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("Tile %1 menu")
                                                    .arg(modelData.index + 1)
                                    Accessible.description: qsTr("Mute, label and remove")

                                    Text {
                                        anchors.centerIn: parent
                                        text: "\u2026"
                                        color: tileMenuHover.hovered ? Theme.text : Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontBody
                                    }

                                    HoverHandler {
                                        id: tileMenuHover
                                        cursorShape: Qt.PointingHandCursor
                                    }

                                    TapHandler {
                                        onTapped: root.openTileMenu(modelData.index,
                                                                    tileMenuKey)
                                    }

                                    Keys.onSpacePressed: root.openTileMenu(modelData.index,
                                                                           tileMenuKey)
                                    Keys.onReturnPressed: root.openTileMenu(modelData.index,
                                                                            tileMenuKey)
                                    Keys.onEnterPressed: root.openTileMenu(modelData.index,
                                                                           tileMenuKey)
                                }
                            }
                        }
                    }

                    Rule {}

                    // -------------------------------------------- source projector
                    // The multiview config has no source list, so this reads the *active scene's*
                    // items (`engineBridge.sourceRows`) - the same list the Sources dock shows.
                    // One item is composed alone at ~30 fps while a window is open, and only one
                    // source is watched at a time, which is why Open replaces rather than adds.
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            Layout.fillWidth: true
                            text: qsTr("SOURCE PROJECTOR")
                        }

                        StatusChip {
                            Layout.alignment: Qt.AlignVCenter
                            text: !SourceProjectorController.active
                                  ? qsTr("CLOSED")
                                  : (SourceProjectorController.live ? qsTr("LIVE")
                                                                    : qsTr("OPEN"))
                            tone: !SourceProjectorController.active
                                  ? Theme.muted
                                  : (SourceProjectorController.live ? Theme.ok : Theme.warn)
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("One source on its own in a projector window: the engine "
                                   + "composes that item alone, about 30 times a second, and the "
                                   + "window reads the picture back. One source at a time - "
                                   + "opening another replaces the watch.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: SourceProjectorController.active
                        text: (SourceProjectorController.sourceName !== ""
                               ? SourceProjectorController.sourceName : qsTr("source"))
                              + " \u00b7 " + SourceProjectorController.state
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: SourceProjectorController.reason !== ""
                        text: SourceProjectorController.reason
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: root.sourceRows().length === 0
                        text: qsTr("The active scene has no sources to project.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Repeater {
                        model: root.sourceRows()

                        RowLayout {
                            id: sourceProjectorRow

                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Text {
                                Layout.fillWidth: true
                                text: root.sourceRowName(modelData)
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            FerrousButton {
                                Layout.alignment: Qt.AlignVCenter
                                compact: true
                                Layout.minimumWidth: 62
                                text: root.sourceProjectorOpen(modelData) ? qsTr("Close")
                                                                         : qsTr("Project")
                                selected: root.sourceProjectorOpen(modelData)
                                enabled: root.sourceProjectorOpen(modelData)
                                         || root.sourceProjectorRefusal(modelData) === ""
                                Accessible.name: (root.sourceProjectorOpen(modelData)
                                                  ? qsTr("Close the source projector for %1")
                                                  : qsTr("Open a source projector for %1"))
                                                 .arg(root.sourceRowName(modelData))
                                Accessible.description: root.sourceProjectorDescription(modelData)
                                onClicked: {
                                    if (root.sourceProjectorOpen(modelData))
                                        SourceProjectorController.close()
                                    else
                                        root.openSourceProjector(modelData)
                                }

                                FerrousToolTip {
                                    text: {
                                        if (root.sourceProjectorOpen(modelData))
                                            return qsTr("Close the source projector window")
                                        const refusal = root.sourceProjectorRefusal(modelData)
                                        return refusal !== ""
                                               ? refusal
                                               : qsTr("Show only this source in its own window")
                                    }
                                    shown: parent.hovered && !verifyMode
                                    hoverDelay: 300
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
                            Accessible.description: !multiviewBridge.available
                                                    ? qsTr("Unavailable: the multiview service is not connected.")
                                                    : multiviewBridge.projectorCount >= 16
                                                      ? qsTr("Unavailable: 16 targets is the most this build stores.")
                                                      : qsTr("Adds a projector target; choose a display or a "
                                                             + "window rect, then Open.")
                            onClicked: multiviewBridge.addProjector()
                        }

                        FerrousButton {
                            text: qsTr("Close all")
                            compact: true
                            visible: root.openProjectorCount > 0
                            enabled: root.openProjectorCount > 0
                            Accessible.name: qsTr("Close every projector window")
                            onClicked: {
                                if (root.projectorController !== null)
                                    root.projectorController.closeAll()
                            }
                        }
                    }

                    // The truth about what a projector can show in this build: the engine
                    // publishes the *program* canvas as a shared ring and nothing else. A scene
                    // projector would need a `scene:{name}` target and a multiview projector the
                    // grid compose; neither exists, so those cards refuse to open and say so
                    // instead of showing a copy or a second compose.
                    Text {
                        Layout.fillWidth: true
                        text: qsTr("A projector is its own window on the engine's program ring: the "
                                   + "same BGRA8 texture the Preview dock draws, no read-back and no "
                                   + "second compose. Scene and multiview targets need engine "
                                   + "targets this build does not publish.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: multiviewBridge.projectorCount === 0
                        text: qsTr("No projector targets. Add one, choose a display or a window "
                                   + "rect, then Open.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Repeater {
                        model: multiviewBridge.projectors

                        Rectangle {
                            id: projectorCard

                            // The controller's row for this projector index (null while closed).
                            // The binding re-evaluates when projectorStates changes, which is the
                            // 250 ms tick plus every open/close/geometry change.
                            readonly property var pstate: root.projectorState(modelData.index)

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
                                            // The Fullscreen/Window key and the live
                                            // state row already say this; the tag is
                                            // the card's visual mark.
                                            Accessible.ignored: true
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
                                        Accessible.description: qsTr("Deletes this projector target and "
                                                                     + "closes its window if it is open.")
                                        onClicked: {
                                            if (root.projectorController !== null)
                                                root.projectorController.noteProjectorRemoved(
                                                    modelData.index)
                                            multiviewBridge.removeProjector(modelData.index)
                                        }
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
                                    Accessible.name: qsTr("Projector %1 target")
                                                     .arg(modelData.index + 1)
                                    Accessible.description: qsTr("What the window shows: the program "
                                                                 + "canvas, or a scene or multiview "
                                                                 + "target where the engine publishes one.")
                                    onActivated: multiviewBridge.setProjectorTarget(
                                                     modelData.index, currentText)
                                }

                                FerrousCombo {
                                    id: targetSceneBox
                                    Layout.fillWidth: true
                                    compact: true
                                    visible: modelData.target === "scene"
                                    editable: true
                                    model: root.sceneNames()
                                    Component.onCompleted: editText = modelData.scene
                                    Accessible.name: qsTr("Projector %1 scene")
                                                     .arg(modelData.index + 1)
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
                                    Accessible.name: qsTr("Projector %1 id")
                                                     .arg(modelData.index + 1)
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

                                    FerrousCombo {
                                        id: displayField
                                        Layout.fillWidth: true
                                        compact: true
                                        editable: true
                                        // The config stores a display *name*; @ProjectorWindow
                                        // matches it against Qt's screens. Listing them keeps a
                                        // typo from silently turning a fullscreen projector into a
                                        // windowed one on the wrong monitor.
                                        model: root.screenNames()
                                        Component.onCompleted: editText = modelData.display
                                        Accessible.name: qsTr("Projector %1 display")
                                                         .arg(modelData.index + 1)
                                        Accessible.description: qsTr("Display name, or empty for "
                                                                     + "the default display.")
                                        onActivated: multiviewBridge.setProjectorDisplay(
                                                         modelData.index, currentText)
                                        onAccepted: {
                                            if (editText !== modelData.display)
                                                multiviewBridge.setProjectorDisplay(modelData.index,
                                                                                   editText)
                                        }

                                        FerrousToolTip {
                                            text: qsTr("Display name, or empty for the "
                                                               + "default display")
                                            shown: parent.hovered && !verifyMode
                                        }
                                    }

                                    FerrousButton {
                                        text: modelData.fullscreen ? qsTr("Fullscreen")
                                                                   : qsTr("Window")
                                        compact: true
                                        selected: modelData.fullscreen
                                        Layout.minimumWidth: 74
                                        Accessible.name: qsTr("Projector %1 %2")
                                                         .arg(modelData.index + 1)
                                                         .arg(modelData.fullscreen
                                                              ? qsTr("fullscreen")
                                                              : qsTr("windowed"))
                                        Accessible.description: modelData.fullscreen
                                                                ? qsTr("Uses the whole display and ignores the window rect. Activates to go back to a window at the saved rect.")
                                                                : qsTr("Places the projector at the window rect. Activates to fill the display.")
                                        onClicked: multiviewBridge.setProjectorFullscreen(
                                                       modelData.index, !modelData.fullscreen)

                                        FerrousToolTip {
                                            text: modelData.fullscreen
                                                          ? qsTr("Use the whole display and ignore "
                                                                 + "the window rect")
                                                          : qsTr("Place the projector at the window "
                                                                 + "rect")
                                            shown: parent.hovered && !verifyMode
                                        }
                                    }
                                }

                                GridLayout {
                                    Layout.fillWidth: true
                                    visible: !modelData.fullscreen && modelData.hasWindow
                                    columns: root.wide ? 4 : 2
                                    columnSpacing: Theme.space2

                                    SpinField {
                                        label: "x"
                                        accessibleName: qsTr("Projector %1 window x")
                                                        .arg(modelData.index + 1)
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
                                        accessibleName: qsTr("Projector %1 window y")
                                                        .arg(modelData.index + 1)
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
                                        accessibleName: qsTr("Projector %1 window width")
                                                        .arg(modelData.index + 1)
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
                                        accessibleName: qsTr("Projector %1 window height")
                                                        .arg(modelData.index + 1)
                                        from: 90
                                        to: 16384
                                        step: 1
                                        value: modelData.height
                                        onCommitted: function (v) {
                                            multiviewBridge.setProjectorHeight(modelData.index, v)
                                        }
                                    }
                                }

                                Rule { }

                                // -------------------------------------------------- live state
                                // Everything below is the controller's answer, not a UI guess:
                                // whether a window is open, whether the program ring is delivering
                                // frames, which display it is on, and why it is not showing.
                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    StatusChip {
                                        Layout.alignment: Qt.AlignVCenter
                                        text: pstate === null || !pstate.open
                                              ? qsTr("CLOSED")
                                              : (pstate.live ? qsTr("LIVE") : qsTr("OPEN"))
                                        // `faint` ink on the chip's own 11 % wash measured
                                        // 4.46 / 3.96 / 4.18 (below AA in all three shells);
                                        // `muted` clears it: 6.39 / 5.77 / 5.11.
                                        tone: pstate === null || !pstate.open
                                              ? Theme.muted
                                              : (pstate.live ? Theme.ok : Theme.warn)
                                    }

                                    Text {
                                        Layout.fillWidth: true
                                        text: pstate !== null && pstate.open
                                              ? pstate.state + " \u00b7 " + pstate.screen
                                                + (pstate.alwaysOnTop ? qsTr(" \u00b7 on top") : "")
                                              : qsTr("not open")
                                        color: Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }

                                    FerrousButton {
                                        id: projectorOpenButton

                                        Layout.alignment: Qt.AlignVCenter
                                        compact: true
                                        Layout.minimumWidth: 62
                                        text: root.projectorOpen(modelData.index)
                                              ? qsTr("Close") : qsTr("Open")
                                        selected: root.projectorOpen(modelData.index)
                                        enabled: {
                                            if (root.projectorOpen(modelData.index))
                                                return true
                                            const controller = root.projectorController
                                            if (controller === null)
                                                return false
                                            return root.projectorRefusal(modelData.target) === ""
                                                   && root.openProjectorCount < controller.maxOpen
                                        }
                                        Accessible.name: (root.projectorOpen(modelData.index)
                                                          ? qsTr("Close projector %1")
                                                          : qsTr("Open projector %1"))
                                                         .arg(modelData.index + 1)
                                        Accessible.description: root.projectorOpenDescription(
                                                                     modelData.index,
                                                                     modelData.target)
                                        onClicked: {
                                            if (root.projectorOpen(modelData.index))
                                                root.closeProjector(modelData.index)
                                            else
                                                root.openProjector(modelData)
                                        }

                                        FerrousToolTip {
                                            text: {
                                                if (root.projectorOpen(modelData.index))
                                                    return qsTr("Close this projector window")
                                                const refusal =
                                                    root.projectorRefusal(modelData.target)
                                                if (refusal !== "")
                                                    return refusal
                                                return qsTr("Open a window on the program ring")
                                            }
                                            shown: parent.hovered && !verifyMode
                                            hoverDelay: 300
                                        }
                                    }
                                }

                                // The reason an Open was refused, or why an open window has no
                                // picture: the controller's own words (display gone, adapter
                                // mismatch, CPU compositor, ring stopped...).
                                Text {
                                    Layout.fillWidth: true
                                    visible: {
                                        const refusal = root.projectorRefusal(modelData.target)
                                        if (refusal !== "" && !root.projectorOpen(modelData.index))
                                            return true
                                        return pstate !== null && pstate.open
                                               && pstate.reason !== ""
                                    }
                                    text: {
                                        const refusal = root.projectorRefusal(modelData.target)
                                        if (refusal !== "" && !root.projectorOpen(modelData.index))
                                            return refusal
                                        return pstate !== null && pstate.open ? pstate.reason : ""
                                    }
                                    color: Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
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
                            Accessible.description: multiviewBridge.available
                                                    ? qsTr("Reloads the multiview defaults from the "
                                                           + "engine.")
                                                    : qsTr("Unavailable: the multiview service is not connected.")
                            onClicked: multiviewBridge.reloadDefaults()

                            FerrousToolTip {
                                text: qsTr("Reload ferrous_multiview_config_json()")
                                shown: parent.hovered && !verifyMode
                            }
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

    // One shared popup for every tile row: mute, the label overlay and remove
    // live here so the row stays one 27 px line (ui-data-docks.html `.tilerow`
    // has no inline controls). It is a popup, not a menu, because the label is
    // typed — a menu row cannot own a field.
    Popup {
        id: tileMenu

        property int tileIndex: -1

        parent: root
        width: Math.min(260, root.width - Theme.space4 * 2)
        padding: Theme.space3
        modal: false
        focus: true
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusSm
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: qsTr("Tile %1").arg(tileMenu.tileIndex + 1)
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }

            FieldLabel { text: qsTr("LABEL OVERLAY") }

            FerrousField {
                id: tileLabelField

                Layout.fillWidth: true
                compact: true
                placeholderText: qsTr("scene name")
                Accessible.name: qsTr("Tile %1 label overlay").arg(tileMenu.tileIndex + 1)
                onEditingFinished: {
                    if (tileMenu.tileIndex >= 0)
                        multiviewBridge.setTileLabelOverride(tileMenu.tileIndex, text)
                }
            }

            FerrousButton {
                Layout.fillWidth: true
                compact: true
                text: {
                    const tile = root.tileAt(tileMenu.tileIndex)
                    return tile !== null && tile.muted ? qsTr("Unmute tile")
                                                       : qsTr("Mute tile")
                }
                selected: {
                    const tile = root.tileAt(tileMenu.tileIndex)
                    return tile !== null && tile.muted
                }
                Accessible.description: qsTr("Pass the mute flag through to the audio side")
                onClicked: {
                    const tile = root.tileAt(tileMenu.tileIndex)
                    if (tile !== null)
                        multiviewBridge.setTileMuted(tileMenu.tileIndex, !tile.muted)
                }
            }

            FerrousMenuRule { }

            FerrousButton {
                Layout.fillWidth: true
                compact: true
                text: qsTr("Remove tile")
                danger: true
                onClicked: {
                    const index = tileMenu.tileIndex
                    tileMenu.close()
                    root.selectedTile = -1
                    multiviewBridge.removeTileAt(index)
                }
            }
        }
    }
}
