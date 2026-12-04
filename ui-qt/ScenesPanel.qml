import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Engine-backed Scenes dock. The list is EngineBridge.scenes, parsed from
// ferrous_engine_collection_json(); selection makes the scene live through
// ferrous_scene_set_current. Add/remove/rename/drag-reorder call the matching
// ferrous_scene_* entry points. Scene indices are the engine's list positions.
Rectangle {
    id: root

    property int selectedIndex: 0
    property string selectedScene: ""

    // Keyboard surface: the ListView owns focus and arrow navigation (see
    // keyNavigationEnabled below). The alias is also read by the --verify a11y
    // cases, which check visualFocus/currentIndex through the same object.
    property alias listView: scenes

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

    function handleListKey(event) {
        if (event.key === Qt.Key_Down) {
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

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        color: Qt.rgba(1, 1, 1, 0.05)
        radius: parent.radius
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 4

            Text {
                text: "SCENES"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Text {
                text: engineBridge.scenes.length
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
                Layout.rightMargin: 2
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "+"
                compact: true
                Accessible.name: qsTr("Add scene")
                onClicked: root.addSceneNow()
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "−"
                compact: true
                enabled: engineBridge.scenes.length > 1
                Accessible.name: qsTr("Remove scene")
                onClicked: root.removeSelected()
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "✎"
                compact: true
                enabled: engineBridge.scenes.length > 0
                Accessible.name: qsTr("Rename scene")
                onClicked: root.beginRenameSelected()
            }
        }

        ListView {
            id: scenes
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 2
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
                // the existing accent border.
                keyboardCurrent: ListView.isCurrentItem && scenes.activeFocus
                rowIndex: index
                rowCount: engineBridge.scenes.length
                onClicked: {
                    scenes.forceActiveFocus()
                    root.selectScene(index)
                }
                onDoubleClicked: root.beginRenameAt(index)
                onDragCommitted: function (from, to) {
                    engineBridge.moveScene(from, to)
                    root.selectedIndex = engineBridge.activeScene
                    root.selectedScene = engineBridge.activeSceneName
                }
            }

            Text {
                anchors.centerIn: parent
                width: parent.width - 20
                visible: engineBridge.scenes.length === 0
                text: engineBridge.loaded ? "No scenes" : "Engine not running"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 11
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        Text {
            Layout.fillWidth: true
            text: engineBridge.collectionStatus
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 8
            elide: Text.ElideRight
        }

        FerrousButton {
            Layout.fillWidth: true
            text: "+ Add Scene"
            compact: true
            onClicked: root.addSceneNow()
        }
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
