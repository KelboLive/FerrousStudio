import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Engine-backed Sources dock for the active scene. The list model is EngineBridge.sourceRows: the
// scene's flat item list in tree order (a group, then its members) with the members of a collapsed
// group already removed by the bridge, so selection and keyboard navigation can only land on a row
// that is on screen. Each row still carries its engine list position as `index` (what moveSource
// takes). Every interaction maps to a source FFI call: addSourceJson, rename/update, set_visible,
// set_locked, move, remove and set_parent (drop on a group).
//
// The body is the v4 dock (docs/mockups/ui-studio-v4.html): 30 px rows on one column grid, no gap
// between them, and the selected source's filter chain under the list as 26 px rows behind a
// "Filters" kicker with the count. The row owns its 12 px leading inset and 8 px trailing gap, so
// the list is not inset a second time here; the filter section pads itself with the same 12/8 so
// the two blocks line up.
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
    // The row menu and double-click open the source dialogs; Main.qml owns the dialog instances.
    signal sourcePropertiesRequested(real sourceId)
    signal sourceFiltersRequested(real sourceId)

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

    // Keyboard reorder (docs/A11Y-GAPS.md, the drag-only blocker). Ctrl+Up/Down moves the
    // selected row past its neighbouring *sibling* (same parent, so inside a group it stays in the
    // group and at top level it hops over a whole collapsed group), through the same
    // moveSource(id, engine index of the sibling) a drop onto that row commits. A locked source does
    // not move (as with the drag grip); the refusal is spoken and shown inline like an engine one.
    function moveSelectedBy(delta) {
        const row = root.selectedRow()
        if (row === null)
            return false
        const id = Number(row.id)
        let to = -1
        for (let i = root.selectedIndex + delta; i >= 0 && i < root.rows.length; i += delta) {
            if (Number(root.rows[i].parent) === Number(row.parent)) {
                to = i
                break
            }
        }
        let message = ""
        let ok = false
        if (row.locked === true) {
            message = qsTr("%1 is locked; unlock it to move it").arg(row.name)
        } else if (to < 0) {
            message = delta < 0 ? qsTr("%1 is already first").arg(row.name)
                                : qsTr("%1 is already last").arg(row.name)
        } else {
            root.actionError = ""
            ok = engineBridge.moveSource(id, root.engineIndexOf(Number(root.rows[to].id)))
            if (!ok)
                message = engineBridge.lastError
        }
        const at = root.indexOfId(id)
        if (at >= 0) {
            root.selectedIndex = at
            sources.currentIndex = at
        }
        if (ok) {
            root.actionError = ""
            Accessible.announce(qsTr("%1 moved to position %2 of %3")
                                    .arg(row.name).arg(root.selectedIndex + 1).arg(root.rows.length),
                                Accessible.Polite)
        } else {
            root.actionError = message
            Accessible.announce(message, Accessible.Polite)
        }
        return ok
    }

    // Ctrl+L: lock or unlock the current source from the keyboard (the lock toggle was mouse-only).
    function toggleSelectedLock() {
        const row = root.selectedRow()
        if (row === null || row.isGroup === true)
            return false
        const nowLocked = row.locked !== true
        const ok = engineBridge.setSourceLocked(Number(row.id), nowLocked)
        if (ok)
            Accessible.announce(nowLocked ? qsTr("%1 locked").arg(row.name)
                                          : qsTr("%1 unlocked").arg(row.name),
                                Accessible.Polite)
        return ok
    }

    // Arrow keys select (Up/Down, Home/End) unless Ctrl is held, where they reorder; Ctrl+L
    // toggles the lock. Both paths are accepted here; keyNavigationEnabled covers the rest.
    function handleListKey(event) {
        const ctrlOnly = (event.modifiers & Qt.ControlModifier) !== 0
                && (event.modifiers & (Qt.AltModifier | Qt.ShiftModifier)) === 0
        if (ctrlOnly && (event.key === Qt.Key_Down || event.key === Qt.Key_Up)) {
            root.moveSelectedBy(event.key === Qt.Key_Down ? 1 : -1)
            event.accepted = true
        } else if (ctrlOnly && event.key === Qt.Key_L) {
            root.toggleSelectedLock()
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
    // Returns {kind: "into"|"above"|"below"|"none"} so the rows can show it while dragging.
    function dropKind(from, to) {
        if (from < 0 || to < 0 || from === to || from >= root.rows.length || to >= root.rows.length)
            return "none"
        const target = root.rows[to]
        if (target.isGroup === true)
            return "into"
        return to < from ? "above" : "below"
    }

    function commitDrop(from, to) {
        const source = root.rows[from]
        const target = root.rows[to]
        const id = Number(source.id)
        root.actionError = ""
        let ok = true
        if (target.isGroup === true) {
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

    // ---- external files (drag-and-drop and "Paste image as source") -------------------------
    // What a local file becomes is the catalog's own vocabulary, not a second table:
    //   * the image extensions the engine's `image` kind accepts -> image.path
    //   * the media extensions the engine's `media` kind accepts -> media.input
    // Everything else is refused with one sentence in the panel's normal banner.
    // The config is built through sourceDefaultJson/editSourceField, the same
    // adapter the SourceEditor uses, so a field rename in the catalog cannot
    // leave a hand-written JSON object behind.
    readonly property var imageExtensions: ["png", "jpg", "jpeg", "bmp", "gif", "webp"]
    readonly property var mediaExtensions: ["mp4", "mkv", "mov", "webm", "avi",
                                            "mp3", "wav", "m4a", "flac"]
    // True only while the drag over the dock is a local file drag; the veil
    // must not appear for a KDDW tab drag that the area refused.
    property bool fileDragActive: false

    function fileExtension(path) {
        const text = String(path)
        const slash = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"))
        const dot = text.lastIndexOf(".")
        return dot > slash && dot >= 0 ? text.substring(dot + 1).toLowerCase() : ""
    }

    function sourceKindForPath(path) {
        const ext = root.fileExtension(path)
        if (root.imageExtensions.indexOf(ext) >= 0)
            return { kind: "image", field: "path" }
        if (root.mediaExtensions.indexOf(ext) >= 0)
            return { kind: "media", field: "input" }
        return null
    }

    function fileNameFor(path) {
        const text = String(path)
        const slash = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"))
        const base = slash >= 0 ? text.substring(slash + 1) : text
        const dot = base.lastIndexOf(".")
        return dot > 0 ? base.substring(0, dot) : base
    }

    function showActionReason(text) {
        root.actionError = text
        Accessible.announce(text, Accessible.Polite)
    }

    // Adds one local file as the matching source. Returns true when the engine
    // accepted it. The reason is left in `actionError` (and therefore in the
    // panel's banner) for every refusal.
    function addLocalFile(path) {
        const text = String(path)
        if (text === "") {
            root.showActionReason(qsTr("No file was given."))
            return false
        }
        if (!engineBridge.loaded) {
            root.showActionReason(qsTr("The engine is not ready; %1 was not added.").arg(text))
            return false
        }
        const mapping = root.sourceKindForPath(text)
        if (mapping === null) {
            root.showActionReason(qsTr("%1 is not an image or a supported media file. "
                                       + "Images: png, jpg, jpeg, bmp, gif, webp. "
                                       + "Media: mp4, mkv, mov, webm, avi, mp3, wav, m4a, flac.")
                                       .arg(root.fileNameFor(text)))
            return false
        }
        const info = engineBridge.kindInfo(mapping.kind)
        if (info.kind === undefined) {
            root.showActionReason(qsTr("This engine has no %1 source kind.").arg(mapping.kind))
            return false
        }
        const base = engineBridge.sourceDefaultJson(mapping.kind)
        if (base === "") {
            root.showActionReason(qsTr("This engine did not describe the %1 source kind.")
                                       .arg(mapping.kind))
            return false
        }
        const config = engineBridge.editSourceField(base, mapping.kind, mapping.field, text)
        if (!engineBridge.addSourceFromSource(mapping.kind, config, root.fileNameFor(text))) {
            root.showActionReason(engineBridge.lastError !== ""
                                      ? engineBridge.lastError
                                      : qsTr("%1 could not be added.").arg(root.fileNameFor(text)))
            return false
        }
        root.actionError = ""
        root.selectIndex(root.rows.length - 1)
        Accessible.announce(qsTr("%1 added as a source").arg(root.fileNameFor(text)),
                            Accessible.Polite)
        return true
    }

    // Returns how many files were added; the first refusal is the banner's text.
    function addLocalFiles(paths) {
        let added = 0
        let firstReason = ""
        for (let i = 0; i < paths.length; ++i) {
            if (root.addLocalFile(paths[i])) {
                ++added
            } else if (firstReason === "") {
                firstReason = root.actionError
            }
        }
        if (added > 0)
            root.actionError = ""
        else if (firstReason !== "")
            root.actionError = firstReason
        return added
    }

    function isLocalFileUrl(value) {
        return String(value).substring(0, 5).toLowerCase() === "file:"
    }

    function localPathFromUrl(value) {
        const text = String(value)
        if (!root.isLocalFileUrl(text))
            return ""
        let rest = text.substring(5) // after "file:"
        if (rest.indexOf("///") === 0) {
            rest = rest.substring(3)
        } else if (rest.indexOf("//") === 0) {
            rest = "\\\\" + rest.substring(2) // UNC: file://server/share
        }
        try {
            rest = decodeURIComponent(rest)
        } catch (e) {
            return ""
        }
        return rest.replace(/\//g, "\\")
    }

    function hasLocalFileUrls(drag) {
        if (!drag || drag.hasUrls !== true)
            return false
        for (let i = 0; i < drag.urls.length; ++i) {
            if (root.isLocalFileUrl(drag.urls[i]))
                return true
        }
        return false
    }

    function openAddMenu() {
        addMenu.rebuild()
        // The popup is parented to this panel, so its x/y are panel-relative; the mockup's
        // header "+" now lives in the KDDW title bar (DockActions), so the menu drops from the
        // panel's own top edge and is placed wholly on screen when there is room.
        const topY = root.mapToItem(addMenu.parent, 0, 0).y
        const sceneY = addMenu.parent.mapToItem(null, 0, topY).y
        const winHeight = Window.window ? Window.window.height : 900
        const winWidth = Window.window ? Window.window.width : 1456
        const below = winHeight - sceneY - 12
        const above = sceneY - 12
        const openUp = below < 420 && above > below
        addMenu.width = Math.max(240, Math.min(340, winWidth - 24))
        addMenu.maxHeight = Math.min(500, Math.max(220, openUp ? above : below))
        addMenu.x = Theme.space3
        addMenu.y = openUp ? topY - addMenu.height - 4 : topY + 2
        addMenu.open()
    }

    // The per-row state fact: the engine's own error text wins, then the size. The row paints it
    // in its 46 px meta column.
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

    // One poll for every row's size/error. It runs only while someone can see the rows: the dock
    // is visible, the app is the active window (a minimised or backgrounded shell polled at 1 Hz
    // for nobody, docs/A11Y-GAPS.md §5) and there is at least one row. Coming back to the app
    // refreshes once at once, so the first thing seen is current. The verify run keeps polling
    // whether or not its window has focus (case 299 waits on this poll).
    Timer {
        interval: 1000
        repeat: true
        running: root.visible && engineBridge.ready && root.rows.length > 0
                 && (Qt.application.state === Qt.ApplicationActive || verifyMode)
        onTriggered: engineBridge.refreshSourceStates()
    }

    Connections {
        target: Qt.application
        function onStateChanged() {
            if (Qt.application.state === Qt.ApplicationActive && root.visible
                    && engineBridge.ready && root.rows.length > 0)
                engineBridge.refreshSourceStates()
        }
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
    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    // The mockup's Sources header (ui-studio-v4.html:195): "+" add source, the
    // group key, then "⋯" for the dock-level actions (rename / remove / ungroup)
    // that used to live on the rail. Registered through DockActions so the dock
    // has ONE 30 px header; Float/Close stay on the title bar's own keys.
    Component {
        id: headerActions

        Row {
            spacing: Theme.space1

            DockHeaderKey {
                iconName: "plus"
                label: qsTr("Add source")
                onTriggered: root.openAddMenu()
            }

            DockHeaderKey {
                iconName: "folder"
                label: qsTr("New group")
                onTriggered: root.newEmptyGroup()
            }

            DockHeaderKey {
                id: sourcesMoreKey
                iconName: "more"
                label: qsTr("More source actions")
                onTriggered: sourcesHeaderMenu.open()

                FerrousMenu {
                    id: sourcesHeaderMenu
                    parent: sourcesMoreKey
                    y: sourcesMoreKey.height
                    width: Theme.scaled(220)

                    FerrousMenuItem {
                        text: qsTr("Rename source")
                        enabled: root.selectedSourceId >= 0
                        onTriggered: root.beginRenameSelected()
                    }

                    FerrousMenuItem {
                        text: qsTr("Group selected")
                        enabled: root.groupTargets().length > 0
                        onTriggered: root.groupSelected()
                    }

                    FerrousMenuItem {
                        text: qsTr("Ungroup")
                        enabled: {
                            const row = root.selectedRow()
                            return row !== null && row.isGroup === true
                        }
                        onTriggered: root.ungroupSelected()
                    }

                    FerrousMenuItem {
                        text: qsTr("Remove source")
                        enabled: engineBridge.sources.length > 0
                        onTriggered: root.removeSelected()
                    }
                }
            }
        }
    }

    Component.onCompleted: DockActions.register("Sources", headerActions)
    Component.onDestruction: DockActions.unregister("Sources")

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // The list, then the filter section. No left/right margin here: the row owns its 12 px
        // leading inset and 8 px trailing gap (C05), and the filter section pads itself the same
        // way, so a source name and a filter name start on the same pixel column.
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.bottomMargin: Theme.space3
            Layout.topMargin: Theme.space2
            spacing: Theme.space2

            ListView {
                id: sources
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.sources.length > 0
                clip: true
                // 30 px rows stacked with no gap: the mockup's list has no gutter, and the row
                // drag counts whole rowHeight steps.
                spacing: 0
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
                        root.sourcePropertiesRequested(Number(modelData.id))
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

            // The selected source's filter chain, under the list as the mockup draws it: a
            // "Filters" kicker with the count, 26 px rows, the name left and on/off right, no
            // chevrons (a chain is a flat run). Read-only: this is the engine's own config; the
            // chain editor is the Filters dialog.
            Column {
                id: filterSection
                Layout.fillWidth: true
                visible: root.filterRows.length > 0
                spacing: 0

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                Item {
                    width: parent.width
                    height: 26

                    // The chain belongs to the selected source; the header names it on hover
                    // rather than spending a line on it, and the count is the right-hand fact.
                    FerrousToolTip {
                        text: qsTr("Filters on %1").arg(root.selectedLabel)
                        shown: filtersHover.hovered && root.selectedLabel !== ""
                    }
                    HoverHandler { id: filtersHover }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space4
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Filters")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 0.8
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space3
                        anchors.verticalCenter: parent.verticalCenter
                        text: root.filterRows.length
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }
                }

                Repeater {
                    model: root.filterRows

                    delegate: RowLayout {
                        width: parent.width
                        height: 26
                        spacing: Theme.space3

                        Text {
                            Layout.fillWidth: true
                            Layout.leftMargin: Theme.space4
                            text: modelData.name
                            elide: Text.ElideRight
                            color: modelData.on ? Theme.text : Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                        }

                        Text {
                            Layout.rightMargin: Theme.space3
                            text: modelData.on ? qsTr("on") : qsTr("off")
                            color: modelData.on ? Theme.muted : Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }
                }
            }

            // Empty / loading / engine-off state (C07). A slow boot is the
            // bridge's "starting" phase, not the false failure "engine is not
            // running"; an apply is its own phase and says so.
            FerrousEmptyState {
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.sources.length === 0
                // FerrousEmptyState owns only `glyph` (no sheet-icon slot yet), so
                // this stays an MDL2 picture until that component takes an `icon`.
                glyph: "\uE8B7"
                busy: engineBridge.busy
                title: engineBridge.state === "failed" ? qsTr("The engine could not start")
                     : engineBridge.state === "starting" ? qsTr("Starting the engine…")
                     : engineBridge.state === "applying" ? qsTr("Applying settings…")
                     : engineBridge.loaded
                       ? qsTr("No sources in %1").arg(engineBridge.activeSceneName)
                       : qsTr("The engine is not running")
                body: engineBridge.state === "failed"
                      ? qsTr("Diagnostics carries the engine's own error and the log path.")
                      : engineBridge.state === "starting"
                        ? qsTr("Sources appear as soon as the engine reports ready.")
                        : engineBridge.state === "applying"
                          ? qsTr("The collection comes back as soon as the new settings land.")
                          : engineBridge.loaded
                            ? qsTr("Add a display, a window or a test pattern to start building this scene.")
                            : qsTr("Scenes and sources load when ferrous_ffi.dll is available.")
                primaryText: engineBridge.busy ? ""
                             : engineBridge.loaded && engineBridge.state !== "failed"
                               ? qsTr("Add source") : qsTr("Re-scan")
                onPrimaryClicked: {
                    if (engineBridge.loaded && engineBridge.state !== "failed")
                        root.openAddMenu()
                    else
                        engineBridge.probe()
                }
            }

            // A refused group action or drop: the engine's own text, inline, until the next action.
            FerrousBanner {
                Layout.fillWidth: true
                Layout.leftMargin: Theme.space4
                Layout.rightMargin: Theme.space3
                active: root.actionError !== ""
                tone: "warn"
                title: root.actionError
            }

            // One error line, and only when there is one (C15: no status run-on).
            FerrousBanner {
                Layout.fillWidth: true
                Layout.leftMargin: Theme.space4
                Layout.rightMargin: Theme.space3
                active: engineBridge.lastError !== "" && root.actionError === ""
                tone: "warn"
                title: engineBridge.lastError
            }
        }
    }

    // Row context menu: Group / Ungroup / New empty group / Collapse, on the kit menu surface.
    // It opens at the pointer and closes on any pick or outside click (the Menu default policy).
    FerrousMenu {
        id: rowMenu
        modal: false
        focus: true
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
        width: 200

        function openAt(item, x, y) {
            const point = item.mapToItem(root, x, y)
            // A Menu sizes its content when it opens; the old hand-rolled popup
            // had its height already. Clamp after open() — both assignments land
            // in the same event-loop turn, before paint.
            rowMenu.open()
            rowMenu.x = Math.max(Theme.space2, Math.min(root.width - rowMenu.width - Theme.space2,
                                                         point.x))
            rowMenu.y = Math.max(Theme.space2, Math.min(root.height - rowMenu.height - Theme.space2,
                                                         point.y))
        }

        readonly property var current: root.selectedRow()
        readonly property bool onGroup: current !== null && current.isGroup === true

        FerrousMenuItem {
            text: root.multiIds.length > 1 ? qsTr("Group selected (%1)").arg(root.multiIds.length)
                                           : qsTr("Group selected")
            enabled: root.groupTargets().length > 0
            onTriggered: {
                rowMenu.close()
                root.groupSelected()
            }
        }
        FerrousMenuItem {
            text: qsTr("Ungroup")
            enabled: rowMenu.onGroup
            onTriggered: {
                rowMenu.close()
                root.ungroupSelected()
            }
        }
        FerrousMenuItem {
            text: qsTr("New empty group")
            onTriggered: {
                rowMenu.close()
                root.newEmptyGroup()
            }
        }
        FerrousMenuItem {
            text: qsTr("Properties…")
            enabled: rowMenu.current !== null
            onTriggered: {
                rowMenu.close()
                root.sourcePropertiesRequested(Number(rowMenu.current.id))
            }
        }
        FerrousMenuItem {
            text: qsTr("Filters…")
            enabled: rowMenu.current !== null
            onTriggered: {
                rowMenu.close()
                root.sourceFiltersRequested(Number(rowMenu.current.id))
            }
        }
        FerrousMenuItem {
            text: qsTr("Move up")
            enabled: rowMenu.current !== null && root.selectedIndex > 0
            onTriggered: {
                rowMenu.close()
                root.moveSelectedBy(-1)
            }
        }
        FerrousMenuItem {
            text: qsTr("Move down")
            enabled: rowMenu.current !== null && root.selectedIndex < root.rows.length - 1
            onTriggered: {
                rowMenu.close()
                root.moveSelectedBy(1)
            }
        }
        FerrousMenuItem {
            visible: rowMenu.onGroup
            text: rowMenu.current !== null && rowMenu.current.collapsed === true
                  ? qsTr("Expand") : qsTr("Collapse")
            onTriggered: {
                rowMenu.close()
                engineBridge.setSourceCollapsed(Number(rowMenu.current.id),
                                                !(rowMenu.current.collapsed === true))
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

    // External drag-and-drop from Explorer. Only a drag that carries *local file
    // URLs* is accepted: KDDW's tab drags and any text/URL drag leave
    // `drag.accepted` false, so the dock chrome keeps receiving them. The veil
    // is visual only (enabled: false) and cannot take the drop from the area.
    Rectangle {
        id: dropVeil
        anchors.fill: parent
        visible: fileDrop.containsDrag && root.fileDragActive
        color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.08)
        border.width: Theme.focusWidth
        border.color: Theme.accent
        enabled: false
        z: 40

        Text {
            anchors.centerIn: parent
            text: qsTr("Drop to add as a source")
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            font.weight: Font.DemiBold
        }
    }

    DropArea {
        id: fileDrop
        anchors.fill: parent
        z: 41

        onEntered: function (drag) {
            root.fileDragActive = root.hasLocalFileUrls(drag)
            drag.accepted = root.fileDragActive
        }

        onPositionChanged: function (drag) {
            root.fileDragActive = root.hasLocalFileUrls(drag)
            drag.accepted = root.fileDragActive
        }

        onExited: root.fileDragActive = false

        onDropped: function (drop) {
            root.fileDragActive = false
            if (!drop.hasUrls) {
                drop.accepted = false
                return
            }
            const paths = []
            let refused = 0
            for (let i = 0; i < drop.urls.length; ++i) {
                const path = root.localPathFromUrl(drop.urls[i])
                if (path === "") {
                    ++refused
                    continue
                }
                paths.push(path)
            }
            drop.accepted = true
            if (paths.length === 0) {
                if (refused > 0)
                    root.showActionReason(qsTr("Only local files can be dropped here."))
                return
            }
            root.addLocalFiles(paths)
        }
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
