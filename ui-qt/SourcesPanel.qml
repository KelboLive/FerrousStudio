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
                text: "SOURCES"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Rectangle {
                implicitWidth: activeTag.implicitWidth + 10
                height: 16
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: Theme.border

                Text {
                    id: activeTag
                    anchors.centerIn: parent
                    text: engineBridge.activeSceneName
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: 8
                    elide: Text.ElideRight
                    width: Math.min(implicitWidth, 90)
                }
            }

            Item { Layout.fillWidth: true }

            Text {
                text: engineBridge.sources.length
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
                Layout.rightMargin: 2
            }

            FerrousButton {
                id: addButton
                Layout.preferredWidth: 24
                text: "+"
                compact: true
                Accessible.name: qsTr("Add source")
                onClicked: {
                    const point = addButton.mapToItem(root, 0, addButton.height + 2)
                    addMenu.x = point.x - 150
                    addMenu.y = point.y
                    addMenu.open()
                }
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "−"
                compact: true
                enabled: engineBridge.sources.length > 0
                Accessible.name: qsTr("Remove source")
                onClicked: root.removeSelected()
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "✎"
                compact: true
                enabled: engineBridge.sources.length > 0
                Accessible.name: qsTr("Rename source")
                onClicked: root.beginRenameSelected()
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        ListView {
            id: sources
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 2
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

            Text {
                anchors.centerIn: parent
                width: parent.width - 20
                visible: engineBridge.sources.length === 0
                text: engineBridge.loaded ? "No sources in the active scene"
                                          : "Engine not running"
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

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                Layout.fillWidth: true
                text: (root.selectedIndex >= 0 && root.selectedIndex < engineBridge.sources.length)
                      ? engineBridge.sources[root.selectedIndex].kind + " · id "
                        + engineBridge.sources[root.selectedIndex].id
                      : engineBridge.collectionStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 8
                elide: Text.ElideRight
            }

            FerrousButton {
                text: "+ Add Source"
                compact: true
                onClicked: {
                    const point = addButton.mapToItem(root, 0, addButton.height + 2)
                    addMenu.x = point.x - 150
                    addMenu.y = point.y
                    addMenu.open()
                }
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
