import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Engine-backed Sources dock for the active scene. The model is
// EngineBridge.sources (id/name/kind/visible/locked/transform from
// ferrous_engine_collection_json()). Every interaction maps to a source FFI
// call: addSourceJson, rename/update, set_visible, move and remove.
Rectangle {
    id: root

    property real selectedSourceId: -1
    property int selectedIndex: -1

    // Dock chrome (C03): KDDW owns the title; the guest draws the 28 px rail.
    property bool dockActive: false
    signal dockCommand(string command)

    // Keyboard surface: the ListView owns focus and arrow navigation. Also
    // read by the --verify a11y cases.
    property alias listView: sources

    signal sourceSelected(real sourceId)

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

    function handleListKey(event) {
        if (event.key === Qt.Key_Down) {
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
        for (let i = 0; i < engineBridge.sources.length; ++i) {
            if (Number(engineBridge.sources[i].id) === Number(id))
                return i
        }
        return -1
    }

    function selectIndex(index) {
        if (index < 0 || index >= engineBridge.sources.length) {
            root.selectedIndex = -1
            root.sourceSelected(-1)
            return
        }
        root.selectedIndex = index
        root.sourceSelected(Number(engineBridge.sources[index].id))
    }

    function selectId(id) {
        root.selectIndex(root.indexOfId(id))
    }

    function addSourceKind(kind) {
        const before = engineBridge.sources.length
        engineBridge.addSource(kind)
        if (engineBridge.sources.length > before)
            root.selectIndex(engineBridge.sources.length - 1)
    }

    function removeSelected() {
        if (root.selectedIndex < 0 || root.selectedIndex >= engineBridge.sources.length)
            return
        const id = Number(engineBridge.sources[root.selectedIndex].id)
        engineBridge.removeSource(id)
        const next = Math.max(0, Math.min(root.selectedIndex, engineBridge.sources.length - 1))
        root.selectIndex(next)
    }

    function beginRenameSelected() {
        if (root.selectedIndex < 0 || root.selectedIndex >= engineBridge.sources.length)
            return
        renameDialog.openFor("Rename source",
                             engineBridge.sources[root.selectedIndex].name,
                             "Only the item name changes; its id, scene and transform stay put.")
    }

    function applyRename(name) {
        if (root.selectedIndex < 0 || root.selectedIndex >= engineBridge.sources.length)
            return
        const id = Number(engineBridge.sources[root.selectedIndex].id)
        engineBridge.renameSource(id, name)
        renameDialog.close()
    }

    function toggleSelectedVisibility() {
        if (root.selectedIndex < 0 || root.selectedIndex >= engineBridge.sources.length)
            return
        const source = engineBridge.sources[root.selectedIndex]
        engineBridge.setSourceVisible(Number(source.id), !source.visible)
    }

    // Add menu under the rail, clamped to the dock so a narrow panel never
    // overhangs (the old point.x - 150 put it off the right edge).
    function openAddMenu() {
        const menuWidth = Math.max(140, Math.min(200, root.width - Theme.space3 * 2))
        addMenu.width = menuWidth
        addMenu.x = Math.max(Theme.space3, Math.min(root.width - menuWidth - Theme.space3,
                                                    root.width - menuWidth - Theme.space3))
        addMenu.y = Theme.railHeight + Theme.space2
        addMenu.open()
    }

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        DockRail {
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
                model: engineBridge.sources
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
                    width: sources.width
                    sourceId: Number(modelData.id)
                    label: modelData.name !== undefined ? modelData.name : ""
                    kindLabel: modelData.kindLabel !== undefined ? modelData.kindLabel : ""
                    sourceVisible: modelData.visible === true
                    locked: modelData.locked === true
                    selected: Number(modelData.id) === Number(root.selectedSourceId)
                    keyboardCurrent: ListView.isCurrentItem && sources.activeFocus
                    rowIndex: index
                    rowCount: engineBridge.sources.length
                    onClicked: {
                        sources.forceActiveFocus()
                        root.selectIndex(index)
                    }
                    onDoubleClicked: {
                        root.selectIndex(index)
                        root.beginRenameSelected()
                    }
                    onVisibilityToggled: engineBridge.setSourceVisible(Number(modelData.id),
                                                                      !modelData.visible)
                    onDragCommitted: function (from, to) {
                        const id = Number(engineBridge.sources[from].id)
                        engineBridge.moveSource(id, to)
                        root.selectedIndex = root.indexOfId(id)
                        root.sourceSelected(id)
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

            // One error line, and only when there is one (C15: no status run-on).
            Text {
                Layout.fillWidth: true
                visible: engineBridge.lastError !== ""
                text: engineBridge.lastError
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }
        }
    }

    Menu {
        id: addMenu
        width: 190
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
        MenuItem { text: "Color"; onTriggered: root.addSourceKind("color") }
        MenuItem { text: "Test Pattern"; onTriggered: root.addSourceKind("test_pattern") }
        MenuItem { text: "Display Capture"; onTriggered: root.addSourceKind("display_capture") }
        MenuItem { text: "Application Audio"; onTriggered: root.addSourceKind("application_audio") }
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
                const found = root.indexOfId(root.selectedSourceId)
                if (found < 0) {
                    root.selectedIndex = -1
                    root.sourceSelected(-1)
                } else {
                    root.selectedIndex = found
                }
            }
            // A rebuild resets ListView.currentIndex; restore the cursor.
            if (sources.currentIndex !== root.selectedIndex)
                sources.currentIndex = root.selectedIndex
        }
    }
}
