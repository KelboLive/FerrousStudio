import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The grouped Add Source popup. Every row is a catalog entry: the section is `group_label`, the
// order is catalog order, the state word comes from `creatable`, and the activation asks for a
// pick when the default cannot start. No source kind is named in this file.
Popup {
    id: root

    property var hiddenGroups: ["plugins"]

    signal pickFirst(string kind)
    signal sourceAdded()

    modal: false
    focus: true
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
    width: 340
    // The caller clamps this to the room it has (the Sources dock sits low in the window).
    property real maxHeight: 500
    height: Math.min(maxHeight, 160 + Math.min(rows.length, 8) * 40)
    padding: 0

    property var rows: []
    property string query: ""

    function stateWord(kind) {
        if (kind.creatable === "pick-first")
            return "choose…"
        return "ready"
    }

    function rebuild() {
        const out = []
        const kinds = engineBridge.sourceKinds
        let lastGroup = ""
        const q = root.query.trim().toLowerCase()
        let pendingSection = null
        for (let i = 0; i < kinds.length; ++i) {
            const kind = kinds[i]
            const group = String(kind.group)
            if (root.hiddenGroups.indexOf(group) >= 0)
                continue
            const haystack = (String(kind.label) + " " + String(kind.help)).toLowerCase()
            const matches = q === "" || haystack.indexOf(q) >= 0
            if (!matches)
                continue
            if (group !== lastGroup) {
                pendingSection = { section: true, label: String(kind.group_label), help: "",
                                   kind: "", pick: false }
                out.push(pendingSection)
                lastGroup = group
            }
            out.push({ section: false,
                       kind: String(kind.kind),
                       label: String(kind.label),
                       help: String(kind.help),
                       state: root.stateWord(kind),
                       pick: kind.creatable === "pick-first" })
        }
        root.rows = out
    }

    function step(delta) {
        if (root.rows.length === 0)
            return
        let index = list.currentIndex < 0 ? -1 : list.currentIndex
        do {
            index = Math.max(0, Math.min(root.rows.length - 1, index + delta))
            if (index === list.currentIndex && (index === 0 || index === root.rows.length - 1))
                break
        } while (root.rows[index].section)
        list.currentIndex = index
        list.positionViewAtIndex(index, ListView.Contain)
    }

    function firstKind() {
        for (let i = 0; i < root.rows.length; ++i) {
            if (!root.rows[i].section)
                return i
        }
        return -1
    }

    function lastKind() {
        for (let i = root.rows.length - 1; i >= 0; --i) {
            if (!root.rows[i].section)
                return i
        }
        return -1
    }

    function activate(index) {
        if (index < 0 || index >= root.rows.length)
            return
        const row = root.rows[index]
        if (row.section)
            return
        root.close()
        if (!engineBridge.loaded) {
            return
        }
        if (row.pick) {
            root.pickFirst(row.kind)
            return
        }
        if (engineBridge.addSourceKind(row.kind))
            root.sourceAdded()
    }

    onOpened: {
        root.query = ""
        root.rebuild()
        // The pickers need the device lists; enumerate on demand, never at launch.
        engineBridge.refreshDeviceLists(["monitors", "windows", "cameras", "audio"])
        searchField.forceActiveFocus()
    }

    Connections {
        target: engineBridge
        function onSourceCatalogChanged() { root.rebuild() }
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
                text: "ADD SOURCE"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Text {
                Layout.fillWidth: true
                text: engineBridge.loaded ? engineBridge.sourceKinds.length + " kinds"
                                          : "Engine starting…"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
                elide: Text.ElideRight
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
            placeholderText: "Search source kinds…"
            color: Theme.text
            placeholderTextColor: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 11
            enabled: engineBridge.loaded
            onTextEdited: {
                root.query = text
                root.rebuild()
            }
            Keys.onDownPressed: {
                list.forceActiveFocus()
                list.currentIndex = root.firstKind()
            }
            Keys.onReturnPressed: {
                const first = root.firstKind()
                if (first >= 0)
                    root.activate(first)
            }
            Keys.onEnterPressed: {
                const first = root.firstKind()
                if (first >= 0)
                    root.activate(first)
            }
            background: Rectangle {
                color: Theme.panelFill
                radius: Theme.radiusSm
                border.width: 1
                border.color: searchField.activeFocus ? Theme.accentDim : Theme.border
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
            model: root.rows
            currentIndex: -1
            boundsBehavior: Flickable.StopAtBounds
            activeFocusOnTab: true
            keyNavigationEnabled: true
            Accessible.role: Accessible.List
            Accessible.name: "Add source kinds"
            Keys.onPressed: function (event) {
                if (event.key === Qt.Key_Down) {
                    root.step(1)
                    event.accepted = true
                } else if (event.key === Qt.Key_Up) {
                    root.step(-1)
                    event.accepted = true
                } else if (event.key === Qt.Key_Home) {
                    list.currentIndex = root.firstKind()
                    event.accepted = true
                } else if (event.key === Qt.Key_End) {
                    list.currentIndex = root.lastKind()
                    event.accepted = true
                } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                    root.activate(list.currentIndex)
                    event.accepted = true
                }
            }

            delegate: Item {
                id: menuRow
                width: list.width
                height: modelData.section ? 24 : 48
                Accessible.role: modelData.section ? Accessible.StaticText : Accessible.ListItem
                Accessible.name: modelData.section
                                 ? String(modelData.label)
                                 : String(modelData.label) + ", " + String(modelData.help)

                // Section header.
                Text {
                    visible: modelData.section
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: 12
                    text: modelData.section ? String(modelData.label).toUpperCase() : ""
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    font.bold: true
                    font.letterSpacing: 1.0
                }

                // Kind row.
                Rectangle {
                    anchors.fill: parent
                    anchors.margins: 3
                    visible: !modelData.section
                    radius: Theme.radiusSm
                    color: ListView.isCurrentItem ? Theme.accentSoft
                           : (menuHover.hovered ? Theme.hover : "transparent")
                    opacity: engineBridge.loaded ? 1 : 0.45
                }

                HoverHandler { id: menuHover }

                MouseArea {
                    anchors.fill: parent
                    enabled: !modelData.section
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        list.forceActiveFocus()
                        list.currentIndex = index
                        root.activate(index)
                    }
                }

                Column {
                    visible: !modelData.section
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    Row {
                        width: parent.width
                        spacing: 6

                        Text {
                            text: !modelData.section ? String(modelData.label) : ""
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: 11
                            font.weight: Font.DemiBold
                        }

                        Text {
                            text: !modelData.section ? String(modelData.state) : ""
                            // On the current row the fill is accentSoft over the
                            // popup surface; both faint (3.2:1) and accent
                            // (4.17:1 Broadcast) fail there, text is 13:1.
                            color: (ListView.isCurrentItem || menuHover.hovered)
                                   ? Theme.text : (modelData.pick ? Theme.accent
                                                                  : Theme.faint)
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    Text {
                        width: parent.width
                        text: !modelData.section ? String(modelData.help) : ""
                        color: (ListView.isCurrentItem || menuHover.hovered)
                               ? Theme.text : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }
            }

            Text {
                anchors.centerIn: parent
                width: parent.width - 24
                visible: root.rows.length === 0
                text: engineBridge.loaded ? "No source kind matches" : "Engine starting…"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 11
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
            }
        }
    }
}
