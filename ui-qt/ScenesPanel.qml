import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Engine-backed Scenes dock. The grid is EngineBridge.scenes, parsed from
// ferrous_engine_collection_json(); selection makes the scene live through
// ferrous_scene_set_current. Add/remove/rename/drag-reorder call the matching
// ferrous_scene_* entry points; Duplicate scene (context menu) writes one
// ferrous_engine_set_collection document with fresh item ids, because the
// bridge has no duplicate invokable. Scene indices are the engine's list positions.
//
// Wave 3 (docs/mockups/ui-studio-v4.html, ui-vertical-studio.html): scenes are
// 2-column tiles with a 40 px thumb area, an 11 px name and the active scene's
// accent border, glow and live dot; the transition card sits under the grid.
// The list view still exists — SceneRow keeps its row shape, and the grid is the
// same component with `tile: true`.
Rectangle {
    id: root

    property int selectedIndex: 0
    property string selectedScene: ""
    // Tile that opened the scene context menu.
    property int contextIndex: -1

    // Dock chrome (mockup `.dockh`): the KDDW title bar is the single 30 px
    // header. The guest registers the mockup's header actions (the "+" add key
    // and the search lens) through DockActions; Float/Close stay on the title
    // bar's own keys. `dockActive` is still the current-tab marker.
    property bool dockActive: false
    signal dockCommand(string command)
    // The mockup's header lens: the shell's command palette already searches
    // scenes and sources, so the lens opens it rather than being a dead glyph.
    signal paletteRequested()

    // Keyboard surface: the GridView owns focus and arrow navigation (see
    // keyNavigationEnabled below). The alias is also read by the --verify a11y
    // cases, which check visualFocus/currentIndex through the same object.
    property alias listView: scenes
    // --verify (a11y): the rename dialog is owned here, so the Escape/Return
    // cases drive it through this alias instead of reaching into the file.
    readonly property alias renameDialogRef: renameDialog

    signal sceneActivated(string name)

    // ------------------------------------------------------- tile grid geometry
    // Two columns (mockup), with the gutter inside each cell so an odd panel
    // width can never overflow. The cell height is the tile (40 thumb + 1 rule +
    // 22 name) plus that gutter; SceneRow is handed the same two numbers.
    readonly property int gridColumns: 2
    // The mockup's "+" is the next cell in the same grid, not a new row. A
    // GridView footer always starts a new row, so the add tile is the last
    // model entry instead; SceneRow and the add Rectangle share each cell.
    readonly property var gridModel: {
        const items = engineBridge.scenes.slice(0)
        items.push({ "add": true })
        return items
    }
    // `.tiles{gap:7px}`: the gutter lives inside the cell, so the last tile
    // reaches the panel edge. 7 is the mockup's literal, not a spacing rung.
    readonly property int tileGutter: 7
    readonly property int tileThumbHeight: 40
    readonly property int tileNameHeight: 25
    readonly property int tileCellHeight: root.tileThumbHeight + Theme.dividerWidth
                                        + root.tileNameHeight + root.tileGutter

    // Reorder feedback for the drop bar: the tile the drag started on and the
    // tile it would land on (-1 when no drag is running).
    property int dragFrom: -1
    property int dropIndex: -1

    // Per-scene facts read once per collection change, so no tile binding parses
    // the collection JSON: { summary, override, vertical }.
    property var sceneFacts: []
    property string collectionTransition: ""
    // The source kinds ferrous_core::SceneCollection::duplicate_scene turns into a Clone instead
    // of opening a second capture session. Keep this list in step with that match.
    readonly property var liveSourceKinds: [
        "display_capture", "dxgi_display_capture", "window_capture", "game_capture",
        "video_device", "browser", "link_receiver", "plugin", "obs_plugin"
    ]

    // Up/Down are handled here (and accepted) rather than by
    // keyNavigationEnabled alone: selecting a scene makes the engine rebuild
    // the collection, which resets the view's currentIndex, and a plain
    // onCurrentIndexChanged would then re-select row 0 (a feedback loop).
    // keyNavigationEnabled stays on for any key this handler does not consume.
    function moveSelection(delta) {
        // The grid model includes the trailing add tile; selection stays on
        // real scenes (Enter/Delete must never target the +).
        const count = engineBridge.scenes.length
        if (count === 0)
            return
        scenes.currentIndex = Math.max(0, Math.min(count - 1,
                                                  scenes.currentIndex + delta))
        root.selectScene(scenes.currentIndex)
    }

    // Keyboard reorder (docs/A11Y-GAPS.md, the drag-only blocker): Ctrl+Up/Down
    // moves the selected scene one place, exactly what a one-row drag commits
    // (moveScene), and says where it landed. A scene is always the active one
    // while selected, so the engine's active index follows the move.
    function moveSelectedBy(delta) {
        const from = root.selectedIndex
        const to = from + delta
        if (from < 0 || to < 0 || to >= engineBridge.scenes.length)
            return false
        if (!engineBridge.moveScene(from, to))
            return false
        root.selectedIndex = engineBridge.activeScene
        root.selectedScene = engineBridge.activeSceneName
        scenes.currentIndex = root.selectedIndex
        Accessible.announce(qsTr("%1 moved to position %2 of %3")
                                .arg(root.selectedScene).arg(root.selectedIndex + 1)
                                .arg(engineBridge.scenes.length),
                            Accessible.Polite)
        return true
    }

    function handleListKey(event) {
        const reorder = (event.modifiers & Qt.ControlModifier) !== 0
                && (event.modifiers & (Qt.AltModifier | Qt.ShiftModifier)) === 0
        if (reorder && (event.key === Qt.Key_Down || event.key === Qt.Key_Up)) {
            root.moveSelectedBy(event.key === Qt.Key_Down ? 1 : -1)
            event.accepted = true
        } else if (event.key === Qt.Key_Down) {
            root.moveSelection(root.gridColumns)
            event.accepted = true
        } else if (event.key === Qt.Key_Up) {
            root.moveSelection(-root.gridColumns)
            event.accepted = true
        } else if (event.key === Qt.Key_Right) {
            root.moveSelection(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Left) {
            root.moveSelection(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Home) {
            scenes.currentIndex = 0
            root.selectScene(0)
            event.accepted = true
        } else if (event.key === Qt.Key_End) {
            scenes.currentIndex = Math.max(0, engineBridge.scenes.length - 1)
            root.selectScene(scenes.currentIndex)
            event.accepted = true
        } else if (event.key === Qt.Key_F2 || event.key === Qt.Key_Return
                || event.key === Qt.Key_Enter) {
            root.beginRenameSelected()
            event.accepted = true
        } else if (event.key === Qt.Key_Delete) {
            root.removeSelected()
            event.accepted = true
        }
    }

    // --verify helper: move the current tile exactly as an arrow key does.
    function stepSelection(delta) {
        root.moveSelection(delta)
        return scenes.currentIndex
    }

    function focusList(reason) {
        scenes.forceActiveFocus(reason === undefined ? Qt.TabFocusReason : reason)
        return scenes.activeFocus
    }

    function selectScene(index) {
        if (index < 0 || index >= engineBridge.scenes.length)
            return
        const scene = engineBridge.scenes[index]
        root.selectedIndex = index
        root.selectedScene = scene.name
        engineBridge.setActiveScene(index)
        // Keep the live tile in view (added scenes land past the fold).
        if (scenes.count > 0)
            scenes.positionViewAtIndex(index, GridView.Contain)
        root.sceneActivated(scene.name)
    }

    function addSceneNow() {
        const before = engineBridge.scenes.length
        engineBridge.addScene("Scene " + (before + 1))
        if (engineBridge.scenes.length > before)
            root.selectScene(engineBridge.scenes.length - 1)
    }

    // ------------------------------------------------------------ duplicate scene
    function sceneNameTaken(doc, name) {
        for (var i = 0; i < doc.scenes.length; ++i) {
            if (doc.scenes[i].name === name)
                return true
        }
        return false
    }

    // "<name> copy", then "<name> copy 2", "<name> copy 3"… — the model's own rule.
    function copySceneName(doc, base) {
        var stem = base + " copy"
        if (!root.sceneNameTaken(doc, stem))
            return stem
        var n = 2
        while (root.sceneNameTaken(doc, stem + " " + n))
            ++n
        return stem + " " + n
    }

    // Duplicates scene `index` as an independent scene: fresh item ids, the same transforms,
    // crop, filters, visibility, audio block, per-item transitions, vertical placements and
    // scene transition. Live captures become Clone sources (the model's rule), so a monitor or
    // camera is not opened twice; every item-level field stays independent, and the original is
    // not touched. The copy lands directly after the original and becomes the program scene.
    // Hotkeys are global Settings entries keyed by scene/source name, not Scene fields, so the
    // copy starts with no bindings of its own.
    //
    // The document is written in one `set_collection`, the same path the Vertical dock and the
    // OBS import use, because EngineBridge exposes no duplicate call (its scene CRUD predates
    // ferrous_engine_scene_duplicate_json and is another lane's file). Keep the id/Clone/name
    // rules in step with ferrous_core::SceneCollection::duplicate_scene_as; once the bridge gains
    // that invokable, this JS copy should be deleted in favour of it.
    // Returns the new index, or -1 when the collection could not be read or written.
    function duplicateSceneAt(index) {
        var doc = root.collectionDocument()
        if (doc === null || doc.scenes === undefined || !doc.scenes[index])
            return -1
        var source = doc.scenes[index]
        var copy = JSON.parse(JSON.stringify(source))
        if (copy.items === undefined || copy.items === null)
            copy.items = []

        // Item ids are collection-wide: the document validator refuses duplicates, and a
        // `clone` source points at the original item id.
        var used = ({})
        var maxId = 0
        for (var s = 0; s < doc.scenes.length; ++s) {
            var rows = doc.scenes[s].items || []
            for (var i = 0; i < rows.length; ++i) {
                var id = Number(rows[i].id)
                used[String(id)] = true
                if (id > maxId)
                    maxId = id
            }
        }
        var nextId = maxId + 1
        var remap = ({})
        // First pass: fresh ids and the live-capture -> Clone conversion.
        for (var j = 0; j < copy.items.length; ++j) {
            var item = copy.items[j]
            var old = Number(item.id)
            while (used[String(nextId)])
                ++nextId
            used[String(nextId)] = true
            item.id = nextId
            remap[String(old)] = nextId
            ++nextId
            var kind = (item.source !== undefined && item.source !== null)
                       ? String(item.source.kind) : ""
            if (root.liveSourceKinds.indexOf(kind) >= 0) {
                item.source = ({ "kind": "clone", "source": old })
                item.audio_muted = true
            }
        }
        // Second pass: group members follow the copy's ids (the group itself may be anywhere
        // in the draw list, so this cannot be done in the first pass).
        for (var p = 0; p < copy.items.length; ++p) {
            var member = copy.items[p]
            if (member.parent !== undefined && member.parent !== null) {
                var mappedParent = remap[String(Number(member.parent))]
                if (mappedParent !== undefined)
                    member.parent = mappedParent
                else
                    member.parent = null
            }
        }
        if (copy.vertical !== undefined && copy.vertical !== null) {
            for (var v = 0; v < copy.vertical.length; ++v) {
                var placement = copy.vertical[v]
                var mapped = remap[String(Number(placement.item_id))]
                if (mapped !== undefined)
                    placement.item_id = mapped
            }
        }
        copy.name = root.copySceneName(doc, String(source.name))
        doc.scenes.splice(index + 1, 0, copy)
        doc.current = index + 1
        if (doc.next_id !== undefined && doc.next_id !== null
                && Number(doc.next_id) < nextId)
            doc.next_id = nextId
        if (!engineBridge.setCollectionJson(JSON.stringify(doc)))
            return -1
        // The write already moved the program (doc.current). Mirror it in the panel without a
        // second mutation: `selectScene` would call set_active on a collection that is current.
        root.selectedIndex = index + 1
        root.selectedScene = copy.name
        if (scenes.count > 0) {
            scenes.currentIndex = index + 1
            scenes.positionViewAtIndex(index + 1, GridView.Contain)
        }
        root.sceneActivated(copy.name)
        Accessible.announce(qsTr("%1 duplicated as %2").arg(String(source.name))
                                .arg(copy.name), Accessible.Polite)
        return index + 1
    }

    function removeSelected() {
        if (engineBridge.scenes.length <= 1 || root.selectedIndex < 0)
            return
        const name = root.selectedScene
        engineBridge.removeScene(root.selectedIndex)
        const next = Math.max(0, Math.min(root.selectedIndex, engineBridge.scenes.length - 1))
        root.selectScene(next)
        if (name !== root.selectedScene)
            root.sceneActivated(root.selectedScene)
    }

    function beginRenameSelected() {
        if (root.selectedIndex < 0 || root.selectedIndex >= engineBridge.scenes.length)
            return
        renameDialog.openFor("Rename scene", root.selectedScene,
                             "Scene indices are the engine list positions; renaming keeps the scene live.")
    }

    function beginRenameAt(index) {
        root.selectScene(index)
        root.beginRenameSelected()
    }

    // ----------------------------------------------------- scene transition
    // Task A: the collection default and per-scene override both live in the
    // engine's scene collection JSON, not in the settings schema.
    function collectionDocument() {
        try {
            return JSON.parse(engineBridge.collectionJson)
        } catch (error) {
            return null
        }
    }

    function collectionTransitionValue() {
        var doc = collectionDocument()
        if (doc !== null && doc.transition !== undefined && doc.transition !== null)
            return doc.transition
        return ({ "kind": { "kind": "fade" }, "duration_ms": 300 })
    }

    function sceneTransitionAt(index) {
        var doc = collectionDocument()
        if (doc === null || doc.scenes === undefined || !doc.scenes[index])
            return null
        var value = doc.scenes[index].transition
        return value === undefined || value === null ? null : value
    }

    // The eight kinds ferrous-render implements, labelled as TransitionEditor
    // labels them (that editor owns the picker; the card only reads the value).
    readonly property var transitionKinds: [
        { id: "cut", label: "Cut" },
        { id: "fade", label: "Fade" },
        { id: "fade_to_color", label: "Fade to Color" },
        { id: "swipe", label: "Swipe" },
        { id: "slide", label: "Slide" },
        { id: "stinger", label: "Stinger" },
        { id: "matte", label: "Track Matte" },
        { id: "luma", label: "Luma Wipe" }
    ]

    function transitionKindLabel(id) {
        for (var i = 0; i < root.transitionKinds.length; ++i) {
            if (root.transitionKinds[i].id === id)
                return root.transitionKinds[i].label
        }
        return id
    }

    // "Fade · 300 ms", the editor's own summary form; a cut carries no duration.
    function transitionSummary(value) {
        var t = (value !== undefined && value !== null)
                ? value
                : ({ "kind": { "kind": "fade" }, "duration_ms": 300 })
        var kind = (t.kind !== undefined && t.kind !== null)
                   ? t.kind : ({ "kind": "fade" })
        var id = kind.kind !== undefined ? kind.kind : "fade"
        var ms = t.duration_ms !== undefined ? t.duration_ms : 300
        return root.transitionKindLabel(id) + (id === "cut" ? "" : " · " + ms + " ms")
    }

    // One parse per collection change: the card's summary, the per-scene
    // override flag and the vertical-plan tag all come from the same document.
    function refreshSceneFacts() {
        var doc = root.collectionDocument()
        var docScenes = (doc !== null && doc.scenes !== undefined) ? doc.scenes : []
        var fallback = (doc !== null && doc.transition !== undefined
                        && doc.transition !== null)
                       ? doc.transition : ({ "kind": { "kind": "fade" },
                                            "duration_ms": 300 })
        var list = []
        var count = engineBridge.scenes.length
        for (var i = 0; i < count; ++i) {
            var scene = docScenes[i]
            var override = scene !== undefined && scene !== null
                           && scene.transition !== undefined
                           && scene.transition !== null
            var vertical = scene !== undefined && scene !== null
                           && scene.vertical !== undefined
                           && scene.vertical !== null
                           && scene.vertical.length > 0
            list.push({ summary: root.transitionSummary(override ? scene.transition
                                                                : fallback),
                        override: override,
                        vertical: vertical })
        }
        root.sceneFacts = list
        root.collectionTransition = root.transitionSummary(fallback)
    }

    function sceneFactsAt(index) {
        return (index >= 0 && index < root.sceneFacts.length)
               ? root.sceneFacts[index] : null
    }

    // The card's value: what the next switch of the selected scene will use.
    readonly property var selectedFacts: root.sceneFactsAt(root.selectedIndex)
    readonly property string transitionText: root.selectedFacts === null
                                             ? ""
                                             : ("" + root.selectedFacts.summary
                                                + (root.selectedFacts.override
                                                   ? qsTr(" · scene") : ""))
    readonly property string transitionTooltip: root.selectedFacts === null
                                                ? ""
                                                : qsTr("%1\nCollection default: %2")
                                                  .arg(root.selectedFacts.override
                                                       ? qsTr("This scene overrides the collection default.")
                                                       : qsTr("This scene follows the collection default."))
                                                  .arg(root.collectionTransition)

    // "V" when the scene has a vertical plan in the collection, "" otherwise.
    // BOTH has no data behind it: the collection records per-item vertical
    // placements, not a scene-level canvas membership.
    function canvasTagFor(index) {
        var facts = root.sceneFactsAt(index)
        return facts !== null && facts.vertical ? "V" : ""
    }

    // 0 = no drop here, -1 = insert before this tile, 1 = insert after it.
    function dropEdgeFor(index) {
        if (root.dragFrom < 0 || root.dropIndex < 0
                || root.dragFrom === root.dropIndex || index !== root.dropIndex)
            return 0
        return root.dragFrom < root.dropIndex ? 1 : -1
    }

    function openSceneTransition(index) {
        if (index < 0 || index >= engineBridge.scenes.length)
            return
        root.selectScene(index)
        transitionDialog.openFor(index, engineBridge.scenes[index].name,
                                 root.sceneTransitionAt(index),
                                 root.collectionTransitionValue())
    }

    // --verify helpers: drive the same entry points the UI uses.
    function closeSceneTransition() {
        transitionDialog.close()
    }

    function closeRename() {
        renameDialog.close()
    }

    readonly property bool transitionDialogOpen: transitionDialog.visible

    function openSceneTransitionForVerify(index, value) {
        openSceneTransition(index)
        return transitionDialog.setForVerify(false, value)
    }

    function applySceneTransitionForVerify(index, useDefault, value) {
        return transitionDialog.setForVerify(useDefault, value)
    }

    function applyRename(name) {
        engineBridge.renameScene(root.selectedIndex, name)
        if (root.selectedIndex < engineBridge.scenes.length) {
            root.selectedScene = engineBridge.scenes[root.selectedIndex].name
            root.sceneActivated(root.selectedScene)
        }
        renameDialog.close()
    }

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    // The mockup's Scenes header (ui-studio-v4.html:180): "+" then the search
    // lens, right-aligned. Registered with the title bar (DockActions) so the
    // dock has ONE 30 px header, not a title bar plus a rail row.
    Component {
        id: headerActions

        Row {
            spacing: Theme.space1

            DockHeaderKey {
                iconName: "plus"
                label: qsTr("Add scene")
                onTriggered: root.addSceneNow()
            }

            DockHeaderKey {
                iconName: "search"
                label: qsTr("Search scenes")
                onTriggered: root.paletteRequested()
            }
        }
    }

    Component.onDestruction: DockActions.unregister("Scenes")

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        ColumnLayout {
            Layout.fillWidth: true
            // The grid sizes to its rows; the card below follows it. Slack in a
            // tall dock stays under the card, as in the mockup.
            Layout.fillHeight: false
            // The mockup's 8 px grid padding (`.tiles{padding:8px}`): the tiles'
            // gutters live inside their cells, so this margin is the only inset.
            Layout.leftMargin: Theme.space3
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space3
            Layout.bottomMargin: Theme.space3
            spacing: Theme.space3

            GridView {
                id: scenes
                Layout.fillWidth: true
                // Content height, not fill: the TRANSITION card follows the
                // tiles instead of being pinned to the dock bottom.
                Layout.fillHeight: false
                Layout.preferredHeight: Math.max(cellHeight, contentHeight)
                visible: engineBridge.scenes.length > 0
                clip: true
                // GridView has no `spacing`: the gutter lives inside each cell,
                // so the grid can never be one gutter wider than its viewport.
                // GridView derives its column count from this. cellWidth must
                // stay width/columns (2 columns); a wider cell collapses the
                // grid to one column. The 7 px gutter lives in the tile inset.
                cellWidth: Math.floor(width / root.gridColumns)
                cellHeight: root.tileCellHeight
                model: root.gridModel
                boundsBehavior: Flickable.StopAtBounds

                // Keyboard: the grid is the Tab stop and the selection surface.
                // Arrows are handled in root.handleListKey (they select),
                // keyNavigationEnabled covers anything else. The grid does not
                // grab focus at construction (the audit's "four docks claim
                // focus" bug).
                activeFocusOnTab: true
                keyNavigationEnabled: true
                Keys.onPressed: function (event) { root.handleListKey(event) }
                Accessible.role: Accessible.List
                Accessible.name: qsTr("Scenes, %1 items").arg(engineBridge.scenes.length)

                delegate: Item {
                    id: gridCell
                    required property int index
                    required property var modelData

                    readonly property bool isAdd: modelData !== undefined
                                                  && modelData !== null
                                                  && modelData.add === true
                    width: scenes.cellWidth
                    height: scenes.cellHeight

                    SceneRow {
                        anchors.fill: parent
                        visible: !gridCell.isAdd
                        tile: true
                        label: gridCell.isAdd ? ""
                                              : (modelData.name !== undefined ? modelData.name : "")
                        meta: gridCell.isAdd ? ""
                                             : (modelData.active ? "LIVE"
                                                                 : ((modelData.sourceCount || 0) + " src"))
                        sourceCount: gridCell.isAdd ? 0 : (modelData.sourceCount || 0)
                        canvasTag: gridCell.isAdd ? "" : root.canvasTagFor(index)
                        variant: index % 3
                        live: !gridCell.isAdd && modelData.active === true
                        selected: !gridCell.isAdd && index === root.selectedIndex
                        // 2 px ring only for keyboard focus: a mouse selection keeps
                        // the accent border and the wash.
                        keyboardCurrent: scenes.currentIndex === index
                                         && scenes.activeFocus
                        rowIndex: index
                        rowCount: engineBridge.scenes.length
                        columnCount: root.gridColumns
                        cellWidth: scenes.cellWidth
                        cellHeight: scenes.cellHeight
                        gutter: root.tileGutter
                        thumbHeight: root.tileThumbHeight
                        nameHeight: root.tileNameHeight
                        dropEdge: gridCell.isAdd ? 0 : root.dropEdgeFor(index)
                        onClicked: {
                            if (gridCell.isAdd)
                                return
                            scenes.forceActiveFocus()
                            root.selectScene(index)
                        }
                        onDoubleClicked: if (!gridCell.isAdd) root.beginRenameAt(index)
                        onContextRequested: function (x, y) {
                            if (gridCell.isAdd)
                                return
                            root.contextIndex = index
                            const p = mapToItem(root, x, y)
                            sceneMenu.x = Math.max(0, Math.min(p.x, root.width - sceneMenu.width))
                            sceneMenu.y = Math.max(0, Math.min(p.y, root.height - sceneMenu.height))
                            sceneMenu.open()
                        }
                        onDragMoved: function (from, to) {
                            root.dragFrom = from
                            root.dropIndex = to
                        }
                        onDragCommitted: function (from, to) {
                            root.dragFrom = -1
                            root.dropIndex = -1
                            engineBridge.moveScene(from, to)
                            root.selectedIndex = engineBridge.activeScene
                            root.selectedScene = engineBridge.activeSceneName
                        }
                    }

                    // The mockup's "+" tile: the next cell in the same grid.
                    Rectangle {
                        id: addTile
                        visible: gridCell.isAdd
                        x: 0
                        y: 0
                        width: Math.max(0, scenes.cellWidth - root.tileGutter)
                        height: Math.max(0, scenes.cellHeight - root.tileGutter)
                        radius: Theme.radiusControl
                        color: addHover.hovered ? Theme.hover : "transparent"
                        border.width: Theme.borderWidth
                        border.color: addHover.hovered ? Theme.hoverBorder : Theme.border

                        HoverHandler { id: addHover }

                        // The "+" is a sheet icon; the tile's MouseArea carries
                        // the name, so the glyph stays decorative.
                        Icon {
                            anchors.centerIn: parent
                            name: "plus"
                            size: Theme.iconMd
                            color: addHover.hovered ? Theme.text : Theme.faint
                            tinted: true
                        }

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("Add scene")

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.addSceneNow()
                        }
                    }
                }
            }

            // Empty / loading / engine-off state (C07): title, body and one real
            // action. `busy` is the bridge's own "starting"/"applying" phase, so
            // a slow boot reads as "Starting the engine…" instead of the false
            // failure "The engine is not running".
            FerrousEmptyState {
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.scenes.length === 0
                // The public argument stays a glyph; FerrousEmptyState maps this
                // code point to the sheet's "scene" icon internally.
                glyph: "\uE8A5"
                busy: engineBridge.busy
                title: engineBridge.busy ? qsTr("Starting the engine…")
                     : engineBridge.state === "failed" ? qsTr("The engine could not start")
                     : engineBridge.loaded ? qsTr("No scenes yet")
                     : qsTr("The engine is not running")
                body: engineBridge.busy
                      ? qsTr("Scenes and sources appear as soon as the engine reports ready.")
                      : engineBridge.state === "failed"
                        ? qsTr("Diagnostics carries the engine's own error and the log path.")
                        : engineBridge.loaded
                          ? qsTr("Scenes are what you switch live. Start with a blank one.")
                          : qsTr("Scenes and sources load when ferrous_ffi.dll is available.")
                primaryText: engineBridge.busy ? ""
                             : engineBridge.loaded && engineBridge.state !== "failed"
                               ? qsTr("New scene") : qsTr("Re-scan")
                secondaryText: engineBridge.busy ? "" : qsTr("Diagnostics")
                onPrimaryClicked: {
                    if (engineBridge.loaded && engineBridge.state !== "failed")
                        root.addSceneNow()
                    else
                        engineBridge.probe()
                }
                onSecondaryClicked: root.dockCommand("diagnostics")
            }

            // Transition card: the mockup's `.trans` block (ui-studio-v4.html:66-68,187-190),
            // under the grid in the same 8 px inset: row 1 is the TRANSITION kicker and the
            // collection summary, row 2 the ghost Configure and the primary Transition keys.
            // The primary "Transition" (switch now with the collection transition) has no ABI —
            // there is no set_program-with-transition — so it is present but disabled (owner D1).
            Rectangle {
                id: transitionCard
                Layout.fillWidth: true
                implicitHeight: cardColumn.implicitHeight + 2 * Theme.space3
                visible: engineBridge.scenes.length > 0
                radius: Theme.radiusControl
                color: Theme.surface
                border.width: Theme.borderWidth
                border.color: Theme.border

                ColumnLayout {
                    id: cardColumn
                    anchors.fill: parent
                    anchors.margins: Theme.space3
                    spacing: Theme.space1 + Theme.space2   // mockup `.trans .l+.l{margin-top:6px}`

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Text {
                            text: qsTr("TRANSITION")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.weight: Font.DemiBold
                            font.letterSpacing: 1
                        }

                        Text {
                            Layout.fillWidth: true
                            horizontalAlignment: Text.AlignRight
                            text: root.transitionText
                            elide: Text.ElideRight
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontTable

                            HoverHandler { id: valueHover }

                            FerrousToolTip {
                                text: root.transitionTooltip
                                shown: valueHover.hovered
                                                && root.transitionTooltip !== ""
                            }
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        FerrousButton {
                            Layout.fillWidth: true
                            text: qsTr("Configure")
                            compact: true
                            ghost: true
                            implicitHeight: Theme.scaled(22)
                            Accessible.name: qsTr("Configure transition…")
                            enabled: root.selectedIndex >= 0
                                     && root.selectedIndex < engineBridge.scenes.length
                            onClicked: root.openSceneTransition(root.selectedIndex)
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: qsTr("Transition")
                            compact: true
                            accent: true
                            implicitHeight: Theme.scaled(22)
                            // Owner D1: present and disabled — the engine has no
                            // switch-with-transition call, and a live key would be a
                            // control that cannot do what it says.
                            enabled: false
                            Accessible.name: qsTr("Transition to the selected scene")
                            Accessible.description: qsTr("Needs Studio Mode: the engine has no switch-with-transition call yet")
                            FerrousToolTip {
                                text: qsTr("Needs Studio Mode: the engine has no switch-with-transition call yet")
                                shown: parent.hovered
                            }
                        }
                    }
                }
            }
        }
    }

    // Scene context menu: rename, the per-scene transition override, remove.
    FerrousMenu {
        id: sceneMenu
        width: 220

        FerrousMenuItem {
            text: qsTr("Rename scene")
            enabled: root.contextIndex >= 0
            onTriggered: root.beginRenameAt(root.contextIndex)
        }

        FerrousMenuItem {
            text: qsTr("Duplicate scene")
            enabled: root.contextIndex >= 0
            onTriggered: root.duplicateSceneAt(root.contextIndex)
        }

        FerrousMenuItem {
            text: qsTr("Scene transition…")
            enabled: root.contextIndex >= 0
            onTriggered: root.openSceneTransition(root.contextIndex)
        }

        FerrousMenuItem {
            text: qsTr("Move up")
            enabled: root.contextIndex > 0
            onTriggered: {
                root.selectScene(root.contextIndex)
                root.moveSelectedBy(-1)
            }
        }

        FerrousMenuItem {
            text: qsTr("Move down")
            enabled: root.contextIndex >= 0 && root.contextIndex < engineBridge.scenes.length - 1
            onTriggered: {
                root.selectScene(root.contextIndex)
                root.moveSelectedBy(1)
            }
        }

        FerrousMenuRule { }

        FerrousMenuItem {
            text: qsTr("Remove scene")
            enabled: root.contextIndex >= 0 && engineBridge.scenes.length > 1
            onTriggered: {
                if (root.contextIndex >= 0) {
                    root.selectScene(root.contextIndex)
                    root.removeSelected()
                }
            }
        }
    }

    SceneTransitionDialog {
        id: transitionDialog
    }

    RenameDialog {
        id: renameDialog
        heading: "Rename scene"
        onSubmitted: function (name) { root.applyRename(name) }
    }

    // Keyboard selection is mirrored into the grid when it changes from
    // outside (add/remove, engine collection refresh). The equality guard keeps
    // the arrow-key path (grid -> root) from looping.
    onSelectedIndexChanged: {
        if (scenes.currentIndex !== root.selectedIndex)
            scenes.currentIndex = root.selectedIndex
    }

    Component.onCompleted: {
        DockActions.register("Scenes", headerActions)
        root.selectedIndex = engineBridge.activeScene
        root.selectedScene = engineBridge.activeSceneName
        root.refreshSceneFacts()
    }

    Connections {
        target: engineBridge
        function onCollectionChanged() {
            if (root.selectedIndex >= engineBridge.scenes.length)
                root.selectedIndex = Math.max(0, engineBridge.scenes.length - 1)
            if (engineBridge.activeScene >= 0
                    && engineBridge.activeScene < engineBridge.scenes.length) {
                root.selectedScene = engineBridge.scenes[engineBridge.activeScene].name
            }
            // A collection rebuild resets the view's currentIndex; put the
            // cursor back on the selected tile (never re-select from here).
            if (scenes.currentIndex !== root.selectedIndex)
                scenes.currentIndex = root.selectedIndex
            root.dragFrom = -1
            root.dropIndex = -1
            root.refreshSceneFacts()
        }
    }
}
