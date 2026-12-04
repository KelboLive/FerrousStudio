import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One picker for every enumerated list: monitors, windows, cameras, audio devices, scenes and
// collection items. The rows come from EngineBridge.choicesFor(), so this file knows no device
// shape and no kind: the caller passes the catalog field's `source` name.
Popup {
    id: root

    // The catalog field's `source` (`monitors`, `windows`, `cameras`, `audio_inputs`, ...).
    property string sourceName: ""
    // Header word ("Monitor", "Window", ...) from the field label.
    property string subject: "Device"
    // The stored legacy value, used to preselect the entry that still resolves.
    property var currentValue: undefined
    // The entry the editor wants highlighted (a re-pick selects the live device).
    property int preferredIndex: -1

    signal picked(var entry)

    modal: true
    focus: true
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
    width: Math.min(620, Overlay.overlay ? Overlay.overlay.width - 48 : 620)
    height: Math.min(520, Overlay.overlay ? Overlay.overlay.height - 48 : 520)
    padding: 0
    anchors.centerIn: Overlay.overlay

    property var entries: []
    property var filtered: []
    property string query: ""

    readonly property bool searchable: sourceName === "windows" || sourceName === "scenes"
                                       || sourceName === "cameras"
                                       || sourceName === "collection_items"
                                       || sourceName === "windows.process_name"

    function reload() {
        if (engineBridge === null)
            return
        engineBridge.refreshChoices(root.sourceName)
        root.entries = engineBridge.choicesFor(root.sourceName)
        root.applyFilter()
        if (root.preferredIndex >= 0 && root.preferredIndex < root.filtered.length)
            list.currentIndex = root.preferredIndex
        else
            list.currentIndex = root.selectedIndex()
    }

    function applyFilter() {
        const q = root.query.trim().toLowerCase()
        const out = []
        for (let i = 0; i < root.entries.length; ++i) {
            const entry = root.entries[i]
            const haystack = (String(entry.label) + " " + String(entry.detail)).toLowerCase()
            if (q === "" || haystack.indexOf(q) >= 0)
                out.push(entry)
        }
        root.filtered = out
    }

    function selectedIndex() {
        for (let i = 0; i < root.filtered.length; ++i) {
            if (root.currentValue !== undefined
                && String(root.filtered[i].value) === String(root.currentValue))
                return i
        }
        return -1
    }

    function activate(index) {
        if (index < 0 || index >= root.filtered.length)
            return
        const entry = root.filtered[index]
        root.picked(entry)
        root.close()
    }

    function step(delta) {
        if (root.filtered.length === 0)
            return
        const from = list.currentIndex < 0 ? 0 : list.currentIndex
        list.currentIndex = Math.max(0, Math.min(root.filtered.length - 1, from + delta))
        list.positionViewAtIndex(list.currentIndex, ListView.Contain)
    }

    onOpened: {
        root.query = ""
        root.reload()
        searchField.forceActiveFocus()
    }

    Connections {
        target: engineBridge
        function onDeviceListsChanged() {
            if (!root.opened)
                return
            root.entries = engineBridge.choicesFor(root.sourceName)
            root.applyFilter()
        }
    }

    background: Rectangle {
        color: Theme.surface
        radius: Theme.radius
        border.width: 1
        border.color: Theme.border
    }

    contentItem: ColumnLayout {
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Theme.pad
            spacing: 6

            Text {
                text: root.subject.toUpperCase()
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Text {
                Layout.fillWidth: true
                text: root.filtered.length + " of " + root.entries.length
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
                elide: Text.ElideRight
            }

            FerrousButton {
                text: "Refresh"
                compact: true
                onClicked: root.reload()
            }

            FerrousButton {
                text: "Close"
                compact: true
                onClicked: root.close()
            }
        }

        TextField {
            id: searchField
            Layout.fillWidth: true
            Layout.leftMargin: Theme.pad
            Layout.rightMargin: Theme.pad
            Layout.bottomMargin: 6
            visible: root.searchable
            placeholderText: "Search…"
            font.family: Theme.uiFont
            font.pixelSize: 11
            color: Theme.text
            placeholderTextColor: Theme.faint
            background: Rectangle {
                color: Theme.panelFill
                radius: Theme.radiusSm
                border.width: 1
                border.color: searchField.activeFocus ? Theme.accentDim : Theme.border
            }
            onTextEdited: {
                root.query = text
                root.applyFilter()
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            model: root.filtered
            currentIndex: -1
            boundsBehavior: Flickable.StopAtBounds
            activeFocusOnTab: true
            keyNavigationEnabled: true
            Accessible.role: Accessible.List
            Accessible.name: root.subject + " list, " + root.filtered.length + " entries"
            Keys.onPressed: function (event) {
                if (event.key === Qt.Key_Down) {
                    root.step(1)
                    event.accepted = true
                } else if (event.key === Qt.Key_Up) {
                    root.step(-1)
                    event.accepted = true
                } else if (event.key === Qt.Key_Home) {
                    list.currentIndex = 0
                    event.accepted = true
                } else if (event.key === Qt.Key_End) {
                    list.currentIndex = root.filtered.length - 1
                    event.accepted = true
                } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                    root.activate(list.currentIndex)
                    event.accepted = true
                }
            }

            delegate: Item {
                id: pickRow
                width: list.width
                height: 46
                Accessible.role: Accessible.ListItem
                Accessible.name: (modelData.label !== undefined ? String(modelData.label) : "")
                                 + ", " + (modelData.detail !== undefined ? String(modelData.detail) : "")
                Accessible.selected: ListView.isCurrentItem

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: 3
                    radius: Theme.radiusSm
                    color: ListView.isCurrentItem ? Theme.accentSoft
                           : (pickHover.hovered ? Theme.hover : "transparent")
                }

                HoverHandler { id: pickHover }

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        list.forceActiveFocus()
                        list.currentIndex = index
                        root.activate(index)
                    }
                }

                Column {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    Text {
                        width: parent.width
                        text: modelData.label !== undefined ? String(modelData.label) : ""
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: 12
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        text: modelData.detail !== undefined ? String(modelData.detail) : ""
                        // Highlighted row: the platform rule — the whole row goes
                        // to the highlight text colour (muted on accentSoft over
                        // a surface is 4.04:1 in Graphite).
                        color: (ListView.isCurrentItem || pickHover.hovered)
                               ? Theme.text : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }
            }

            Text {
                anchors.centerIn: parent
                width: parent.width - 24
                visible: root.filtered.length === 0
                text: root.entries.length === 0 ? "Nothing found — press Refresh"
                                                : "No match for the search"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 11
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
            }
        }
    }
}
