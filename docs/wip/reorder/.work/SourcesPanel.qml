import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Engine-backed Sources dock for the active scene. The list model is EngineBridge.sourceRows: the
// scene's flat item list in tree order (a group, then its members) with the members of a collapsed
// group already removed by the bridge, so selection and keyboard navigation can only land on a row
// that is on screen. Each row still carries its engine list position as `index` (what moveSource
// takes). Every interaction maps to a source FFI call: addSourceJson, rename/update, set_visible,
// move, remove and set_parent (drop on a group). Reorder is the grip drag or Ctrl+Up/Down
// (Ctrl+Home/End to the ends of a group); both end in commitDrop().
Rectangle {
    id: root

    property real selectedSourceId: -1

    // The selected source's filter chain, listed under the list the way OBS does it. Parsed from
    // the source's own config, so this is what the engine will actually run - not a copy that can
    // drift. `video_filters`/`audio_filters` are arrays of { enabled, kind, ... }.
    property var filterRows: []

    readonly property string selectedLabel:
        root.selectedIndex >= 0 && root.selectedIndex < root.rows.length
        ? String(root.rows[root.selectedIndex].name !== undefined ? root.rows[root.selectedIndex].name : "")
        : ""

    onSelectedSourceIdChanged: root.refreshFilters()
    onVisibleChanged: if (visible) root.refreshFilters()

    function filterName(kind) {
        const text = String(kind).replace(/_/g, " ")
        return text.replace(/\b[a-z]/g, function (c) { return c.toUpperCase() })
    }

    function refreshFilters() {
        if (root.selectedSourceId < 0) {
            root.filterRows = []
            return
        }
        var rows = []
        try {
            const doc = JSON.parse(engineBridge.sourceConfig(Number(root.selectedSourceId)))
            const lists = [doc.video_filters, doc.audio_filters]
            for (var l = 0; l < lists.length; ++l) {
                const list = lists[l]
                if (list === undefined || list === null)
                    continue
                for (var i = 0; i < list.length; ++i) {
                    const entry = list[i]
                    rows.push({
                        name: root.filterName(entry.kind !== undefined ? entry.kind : "filter"),
                        on: entry.enabled === true
                    })
                }
            }
        } catch (e) {
            rows = []
        }
        root.filterRows = rows
    }
    // Index into `rows` (the visible tree), not into the engine's flat list.
    property int selectedIndex: -1
    // The visible tree rows; the single place the panel reads them from.
    readonly property var rows: engineBridge.sourceRows
    // Ctrl+click multi-selection (ids), used by Group selected. The current row is always part of
    // the effective set (`groupTargets()`), so a plain selection groups just that source.
    property var multiIds: []
    // Drag feedback: the row being dragged and the row it currently hovers.
    property int dragFrom: -1
    property int dragTo: -1
    // The engine's refusal text for the last group/drop action, shown inline until the next one.
    property string actionError: ""

    // Dock chrome (C03): KDDW owns the title; the guest draws the 28 px rail.
    property bool dockActive: false
    signal dockCommand(string command)

    // Keyboard surface: the ListView owns focus and arrow navigation. Also
    // read by the --verify a11y cases.
    property alias listView: sources
    // --verify reaches the grouped Add Source popup through this alias.
    property alias addMenu: addMenu

    signal sourceSelected(real sourceId)
    // A catalog kind whose default cannot start: the shell opens the editor in create mode.
    signal createSourceRequested(string kind)

    // Up/Down are handled here (and accepted) for the same reason as the Scenes
    // list: a collection rebuild resets ListView.currentIndex, so selection is
    // driven by the key handler, not by onCurrentIndexChanged.
    // keyNavigationEnabled stays on for any key this handler does not consume.
    function moveSelection(delta) {
        if (sources.count === 0)
            return
        const from = sources.currentIndex < 0 ? 0 : sources.currentIndex
        sources.currentIndex = Math.max(0, Math.min(sources.count - 1, from + delta))
        root.selectIndex(sources.currentIndex)
    }

    // Left collapses an expanded group (or jumps to the parent group); Right expands a collapsed
    // group (or steps into its first member).
    function collapseKey(expand) {
        const row = root.selectedRow()
        if (row === null)
            return false
        if (expand) {
            if (row.isGroup && row.collapsed) {
                engineBridge.setSourceCollapsed(Number(row.id), false)
                return true
            }
            if (row.isGroup && row.childCount > 0) {
                root.moveSelection(1)
                return true
            }
            return false
        }
        if (row.isGroup && !row.collapsed && row.childCount > 0) {
            engineBridge.setSourceCollapsed(Number(row.id), true)
            return true
        }
        if (Number(row.parent) !== 0) {
            root.selectId(Number(row.parent))
            return true
        }
        return false
    }

    function selectedRow() {
        return root.selectedIndex >= 0 && root.selectedIndex < root.rows.length
               ? root.rows[root.selectedIndex] : null
    }

    // ---- Keyboard reorder -----------------------------------------------------------------
    // Ctrl+Up/Down move the current row one position among its siblings; Ctrl+Home/End send it
    // to the first/last sibling. "Sibling" means "same parent": the tree can only express a
    // move between rows that share a parent, so a keyboard move never re-parents (a drop onto
    // a group row still does). The commit is commitDrop(), the drag path's own commit, with
    // only the drop-onto-a-group branch switched off.
    function siblingIndex(direction) {
        const row = root.selectedRow()
        if (row === null)
            return -1
        const parent = Number(row.parent)
        for (let at = root.selectedIndex + direction; at >= 0 && at < root.rows.length;
                at += direction) {
            if (Number(root.rows[at].parent) === parent)
                return at
        }
        return -1
    }

    function siblingEdge(last) {
        const row = root.selectedRow()
        if (row === null)
            return -1
        const parent = Number(row.parent)
        if (last) {
            for (let at = root.rows.length - 1; at >= 0; --at) {
                if (Number(root.rows[at].parent) === parent)
                    return at
            }
        } else {
            for (let at = 0; at < root.rows.length; ++at) {
                if (Number(root.rows[at].parent) === parent)
                    return at
            }
        }
        return -1
    }

    function moveSelectedTo(target) {
        const row = root.selectedRow()
        // A locked row does not reorder, exactly like its grip (SourceRow.qml:230) and the
        // engine's own lock rule; it stays selectable so it can be unlocked.
        if (row === null || row.locked === true)
            return false
        if (target < 0 || target >= root.rows.length || target === root.selectedIndex)
            return false
        if (Number(root.rows[target].parent) !== Number(row.parent))
            return false
        const ok = root.commitDrop(root.selectedIndex, target, false)
        // Ctrl+End from the top of a long list must not move a row out of sight.
        if (ok)
            sources.positionViewAtIndex(root.selectedIndex, ListView.Contain)
        return ok
    }

    function moveSelected(direction) {
        return root.moveSelectedTo(root.siblingIndex(direction))
    }

    function moveSelectedToEdge(last) {
        return root.moveSelectedTo(root.siblingEdge(last))
    }

    function handleListKey(event) {
        // Ctrl+Up/Down reorder the current source, Ctrl+Home/End send it to the ends of its
        // group. Checked before the plain arrows/Home/End so the selection step below cannot
        // eat them; the plain keys keep their navigation meaning.
        if (event.key === Qt.Key_Up && (event.modifiers & Qt.ControlModifier)) {
            root.moveSelected(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Down && (event.modifiers & Qt.ControlModifier)) {
            root.moveSelected(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Home && (event.modifiers & Qt.ControlModifier)) {
            root.moveSelectedToEdge(false)
            event.accepted = true
        } else if (event.key === Qt.Key_End && (event.modifiers & Qt.ControlModifier)) {
            root.moveSelectedToEdge(true)
            event.accepted = true
        } else if (event.key === Qt.Key_Down) {
            root.moveSelection(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Up) {
            root.moveSelection(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Home) {
            sources.currentIndex = 0
            root.selectIndex(0)
            event.accepted = true
        } else if (event.key === Qt.Key_End) {
            sources.currentIndex = sources.count - 1
            root.selectIndex(sources.currentIndex)
            event.accepted = true
        } else if (event.key === Qt.Key_Left || event.key === Qt.Key_Right) {
            event.accepted = root.collapseKey(event.key === Qt.Key_Right)
        } else if (event.key === Qt.Key_G && (event.modifiers & Qt.ControlModifier)) {
            if (event.modifiers & Qt.ShiftModifier)
                root.ungroupSelected()
            else
                root.groupSelected()
            event.accepted = true
        } else if (event.key === Qt.Key_F2 || event.key === Qt.Key_Return
                || event.key === Qt.Key_Enter) {
            root.beginRenameSelected()
            event.accepted = true
        } else if (event.key === Qt.Key_Delete) {
            root.removeSelected()
            event.accepted = true
        } else if (event.key === Qt.Key_Space) {
            root.toggleSelectedVisibility()
            event.accepted = true
        }
    }

    // --verify helper: move the current row exactly as an arrow key does.
    function stepSelection(delta) {
        root.moveSelection(delta)
        return sources.currentIndex
    }

    function focusList(reason) {
        sources.forceActiveFocus(reason === undefined ? Qt.TabFocusReason : reason)
        return sources.activeFocus
    }

    function indexOfId(id) {
        for (let i = 0; i < root.rows.length; ++i) {
            if (Number(root.rows[i].id) === Number(id))
                return i
        }
        return -1
    }

    // Position in the engine's flat list (what moveSource takes), -1 when the id is not in the scene.
    function engineIndexOf(id) {
        const all = engineBridge.sources
        for (let i = 0; i < all.length; ++i) {
            if (Number(all[i].id) === Number(id))
                return i
        }
        return -1
    }

    function selectIndex(index) {
        root.multiIds = []
        root.actionError = ""
        if (index < 0 || index >= root.rows.length) {
            root.selectedIndex = -1
            root.sourceSelected(-1)
            return
        }
        root.selectedIndex = index
        root.sourceSelected(Number(root.rows[index].id))
    }

    // ---- Groups ---------------------------------------------------------------------------

    // Ctrl+click: add or remove a row from the set Group selected acts on.
    function toggleMulti(index) {
        if (index < 0 || index >= root.rows.length)
            return
        const id = Number(root.rows[index].id)
        const next = root.multiIds.slice()
        const at = next.indexOf(id)
        if (at >= 0)
            next.splice(at, 1)
        else
            next.push(id)
        // The current row is implicit; seed it so the first Ctrl+click adds to it.
        if (root.selectedSourceId >= 0 && next.indexOf(Number(root.selectedSourceId)) < 0
                && root.multiIds.length === 0)
            next.push(Number(root.selectedSourceId))
        root.multiIds = next
    }

    function groupTargets() {
        if (root.multiIds.length > 0)
            return root.multiIds.slice()
        return root.selectedSourceId >= 0 ? [Number(root.selectedSourceId)] : []
    }

    function showRefusal(ok) {
        root.actionError = ok ? "" : engineBridge.lastError
        return ok
    }

    function groupSelected() {
        const ids = root.groupTargets()
        if (ids.length === 0)
            return false
        const ok = root.showRefusal(engineBridge.groupSources(ids))
        if (ok && engineBridge.lastGroupId > 0)
            root.selectId(Number(engineBridge.lastGroupId))
        return ok
    }

    function newEmptyGroup() {
        const canvas = engineBridge.canvasSize()
        const ok = root.showRefusal(engineBridge.addGroup(canvas.width / 2, canvas.height / 2))
        if (ok && root.rows.length > 0) {
            // The new group is the last item of the flat list and is top level: the last tree row.
            root.selectIndex(root.rows.length - 1)
        }
        return ok
    }

    function ungroupSelected() {
        const row = root.selectedRow()
        if (row === null || row.isGroup !== true)
            return false
        const id = Number(row.id)
        const ok = root.showRefusal(engineBridge.ungroupSource(id))
        if (ok)
            root.selectIndex(Math.min(root.selectedIndex, root.rows.length - 1))
        return ok
    }

    // What a drop of `from` onto `to` (indices into `rows`) means:
    //   - onto a group row: move into that group, placement kept on screen;
    //   - onto any other row: take that row's parent (top level when it is top level) and its
    //     place in the list, i.e. the existing reorder.
    // `intoGroups` is false for the keyboard reorder (Ctrl+Up/Down): a key press moves the row
    // past a group instead of into it, so a keyboard move can never re-parent. The drag path
    // omits the argument and keeps the drop-onto-a-group behaviour.
    // Returns {kind: "into"|"above"|"below"|"none"} so the rows can show it while dragging.
    function dropKind(from, to) {
        if (from < 0 || to < 0 || from === to || from >= root.rows.length || to >= root.rows.length)
            return "none"
        const target = root.rows[to]
        if (target.isGroup === true)
            return "into"
        return to < from ? "above" : "below"
    }

    function commitDrop(from, to, intoGroups) {
        const source = root.rows[from]
        const target = root.rows[to]
        const id = Number(source.id)
        root.actionError = ""
        let ok = true
        if (target.isGroup === true && intoGroups !== false) {
            // Dropping a member onto its own group is a no-op; anything else re-parents.
            if (Number(source.parent) !== Number(target.id))
                ok = engineBridge.setSourceParent(id, Number(target.id), true)
        } else {
            const wanted = Number(target.parent)
            if (Number(source.parent) !== wanted)
                ok = engineBridge.setSourceParent(id, wanted, true)
            if (ok)
                ok = engineBridge.moveSource(id, root.engineIndexOf(Number(target.id)))
        }
        root.showRefusal(ok)
        // A refused drop leaves the engine untouched; keep the selection on the dragged row.
        root.selectedIndex = root.indexOfId(id)
        root.sourceSelected(id)
        return ok
    }

    function selectId(id) {
        root.selectIndex(root.indexOfId(id))
    }

    function addSourceKind(kind) {
        const before = engineBridge.sources.length
        engineBridge.addSourceKind(kind)
        if (engineBridge.sources.length > before)
            root.selectIndex(root.rows.length - 1)
    }

    function openAddMenu() {
        addMenu.rebuild()
        // The popup is parented to this panel, so its x/y are panel-relative; decide the room
        // above/below in window coordinates and place it wholly on screen. It may extend to the
        // right of a narrow dock (the rail only has room for icons).
        const point = rail.mapToItem(addMenu.parent, 0, rail.height + 2)
        const sceneY = addMenu.parent.mapToItem(null, 0, point.y).y
        const winHeight = Window.window ? Window.window.height : 900
        const winWidth = Window.window ? Window.window.width : 1456
        const below = winHeight - sceneY - 12
        const above = sceneY - rail.height - 12
        const openUp = below < 420 && above > below
        addMenu.width = Math.max(240, Math.min(340, winWidth - 24))
        addMenu.maxHeight = Math.min(500, Math.max(220, openUp ? above : below))
        addMenu.x = Theme.space3
        addMenu.y = openUp ? point.y - rail.height - addMenu.height - 4 : point.y
        addMenu.open()
    }

    // The per-row state chip: the engine's own error text wins, then the size.
    function stateFor(id) {
        const states = engineBridge.sourceStates
        for (let i = 0; i < states.length; ++i) {
            if (Number(states[i].id) === Number(id))
                return states[i]
        }
        return null
    }

    function stateText(id, synthetic) {
        const state = root.stateFor(id)
        if (synthetic === true)
            return "TEST"
        if (state === null)
            return ""
        // A plugin source's M1 status is the engine's text; the chip shows its classification.
        const statusKind = state.statusKind !== undefined ? String(state.statusKind) : ""
        if (statusKind === "restarting") {
            const text = String(state.error)
            const at = text.indexOf("attempt ")
            return at >= 0 ? "restarting " + text.substring(at + 8).split(")")[0] : "restarting"
        }
        if (statusKind === "start_error")
            return "error"
        if (statusKind !== "")
            return statusKind
        if (state.state === "error")
            return String(state.error).indexOf("not found") >= 0 ? "device not found" : "error"
        if (state.state === "live")
            return ""
        if (state.state === "opening")
            return "opening"
        return ""
    }

    function stateTone(id, synthetic) {
        if (synthetic === true)
            return "synthetic"
        const state = root.stateFor(id)
        if (state === null)
            return ""
        const statusKind = state.statusKind !== undefined ? String(state.statusKind) : ""
        if (statusKind !== "")
            return statusKind === "failed" ? "error" : statusKind
        return String(state.state)
    }

    // One poll for every row's size/error. Visible only: an idle dock does no work.
    Timer {
        interval: 1000
        repeat: true
        running: root.visible && engineBridge.ready
        onTriggered: engineBridge.refreshSourceStates()
    }

    function removeSelected() {
        if (root.selectedIndex < 0 || root.selectedIndex >= root.rows.length)
            return
        const row = root.rows[root.selectedIndex]
        const id = Number(row.id)
        // Removing a group removes its members (engine rule); the rail tooltip says so.
        engineBridge.removeSource(id)
        const next = Math.max(0, Math.min(root.selectedIndex, root.rows.length - 1))
        root.selectIndex(next)
    }

    function beginRenameSelected() {
        if (root.selectedIndex < 0 || root.selectedIndex >= root.rows.length)
            return
        renameDialog.openFor("Rename source",
                             root.rows[root.selectedIndex].name,
                             "Only the item name changes; its id, scene and transform stay put.")
    }

    function applyRename(name) {
        if (root.selectedIndex < 0 || root.selectedIndex >= root.rows.length)
            return
        const id = Number(root.rows[root.selectedIndex].id)
        engineBridge.renameSource(id, name)
        renameDialog.close()
    }

    function toggleSelectedVisibility() {
        if (root.selectedIndex < 0 || root.selectedIndex >= root.rows.length)
            return
        const source = root.rows[root.selectedIndex]
        engineBridge.setSourceVisible(Number(source.id), !source.visible)
    }

    // Add menu under the rail, clamped to the dock so a narrow panel never
    // overhangs (the old point.x - 150 put it off the right edge).
    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        DockRail {
            id: rail
            Layout.fillWidth: true
            active: root.dockActive
            label: engineBridge.sources.length === 1
                   ? qsTr("1 source")
                   : qsTr("%1 sources").arg(engineBridge.sources.length)
            detail: engineBridge.activeSceneName
            showAdd: true
            showRemove: true
            showEdit: true
            addTooltip: qsTr("Add source")
            removeTooltip: qsTr("Remove source")
            editTooltip: qsTr("Rename source")
            removeEnabled: engineBridge.sources.length > 0
            editEnabled: engineBridge.sources.length > 0
            onAddRequested: root.openAddMenu()
            onRemoveRequested: root.removeSelected()
            onEditRequested: root.beginRenameSelected()
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.bottomMargin: Theme.space3
            Layout.topMargin: Theme.space2
            spacing: Theme.space2

            ListView {
                id: sources
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.sources.length > 0
                clip: true
                spacing: Theme.space1
                model: root.rows
                boundsBehavior: Flickable.StopAtBounds

                // Keyboard: the list is the Tab stop; Up/Down/Home/End select
                // through root.handleListKey (same path a click uses). No
                // `focus: true`: the dock must not claim focus at construction.
                activeFocusOnTab: true
                keyNavigationEnabled: true
                Keys.onPressed: function (event) { root.handleListKey(event) }
                Accessible.role: Accessible.List
                Accessible.name: qsTr("Sources, %1 items").arg(engineBridge.sources.length)

                delegate: SourceRow {
                    id: rowItem
                    width: sources.width
                    sourceId: Number(modelData.id)
                    label: modelData.name !== undefined ? modelData.name : ""
                    kindLabel: modelData.kindLabel !== undefined ? modelData.kindLabel : ""
                    sourceVisible: modelData.visible === true
                    locked: modelData.locked === true
                    selected: Number(modelData.id) === Number(root.selectedSourceId)
                    keyboardCurrent: ListView.isCurrentItem && sources.activeFocus
                    rowIndex: index
                    rowCount: root.rows.length
                    depth: modelData.depth !== undefined ? Number(modelData.depth) : 0
                    isGroup: modelData.isGroup === true
                    childCount: modelData.childCount !== undefined ? Number(modelData.childCount) : 0
                    collapsed: modelData.collapsed === true
                    effectiveVisible: modelData.effectiveVisible !== false
                    multiSelected: root.multiIds.indexOf(Number(modelData.id)) >= 0
                    dropHint: root.dragFrom >= 0 && root.dragTo === index
                              ? root.dropKind(root.dragFrom, root.dragTo) : ""
                    stateText: root.stateText(Number(modelData.id), modelData.synthetic === true)
                    stateTone: root.stateTone(Number(modelData.id), modelData.synthetic === true)
                    stateDetail: {
                        const state = root.stateFor(Number(modelData.id))
                        return state !== null && state.error !== undefined ? String(state.error) : ""
                    }
                    onClicked: {
                        sources.forceActiveFocus()
                        root.selectIndex(index)
                    }
                    onDoubleClicked: {
                        root.selectIndex(index)
                        root.beginRenameSelected()
                    }
                    onLockToggled: engineBridge.setSourceLocked(Number(modelData.id), !(modelData.locked === true))
                    onVisibilityToggled: engineBridge.setSourceVisible(Number(modelData.id),
                                                                      !modelData.visible)
                    onCollapseToggled: engineBridge.setSourceCollapsed(Number(modelData.id),
                                                                       !modelData.collapsed)
                    onToggleSelected: root.toggleMulti(index)
                    onContextRequested: function (x, y) {
                        root.selectIndex(index)
                        rowMenu.openAt(rowItem, x, y)
                    }
                    onDragPreview: function (from, to) {
                        root.dragFrom = from === to ? -1 : from
                        root.dragTo = from === to ? -1 : to
                    }
                    onDragCommitted: function (from, to) {
                        root.dragFrom = -1
                        root.dragTo = -1
                        root.commitDrop(from, to)
                    }
                }
            }

            // Filters for the selected source: the chain, not a button to another dock.
            Column {
                Layout.fillWidth: true
                visible: root.filterRows.length > 0
                spacing: 0

                Rectangle { width: parent.width; height: 1; color: Theme.lineSoft }

                Item {
                    width: parent.width
                    height: 26
                    Text {
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Filters — %1").arg(root.selectedLabel)
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 0.8
                    }
                }

                Repeater {
                    model: root.filterRows
                    delegate: Item {
                        width: parent.width
                        height: 24
                        Text {
                            anchors.left: parent.left
                            anchors.verticalCenter: parent.verticalCenter
                            text: modelData.name
                            color: modelData.on ? Theme.text : Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                        }
                        Text {
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            text: modelData.on ? qsTr("on") : qsTr("off")
                            color: modelData.on ? Theme.muted : Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }
                }
            }
            // Empty / engine-off state (C07).
            FerrousEmptyState {
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.sources.length === 0
                glyph: "\uE8B7"
                title: engineBridge.loaded
                       ? qsTr("No sources in %1").arg(engineBridge.activeSceneName)
                       : qsTr("The engine is not running")
                body: engineBridge.loaded
                      ? qsTr("Add a display, a window or a test pattern to start building this scene.")
                      : qsTr("Scenes and sources load when ferrous_ffi.dll is available.")
                primaryText: engineBridge.loaded ? qsTr("Add source") : qsTr("Re-scan")
                onPrimaryClicked: {
                    if (engineBridge.loaded)
                        root.openAddMenu()
                    else
                        engineBridge.probe()
                }
            }

            // A refused group action or drop: the engine's own text, inline, until the next action.
            Text {
                Layout.fillWidth: true
                visible: root.actionError !== ""
                text: root.actionError
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                wrapMode: Text.WordWrap
                maximumLineCount: 3
                elide: Text.ElideRight
                Accessible.role: Accessible.AlertMessage
                Accessible.name: root.actionError
            }

            // One error line, and only when there is one (C15: no status run-on).
            Text {
                Layout.fillWidth: true
                visible: engineBridge.lastError !== "" && root.actionError === ""
                text: engineBridge.lastError
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }
        }
    }

    // Row context menu: Move up/down, Group / Ungroup / New empty group / Collapse. Built from
    // the shared button, no stock menu control; it opens at the pointer and closes on any pick
    // or outside click. Move runs the same functions the Ctrl+Up/Down keys call.
    Popup {
        id: rowMenu
        padding: Theme.space2
        modal: false
        focus: true
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
        width: 200

        function openAt(item, x, y) {
            const point = item.mapToItem(root, x, y)
            rowMenu.x = Math.max(Theme.space2, Math.min(root.width - rowMenu.width - Theme.space2,
                                                         point.x))
            rowMenu.y = Math.max(Theme.space2, Math.min(root.height - rowMenu.height - Theme.space2,
                                                         point.y))
            rowMenu.open()
        }

        readonly property var current: root.selectedRow()
        readonly property bool onGroup: current !== null && current.isGroup === true

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusSm
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space1

            // Reorder, discoverable and on the same commit as the keys. The menu opened on a
            // selected row (onContextRequested selects it), so `current` is the row that moves.
            FerrousButton {
                Layout.fillWidth: true
                text: qsTr("Move up (Ctrl+Up)")
                compact: true
                enabled: rowMenu.current !== null && rowMenu.current.locked !== true
                         && root.siblingIndex(-1) >= 0
                onClicked: {
                    rowMenu.close()
                    root.moveSelected(-1)
                }
            }
            FerrousButton {
                Layout.fillWidth: true
                text: qsTr("Move down (Ctrl+Down)")
                compact: true
                enabled: rowMenu.current !== null && rowMenu.current.locked !== true
                         && root.siblingIndex(1) >= 0
                onClicked: {
                    rowMenu.close()
                    root.moveSelected(1)
                }
            }

            FerrousButton {
                Layout.fillWidth: true
                text: root.multiIds.length > 1 ? qsTr("Group selected (%1)").arg(root.multiIds.length)
                                               : qsTr("Group selected")
                compact: true
                enabled: root.groupTargets().length > 0
                onClicked: {
                    rowMenu.close()
                    root.groupSelected()
                }
            }
            FerrousButton {
                Layout.fillWidth: true
                text: qsTr("Ungroup")
                compact: true
                enabled: rowMenu.onGroup
                onClicked: {
                    rowMenu.close()
                    root.ungroupSelected()
                }
            }
            FerrousButton {
                Layout.fillWidth: true
                text: qsTr("New empty group")
                compact: true
                onClicked: {
                    rowMenu.close()
                    root.newEmptyGroup()
                }
            }
            FerrousButton {
                Layout.fillWidth: true
                visible: rowMenu.onGroup
                text: rowMenu.current !== null && rowMenu.current.collapsed === true
                      ? qsTr("Expand") : qsTr("Collapse")
                compact: true
                onClicked: {
                    rowMenu.close()
                    engineBridge.setSourceCollapsed(Number(rowMenu.current.id),
                                                    !(rowMenu.current.collapsed === true))
                }
            }
        }
    }

    AddSourceMenu {
        id: addMenu
        onPickFirst: function (kind) { root.createSourceRequested(kind) }
        onSourceAdded: {
            if (root.rows.length > 0)
                root.selectIndex(root.rows.length - 1)
        }
    }

    RenameDialog {
        id: renameDialog
        heading: "Rename source"
        onSubmitted: function (name) { root.applyRename(name) }
    }

    // Mirror an outside selection change (add/remove, Properties pick) into the
    // list. Never selects from here, so a model rebuild cannot re-select row 0.
    onSelectedIndexChanged: {
        if (sources.currentIndex !== root.selectedIndex)
            sources.currentIndex = root.selectedIndex
    }

    Connections {
        target: engineBridge
        function onCollectionChanged() {
            if (root.selectedSourceId >= 0) {
                let found = root.indexOfId(root.selectedSourceId)
                if (found < 0) {
                    // Collapsing a group hides its members: the selection moves up to the
                    // collapsed group instead of pointing at a row that is no longer listed.
                    const all = engineBridge.sources
                    let walk = root.engineIndexOf(root.selectedSourceId)
                    for (let hops = 0; walk >= 0 && hops < 17 && found < 0; ++hops) {
                        const parentId = Number(all[walk].parent)
                        if (parentId === 0)
                            break
                        found = root.indexOfId(parentId)
                        walk = root.engineIndexOf(parentId)
                    }
                }
                if (found < 0) {
                    root.selectedIndex = -1
                    root.sourceSelected(-1)
                } else {
                    root.selectedIndex = found
                    if (Number(root.rows[found].id) !== Number(root.selectedSourceId))
                        root.sourceSelected(Number(root.rows[found].id))
                }
            }
            // Drop multi-selected ids that no longer exist.
            if (root.multiIds.length > 0) {
                const kept = root.multiIds.filter(function (id) { return root.engineIndexOf(id) >= 0 })
                if (kept.length !== root.multiIds.length)
                    root.multiIds = kept
            }
            // A rebuild resets ListView.currentIndex; restore the cursor.
            if (sources.currentIndex !== root.selectedIndex)
                sources.currentIndex = root.selectedIndex
        }
    }
}
