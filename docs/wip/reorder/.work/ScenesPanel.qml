import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Engine-backed Scenes dock. The list is EngineBridge.scenes, parsed from
// ferrous_engine_collection_json(); selection makes the scene live through
// ferrous_scene_set_current. Add/remove/rename/reorder call the matching
// ferrous_scene_* entry points. Reordering is the grip drag or Ctrl+Up/Down
// (Ctrl+Home/End to the ends); both end in commitSceneMove(). Scene indices are
// the engine's list positions.
Rectangle {
    id: root

    property int selectedIndex: 0
    property string selectedScene: ""
    // Row that opened the scene context menu.
    property int contextIndex: -1

    // Dock chrome (C03): the KDDW title bar already names the panel, so the
    // guest draws only the 28 px action rail. `dockActive` is the current-tab
    // marker; `dockCommand` forwards Float/Close to Main.qml, which owns KDDW.
    property bool dockActive: false
    signal dockCommand(string command)

    // Keyboard surface: the ListView owns focus and arrow navigation (see
    // keyNavigationEnabled below). The alias is also read by the --verify a11y
    // cases, which check visualFocus/currentIndex through the same object.
    property alias listView: scenes
    // --verify (a11y): the rename dialog is owned here, so the Escape/Return
    // cases drive it through this alias instead of reaching into the file.
    readonly property alias renameDialogRef: renameDialog

    signal sceneActivated(string name)

    // Up/Down are handled here (and accepted) rather than by
    // keyNavigationEnabled alone: selecting a scene makes the engine rebuild
    // the collection, which resets ListView.currentIndex, and a plain
    // onCurrentIndexChanged would then re-select row 0 (a feedback loop).
    // keyNavigationEnabled stays on for any key this handler does not consume.
    function moveSelection(delta) {
        if (scenes.count === 0)
            return
        scenes.currentIndex = Math.max(0, Math.min(scenes.count - 1,
                                                  scenes.currentIndex + delta))
        root.selectScene(scenes.currentIndex)
    }

    // Reorder. The grip drag and the keyboard path share commitSceneMove(), so a drop of the
    // same two rows and Ctrl+Up/Down make the identical engine call and leave the selection the
    // same way: on the scene that is live, which the engine keeps current when it is moved.
    // Nothing here selects first: a move must never switch the live scene.
    function commitSceneMove(from, to) {
        if (from < 0 || to < 0 || from === to
                || from >= engineBridge.scenes.length || to >= engineBridge.scenes.length)
            return false
        engineBridge.moveScene(from, to)
        root.selectedIndex = engineBridge.activeScene
        root.selectedScene = engineBridge.activeSceneName
        return true
    }

    // One position up (-1) or down (+1). At the first/last row the target is out of range and
    // commitSceneMove returns before touching the bridge, so the move is a no-op.
    function moveSceneBy(delta) {
        if (root.selectedIndex < 0 || engineBridge.scenes.length === 0)
            return false
        const ok = root.commitSceneMove(root.selectedIndex, root.selectedIndex + delta)
        if (ok)
            scenes.positionViewAtIndex(root.selectedIndex, ListView.Contain)
        return ok
    }

    // Ctrl+Home / Ctrl+End: first/last position. Plain Home/End stay navigation on this
    // list (handleListKey below), so the move-to-ends form is the modified key.
    function moveSceneToEdge(last) {
        if (root.selectedIndex < 0 || engineBridge.scenes.length === 0)
            return false
        const ok = root.commitSceneMove(root.selectedIndex,
                                        last ? engineBridge.scenes.length - 1 : 0)
        // Keep the moved row on screen: Ctrl+End from the top would otherwise move a
        // scene the user can no longer see.
        if (ok)
            scenes.positionViewAtIndex(root.selectedIndex, ListView.Contain)
        return ok
    }

    function handleListKey(event) {
        // Ctrl+Up/Down reorder the current scene, Ctrl+Home/End send it to the ends. These
        // are checked before the plain arrows/Home/End so the selection step below cannot
        // eat them; the plain keys keep their navigation meaning.
        if (event.key === Qt.Key_Up && (event.modifiers & Qt.ControlModifier)) {
            root.moveSceneBy(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Down && (event.modifiers & Qt.ControlModifier)) {
            root.moveSceneBy(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Home && (event.modifiers & Qt.ControlModifier)) {
            root.moveSceneToEdge(false)
            event.accepted = true
        } else if (event.key === Qt.Key_End && (event.modifiers & Qt.ControlModifier)) {
            root.moveSceneToEdge(true)
            event.accepted = true
        } else if (event.key === Qt.Key_Down) {
            root.moveSelection(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Up) {
            root.moveSelection(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Home) {
            scenes.currentIndex = 0
            root.selectScene(0)
            event.accepted = true
        } else if (event.key === Qt.Key_End) {
            scenes.currentIndex = scenes.count - 1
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

    // --verify helper: move the current row exactly as an arrow key does.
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
        root.sceneActivated(scene.name)
    }

    function addSceneNow() {
        const before = engineBridge.scenes.length
        engineBridge.addScene("Scene " + (before + 1))
        if (engineBridge.scenes.length > before)
            root.selectScene(engineBridge.scenes.length - 1)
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
            label: engineBridge.scenes.length === 1
                   ? qsTr("1 scene")
                   : qsTr("%1 scenes").arg(engineBridge.scenes.length)
            showAdd: true
            showRemove: true
            showEdit: true
            addTooltip: qsTr("Add scene")
            removeTooltip: qsTr("Remove scene")
            editTooltip: qsTr("Rename scene")
            removeEnabled: engineBridge.scenes.length > 1
            editEnabled: engineBridge.scenes.length > 0
            onAddRequested: root.addSceneNow()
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
                id: scenes
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.scenes.length > 0
                clip: true
                spacing: Theme.space1
                model: engineBridge.scenes
                boundsBehavior: Flickable.StopAtBounds

                // Keyboard: the list is the Tab stop and the selection surface.
                // Up/Down/Home/End are handled in root.handleListKey (they select),
                // keyNavigationEnabled covers anything else. The list does not grab
                // focus at construction (the audit's "four docks claim focus" bug).
                activeFocusOnTab: true
                keyNavigationEnabled: true
                Keys.onPressed: function (event) { root.handleListKey(event) }
                Accessible.role: Accessible.List
                Accessible.name: qsTr("Scenes, %1 items").arg(engineBridge.scenes.length)

                delegate: SceneRow {
                    width: scenes.width
                    label: modelData.name !== undefined ? modelData.name : ""
                    meta: modelData.active ? "LIVE"
                                          : ((modelData.sourceCount || 0) + " src")
                    live: modelData.active === true
                    selected: index === root.selectedIndex
                    // 2 px ring only for keyboard focus: a mouse selection keeps
                    // the fill + left accent bar.
                    keyboardCurrent: ListView.isCurrentItem && scenes.activeFocus
                    rowIndex: index
                    rowCount: engineBridge.scenes.length
                    onClicked: {
                        scenes.forceActiveFocus()
                        root.selectScene(index)
                    }
                    onDoubleClicked: root.beginRenameAt(index)
                    onContextRequested: function (x, y) {
                        root.contextIndex = index
                        const p = mapToItem(root, x, y)
                        sceneMenu.x = Math.max(0, Math.min(p.x, root.width - sceneMenu.width))
                        sceneMenu.y = Math.max(0, Math.min(p.y, root.height - sceneMenu.height))
                        sceneMenu.open()
                    }
                    onDragCommitted: function (from, to) {
                        root.commitSceneMove(from, to)
                    }
                }
            }

            // Empty / engine-off state (C07): title, body and one real action.
            FerrousEmptyState {
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: engineBridge.scenes.length === 0
                glyph: "\uE8A5"
                title: engineBridge.loaded ? qsTr("No scenes yet")
                                           : qsTr("The engine is not running")
                body: engineBridge.loaded
                      ? qsTr("Scenes are what you switch live. Start with a blank one.")
                      : qsTr("Scenes and sources load when ferrous_ffi.dll is available.")
                primaryText: engineBridge.loaded ? qsTr("New scene") : qsTr("Re-scan")
                secondaryText: qsTr("Diagnostics")
                onPrimaryClicked: {
                    if (engineBridge.loaded)
                        root.addSceneNow()
                    else
                        engineBridge.probe()
                }
                onSecondaryClicked: root.dockCommand("diagnostics")
            }
        }
    }

    // Scene context menu: reorder, rename, the per-scene transition override, remove.
    Menu {
        id: sceneMenu
        width: 220

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusSm
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        // Reorder, discoverable and on the same commit the keys use. They act on the row the
        // menu was opened on, not on the live scene, so the menu does not select (selecting
        // would switch the program) - the drag path resyncs to the live scene the same way.
        MenuItem {
            text: qsTr("Move up (Ctrl+Up)")
            enabled: root.contextIndex > 0
            onTriggered: root.commitSceneMove(root.contextIndex, root.contextIndex - 1)
        }

        MenuItem {
            text: qsTr("Move down (Ctrl+Down)")
            enabled: root.contextIndex >= 0
                     && root.contextIndex + 1 < engineBridge.scenes.length
            onTriggered: root.commitSceneMove(root.contextIndex, root.contextIndex + 1)
        }

        MenuSeparator { }

        MenuItem {
            text: qsTr("Rename scene")
            enabled: root.contextIndex >= 0
            onTriggered: root.beginRenameAt(root.contextIndex)
        }

        MenuItem {
            text: qsTr("Scene transition…")
            enabled: root.contextIndex >= 0
            onTriggered: root.openSceneTransition(root.contextIndex)
        }

        MenuSeparator { }

        MenuItem {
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

    // Keyboard selection is mirrored into the list when it changes from
    // outside (add/remove, engine collection refresh). The equality guard keeps
    // the arrow-key path (list -> root) from looping.
    onSelectedIndexChanged: {
        if (scenes.currentIndex !== root.selectedIndex)
            scenes.currentIndex = root.selectedIndex
    }

    Component.onCompleted: {
        root.selectedIndex = engineBridge.activeScene
        root.selectedScene = engineBridge.activeSceneName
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
            // A collection rebuild resets ListView.currentIndex; put the cursor
            // back on the selected row (never re-select from here).
            if (scenes.currentIndex !== root.selectedIndex)
                scenes.currentIndex = root.selectedIndex
        }
    }
}
