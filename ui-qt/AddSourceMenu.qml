import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The grouped Add Source popup. Every row is a catalog entry: the section is `group_label`, the
// order is catalog order, the state word comes from `creatable`, and the activation asks for a
// pick when the default cannot start. No source kind is named in this file: a kind that needs the
// `obs_plugins` address list gets the host's own state from the catalog's own field data.
//
// Two states get words instead of disappearing:
//   * a pick-first kind whose address list this build cannot fill (the native `plugin` kind, whose
//     `plugins` enumeration does not exist yet) stays visible and disabled with the reason;
//   * the OBS plugin source shows the host's own state. When the host is not ready the row stays
//     activatable on purpose: activating it opens the type picker, which is the only surface that
//     carries the host's reason and the Refresh key. A disabled row would hide the explanation
//     (docs/PLAN-OBS-PLUGIN-HOST.md §2.3).
//
// Empty states: no engine catalog yet, no catalog at all (with the catalog's status and a
// Refresh), and no match for the search (with Clear).
Popup {
    id: root

    property var hiddenGroups: []

    signal pickFirst(string kind)
    signal sourceAdded()

    modal: false
    focus: true
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
    width: 340
    // The caller clamps this to the room it has (the Sources dock sits low in the window).
    property real maxHeight: 500
    height: Math.min(maxHeight, root.preferredHeight())
    padding: 0

    property var rows: []
    property string query: ""

    function stateWord(kind) {
        if (kind.creatable === "pick-first")
            return "choose…"
        return "ready"
    }

    // The list behind a kind's pick-first field ("" when the kind needs no enumerable pick).
    function pickSourceFor(kind) {
        const fields = kind.fields !== undefined ? kind.fields : []
        const needs = kind.needs_pick !== undefined ? kind.needs_pick : []
        for (let i = 0; i < fields.length; ++i) {
            const field = fields[i]
            if (needs.indexOf(String(field.name)) < 0)
                continue
            if (field.source !== undefined && String(field.source) !== "")
                return String(field.source)
        }
        return ""
    }

    // Empty while the OBS host is fine (or was never asked); one short sentence otherwise.
    function obsNotice() {
        const host = engineBridge.obsHost
        const state = host.state !== undefined ? String(host.state) : ""
        if (state === "not_found") {
            const reason = host.reason !== undefined ? String(host.reason) : ""
            if (reason === "host_missing")
                return "ferrous-obs-host is missing beside the app"
            if (reason === "obs_missing")
                return "OBS Studio isn't installed (the plugin host runs on its libobs)"
            return "OBS plugin sources are unavailable"
        }
        if (state === "error")
            return host.message !== undefined && String(host.message) !== ""
                   ? String(host.message)
                   : "The OBS plugin host did not answer"
        return ""
    }

    function obsStateWord() {
        const notice = root.obsNotice()
        if (notice === "")
            return ""
        const host = engineBridge.obsHost
        const state = host.state !== undefined ? String(host.state) : ""
        return state === "error" ? "host error" : "needs OBS"
    }

    function rebuild() {
        const out = []
        const kinds = engineBridge.sourceKinds
        const keep = root.opened ? list.currentIndex : -1
        let lastGroup = ""
        const q = root.query.trim().toLowerCase()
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
                out.push({ section: true, label: String(kind.group_label), help: "",
                           kind: "", pick: false, enabled: false, warn: false })
                lastGroup = group
            }
            const neededList = root.pickSourceFor(kind)
            const available = neededList === ""
                              || engineBridge.choiceSourceAvailable(neededList)
            // The OBS type list is a host round trip; its row shows the host's state instead of a
            // plain "choose…" when the host is not there. Keyed on the catalog's field source.
            const obsNotice = neededList === "obs_plugins" ? root.obsNotice() : ""
            const obsWord = neededList === "obs_plugins" ? root.obsStateWord() : ""
            out.push({ section: false,
                       kind: String(kind.kind),
                       label: String(kind.label),
                       help: !available
                             ? "needs the " + neededList + " list, which this build "
                               + "cannot fill yet"
                             : obsNotice !== ""
                               ? obsNotice + " · activating opens the type list, where Refresh "
                                 + "asks the host again"
                               : String(kind.help),
                       state: !available ? "unavailable"
                              : obsWord !== "" ? obsWord : root.stateWord(kind),
                       warn: !available || obsWord !== "",
                       pick: kind.creatable === "pick-first",
                       // The OBS row stays activatable while its host is down: the picker is the
                       // surface that explains why and offers Refresh.
                       enabled: available })
        }
        root.rows = out
        // A device-list or host-state refresh can land while the menu is open; keep the keyboard
        // cursor on a real row so Enter still activates what is highlighted. Before the first
        // open there is no cursor and the content item has nothing to preserve.
        if (root.opened) {
            if (keep >= 0 && keep < out.length && !out[keep].section)
                list.currentIndex = keep
            else
                list.currentIndex = -1
        }
    }

    // Header row + search row + rule (≈84) plus the first nine rows at their own heights.
    function preferredHeight() {
        if (root.rows.length === 0)
            return 200
        let h = 84
        let seen = 0
        for (let i = 0; i < root.rows.length && seen < 9; ++i) {
            h += root.rows[i].section ? 24 : 48
            seen += 1
        }
        return h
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
        if (row.section || row.enabled === false)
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

    function clearSearch() {
        root.query = ""
        searchField.text = ""
        root.rebuild()
        searchField.forceActiveFocus()
    }

    onOpened: {
        root.query = ""
        searchField.text = ""
        root.rebuild()
        // The pickers need the device lists; enumerate on demand, never at launch. The OBS type
        // list starts a host and is asked for when that picker opens, not here.
        engineBridge.refreshDeviceLists(["monitors", "windows", "cameras", "audio"])
        if (root.firstKind() >= 0)
            searchField.forceActiveFocus()
    }

    Connections {
        target: engineBridge
        function onSourceCatalogChanged() { root.rebuild() }
        function onDeviceListsChanged() { root.rebuild() }
    }

    background: Rectangle {
        color: Theme.surface
        radius: Theme.radius
        border.width: 1
        border.color: Theme.border
    }

    contentItem: ColumnLayout {
        spacing: 0

        Accessible.role: Accessible.Dialog
        Accessible.name: qsTr("Add source")
        Accessible.description: qsTr("Search a source kind. Up and Down move, Enter adds, "
                                     + "Escape closes.")

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Theme.pad
            spacing: Theme.space3

            Text {
                text: "ADD SOURCE"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Text {
                Layout.fillWidth: true
                text: engineBridge.loaded ? engineBridge.sourceKinds.length + " kinds"
                                          : "Engine starting…"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            FerrousButton {
                text: "Close"
                compact: true
                onClicked: root.close()
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.pad
            Layout.rightMargin: Theme.pad
            Layout.bottomMargin: 6
            spacing: Theme.space2

            FerrousField {
                id: searchField
                Layout.fillWidth: true
                fill: Theme.mockWell
                placeholderText: qsTr("Search source kinds…")
                enabled: engineBridge.loaded
                Accessible.name: qsTr("Filter the source kinds")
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
            }

            FerrousButton {
                visible: root.query !== ""
                iconOnly: true
                iconName: "close"
                implicitHeight: Theme.controlMd
                implicitWidth: Theme.controlMd
                Accessible.name: qsTr("Clear the search")
                onClicked: root.clearSearch()

                FerrousToolTip {
                    text: qsTr("Clear the filter")
                    shown: parent.hovered
                }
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
            Accessible.name: qsTr("Add source kinds, %1 shown").arg(root.rows.length)
            Accessible.description: qsTr("Up and Down move, Enter adds the kind or opens its "
                                         + "picker.")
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
                                 : String(modelData.label) + ", " + String(modelData.state)
                                   + ", " + String(modelData.help)
                Accessible.selected: !modelData.section && ListView.isCurrentItem

                // Section header.
                Text {
                    visible: modelData.section
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: Theme.space4
                    text: modelData.section ? String(modelData.label).toUpperCase() : ""
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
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
                    opacity: !engineBridge.loaded ? 0.45
                             : (modelData.enabled === false ? 0.55 : 1)
                }

                HoverHandler { id: menuHover }

                MouseArea {
                    anchors.fill: parent
                    enabled: !modelData.section && modelData.enabled !== false
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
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
                    anchors.leftMargin: Theme.space4
                    anchors.rightMargin: Theme.space4
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Row {
                        width: parent.width
                        spacing: Theme.space3

                        Text {
                            text: !modelData.section ? String(modelData.label) : ""
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            font.weight: Font.DemiBold
                        }

                        Text {
                            text: !modelData.section ? String(modelData.state) : ""
                            color: modelData.enabled === false || modelData.warn === true
                                   ? Theme.warn
                                   : ((ListView.isCurrentItem || menuHover.hovered)
                                      ? Theme.text
                                      : (modelData.pick ? Theme.accent : Theme.faint))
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

            // Empty states: no engine catalog yet, no catalog at all, or no match.
            Column {
                anchors.centerIn: parent
                width: parent.width - 32
                spacing: Theme.space3
                visible: root.rows.length === 0

                Text {
                    width: parent.width
                    text: !engineBridge.loaded
                          ? qsTr("Engine starting…")
                          : root.query !== ""
                            ? qsTr("No source kind matches: %1").arg(root.query)
                            : qsTr("The engine reports no source kinds.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingTable
                    lineHeightMode: Text.FixedHeight
                }

                Text {
                    width: parent.width
                    visible: engineBridge.loaded && root.query === ""
                             && root.rows.length === 0
                             && engineBridge.sourceCatalogStatus !== ""
                    text: engineBridge.sourceCatalogStatus
                    color: Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }

                FerrousButton {
                    anchors.horizontalCenter: parent.horizontalCenter
                    visible: root.query !== ""
                    text: qsTr("Clear search")
                    compact: true
                    onClicked: root.clearSearch()
                }

                FerrousButton {
                    anchors.horizontalCenter: parent.horizontalCenter
                    visible: engineBridge.loaded && root.query === "" && root.rows.length === 0
                    text: qsTr("Refresh")
                    compact: true
                    Accessible.name: qsTr("Refresh the source kind catalog")
                    onClicked: engineBridge.refreshSourceCatalog()
                }
            }
        }
    }
}
