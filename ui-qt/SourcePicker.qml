import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One picker for every enumerated list: monitors, windows, cameras, audio devices, scenes,
// collection items and the OBS plugin source types. The rows come from
// EngineBridge.choicesFor(), so this file knows no device shape and no kind: the caller passes
// the catalog field's `source` name. A row with `section: true` is a group header (the OBS type
// list groups by the only axis its ABI reports: video versus audio-only).
//
// States, all from real bridge state — never an empty list with no explanation:
//   enumerated lists (monitors/windows/cameras/audio/obs types)  loading / error / ready-empty,
//   each with Refresh (the only action that changes anything);
//   collection lists (scenes / collection items)  always current, so no Refresh is drawn;
//   OBS types  the host block above the list (state, reason, how to fix it) plus Refresh.
// Filtering only narrows the rows; a section whose rows are all filtered out is dropped, and the
// keyboard cursor is moved to a real row so Enter can never activate a hidden one.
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
    height: Math.min(540, Overlay.overlay ? Overlay.overlay.height - 48 : 540)
    padding: 0
    anchors.centerIn: Overlay.overlay

    property var entries: []
    property var filtered: []
    property string query: ""

    readonly property bool searchable: root.hostList || root.sourceName === "windows"
                                       || root.sourceName === "cameras"
                                       || root.sourceName === "scenes"
                                       || root.sourceName === "collection_items"
                                       || root.sourceName === "windows.process_name"
                                       || root.entries.length > 5
    // The OBS type list is a host round trip with a state of its own; the block above the list
    // says what the ABI reported instead of showing an empty list with no explanation.
    readonly property bool hostList: sourceName === "obs_plugins"
    // Collection-backed lists are already current; Refresh would do nothing, so it is not drawn.
    readonly property bool refreshable: root.hostList
                                        || root.sourceName === "monitors"
                                        || root.sourceName === "windows"
                                        || root.sourceName === "windows.process_name"
                                        || root.sourceName === "cameras"
                                        || root.sourceName === "audio_inputs"
                                        || root.sourceName === "audio_outputs"
    // The deviceLists state key for this list ("" for a collection-backed list).
    readonly property string listKey: root.sourceName === "monitors" ? "monitors"
                                    : (root.sourceName === "windows"
                                       || root.sourceName === "windows.process_name")
                                      ? "windows"
                                    : root.sourceName === "cameras" ? "cameras"
                                    : (root.sourceName === "audio_inputs"
                                       || root.sourceName === "audio_outputs") ? "audio"
                                    : root.hostList ? "obs_plugins" : ""
    // `idle` when this list has no enumerated state of its own.
    readonly property string listState: {
        if (root.listKey === "")
            return "idle"
        const state = engineBridge.deviceListStates[root.listKey]
        return state === undefined || state === null ? "idle" : String(state)
    }

    function statusTitle() {
        if (!root.hostList)
            return ""
        const host = engineBridge.obsHost
        const state = host.state !== undefined ? String(host.state) : ""
        if (state === "ready")
            return host.version !== undefined && String(host.version) !== ""
                   ? "OBS " + String(host.version) : "OBS source types"
        if (state === "starting")
            return "Starting the OBS plugin host"
        if (state === "not_found")
            return "OBS plugin sources are unavailable"
        if (state === "error")
            return "The OBS plugin host did not answer"
        return "OBS source types"
    }

    function statusDetail() {
        if (!root.hostList)
            return ""
        const host = engineBridge.obsHost
        const state = host.state !== undefined ? String(host.state) : ""
        const reason = host.reason !== undefined ? String(host.reason) : ""
        const message = host.message !== undefined ? String(host.message) : ""
        if (state === "ready") {
            let typeRows = 0
            for (let i = 0; i < root.entries.length; ++i) {
                if (root.entries[i].section !== true)
                    typeRows += 1
            }
            if (typeRows === 0)
                return "OBS is installed but reports no source types."
            return message
        }
        if (state === "starting")
            return "Another request is already scanning. The first run can take a while."
        if (reason === "host_missing" || (state === "not_found" && reason === ""))
            return "ferrous-obs-host is missing" + (host.hostPath !== undefined
                    && String(host.hostPath) !== "" ? " (" + String(host.hostPath) + ")" : "")
                   + ". Copy it beside the app or set FERROUS_OBS_HOST."
        if (reason === "obs_missing")
            return "OBS Studio isn't installed (OBS plugin sources run on its libobs)."
                    + (host.obsDir !== undefined && String(host.obsDir) !== ""
                       ? " Looked in " + String(host.obsDir) + "." : "")
        if (message !== "")
            return message
        return reason !== "" ? reason : "Press Refresh to ask the host again."
    }

    function statusWarn() {
        if (!root.hostList)
            return false
        const state = engineBridge.obsHost.state !== undefined
                      ? String(engineBridge.obsHost.state) : ""
        return state === "error" || state === "not_found"
    }

    // The generic block for an enumerated list that has no host of its own.
    function deviceTitle() {
        if (root.hostList || root.listKey === "")
            return ""
        if (root.listState === "loading")
            return "Enumerating " + root.subject.toLowerCase() + "…"
        if (root.listState === "error")
            return "The " + root.subject.toLowerCase() + " list could not be read"
        if (root.listState === "ready" && root.entryCount() === 0)
            return "The engine found no " + root.subject.toLowerCase()
                   + (root.subject.slice(-1) === "s" ? "" : "s")
        return ""
    }

    function deviceDetail() {
        if (root.hostList || root.listKey === "")
            return ""
        if (root.listState === "loading")
            return "The list fills when the enumeration worker answers; Refresh asks again."
        if (root.listState === "error")
            return "Nothing was returned; Refresh asks the engine to enumerate again."
        if (root.listState === "ready" && root.entryCount() === 0)
            return "The enumeration succeeded and returned nothing. Refresh asks again."
        return ""
    }

    function deviceWarn() {
        return !root.hostList && root.listState === "error"
    }

    function entryCount() {
        let n = 0
        for (let i = 0; i < root.entries.length; ++i) {
            if (root.entries[i].section !== true)
                n += 1
        }
        return n
    }

    function reload() {
        if (engineBridge === null)
            return
        engineBridge.refreshChoices(root.sourceName)
        root.entries = engineBridge.choicesFor(root.sourceName)
        root.applyFilter()
        if (root.preferredIndex >= 0 && root.preferredIndex < root.filtered.length
                && root.filtered[root.preferredIndex].section !== true) {
            list.currentIndex = root.preferredIndex
        } else {
            const selected = root.selectedIndex()
            list.currentIndex = selected >= 0 ? selected : root.firstRow()
        }
    }

    function rescan() {
        if (!root.refreshable)
            return
        engineBridge.rescanChoices(root.sourceName)
        root.reload()
    }

    function firstRow() {
        for (let i = 0; i < root.filtered.length; ++i) {
            if (root.filtered[i].section !== true)
                return i
        }
        return -1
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
        // With a search on, a section header whose rows were all filtered out is noise.
        if (q !== "") {
            const kept = []
            for (let i = 0; i < out.length; ++i) {
                if (out[i].section === true) {
                    let hasRow = false
                    for (let j = i + 1; j < out.length && out[j].section !== true; ++j)
                        hasRow = true
                    if (!hasRow)
                        continue
                }
                kept.push(out[i])
            }
            root.filtered = kept
        } else {
            root.filtered = out
        }
        root.ensureCurrent()
    }

    // The cursor may not rest on a header or on a row the filter removed: Enter
    // would activate something that is not on screen.
    function ensureCurrent() {
        if (root.filtered.length === 0) {
            list.currentIndex = -1
            return
        }
        if (list.currentIndex >= 0 && list.currentIndex < root.filtered.length
                && root.filtered[list.currentIndex].section !== true)
            return
        const selected = root.selectedIndex()
        list.currentIndex = selected >= 0 ? selected : root.firstRow()
    }

    function selectedIndex() {
        for (let i = 0; i < root.filtered.length; ++i) {
            if (root.filtered[i].section === true)
                continue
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
        if (entry.section === true)
            return
        root.picked(entry)
        root.close()
    }

    function step(delta) {
        if (root.filtered.length === 0)
            return
        let index = list.currentIndex < 0 ? 0 : list.currentIndex
        for (let guard = 0; guard < root.filtered.length; ++guard) {
            index = Math.max(0, Math.min(root.filtered.length - 1, index + delta))
            if (root.filtered[index].section !== true)
                break
            if (index === 0 || index === root.filtered.length - 1)
                break
        }
        list.currentIndex = index
        list.positionViewAtIndex(list.currentIndex, ListView.Contain)
    }

    function clearQuery() {
        root.query = ""
        searchField.text = ""
        root.applyFilter()
        searchField.forceActiveFocus()
    }

    onOpened: {
        root.query = ""
        searchField.text = ""
        root.reload()
        if (root.searchable)
            searchField.forceActiveFocus()
        else
            list.forceActiveFocus()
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

        Accessible.role: Accessible.Dialog
        Accessible.name: root.subject + " picker"
        Accessible.description: qsTr("Type to filter. Up and Down move, Enter picks, "
                                     + "Escape closes.")

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Theme.pad
            spacing: Theme.space3

            Text {
                text: root.subject.toUpperCase()
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Text {
                Layout.fillWidth: true
                text: root.filtered.length + " of " + root.entries.length
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            FerrousButton {
                visible: root.refreshable
                text: root.listState === "loading" ? qsTr("Refreshing…") : qsTr("Refresh")
                compact: true
                enabled: root.listState !== "loading"
                Accessible.name: qsTr("Refresh the %1 list").arg(root.subject.toLowerCase())
                onClicked: root.rescan()

                FerrousToolTip {
                    text: qsTr("Asks the engine to enumerate again (on a worker thread)")
                    shown: parent.hovered
                }
            }

            FerrousButton {
                text: qsTr("Close")
                compact: true
                onClicked: root.close()
            }
        }

        // What the host reported (OBS type list only): a spinner-free state word, the reason and
        // a line that says how to fix it. Never an empty list with no text.
        Rectangle {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.pad
            Layout.rightMargin: Theme.pad
            Layout.bottomMargin: 6
            visible: root.hostList
            implicitHeight: statusColumn.implicitHeight + 12
            radius: Theme.radiusSm
            color: root.statusWarn() ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.12)
                                     : Theme.surface
            border.width: 1
            border.color: root.statusWarn() ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.5)
                                            : Theme.border

            ColumnLayout {
                id: statusColumn
                anchors.fill: parent
                anchors.margins: 6
                spacing: Theme.space1

                Text {
                    Layout.fillWidth: true
                    text: root.statusTitle()
                    color: root.statusWarn() ? Theme.warn : Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.bold: true
                    elide: Text.ElideRight
                }

                Text {
                    Layout.fillWidth: true
                    visible: text !== ""
                    text: root.statusDetail()
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                }
            }

            Accessible.role: root.statusWarn() ? Accessible.AlertMessage : Accessible.StaticText
            Accessible.name: root.statusWarn() ? root.statusTitle() + ". " + root.statusDetail()
                                               : root.statusTitle()
        }

        // The same statement for an enumerated list with no host of its own: loading, failed, or
        // ready-and-empty. A collection-backed list draws nothing here (it is already current).
        Rectangle {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.pad
            Layout.rightMargin: Theme.pad
            Layout.bottomMargin: 6
            visible: root.deviceTitle() !== ""
            implicitHeight: deviceColumn.implicitHeight + 12
            radius: Theme.radiusSm
            color: root.deviceWarn() ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.12)
                                     : Theme.surface
            border.width: 1
            border.color: root.deviceWarn()
                          ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.5) : Theme.border

            ColumnLayout {
                id: deviceColumn
                anchors.fill: parent
                anchors.margins: 6
                spacing: Theme.space1

                Text {
                    Layout.fillWidth: true
                    text: root.deviceTitle()
                    color: root.deviceWarn() ? Theme.warn : Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.bold: true
                    elide: Text.ElideRight
                }

                Text {
                    Layout.fillWidth: true
                    visible: text !== ""
                    text: root.deviceDetail()
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                }
            }

            Accessible.role: root.deviceWarn() ? Accessible.AlertMessage : Accessible.StaticText
            Accessible.name: root.deviceTitle() + ". " + root.deviceDetail()
        }

        // Search row: the filter and its one clear key.
        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.pad
            Layout.rightMargin: Theme.pad
            Layout.bottomMargin: 6
            spacing: Theme.space2
            visible: root.searchable

            FerrousField {
                id: searchField
                Layout.fillWidth: true
                fill: Theme.mockWell
                placeholderText: qsTr("Search %1…").arg(root.subject.toLowerCase())
                Accessible.name: qsTr("Filter the %1 list").arg(root.subject.toLowerCase())
                onTextEdited: {
                    root.query = text
                    root.applyFilter()
                }
                Keys.onDownPressed: {
                    list.forceActiveFocus()
                    if (list.currentIndex < 0)
                        list.currentIndex = root.firstRow()
                }
                Keys.onReturnPressed: root.activate(list.currentIndex)
                Keys.onEnterPressed: root.activate(list.currentIndex)
            }

            FerrousButton {
                visible: root.query !== ""
                iconOnly: true
                iconName: "close"
                implicitHeight: Theme.controlMd
                implicitWidth: Theme.controlMd
                Accessible.name: qsTr("Clear the search")
                onClicked: root.clearQuery()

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
            model: root.filtered
            currentIndex: -1
            boundsBehavior: Flickable.StopAtBounds
            activeFocusOnTab: true
            keyNavigationEnabled: true
            Accessible.role: Accessible.List
            Accessible.name: root.subject + " list, " + root.filtered.length + " entries"
            Accessible.description: qsTr("Up and Down move, Home and End jump, Enter picks.")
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
                height: modelData.section === true ? 24 : 46
                Accessible.role: modelData.section === true ? Accessible.StaticText
                                                            : Accessible.ListItem
                Accessible.name: modelData.section === true
                                 ? String(modelData.label)
                                 : (modelData.label !== undefined ? String(modelData.label) : "")
                                   + ", " + (modelData.detail !== undefined
                                             ? String(modelData.detail) : "")
                Accessible.selected: modelData.section !== true && ListView.isCurrentItem

                // Group header (the OBS type list: video vs audio-only).
                Text {
                    visible: modelData.section === true
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.leftMargin: Theme.space4
                    text: modelData.section === true ? String(modelData.label).toUpperCase() : ""
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.bold: true
                    font.letterSpacing: 1.0
                }

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: 3
                    visible: modelData.section !== true
                    radius: Theme.radiusSm
                    color: ListView.isCurrentItem ? Theme.accentSoft
                           : (pickHover.hovered ? Theme.hover : "transparent")
                }

                HoverHandler { id: pickHover }

                MouseArea {
                    anchors.fill: parent
                    enabled: modelData.section !== true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        list.forceActiveFocus()
                        list.currentIndex = index
                        root.activate(index)
                    }
                }

                Column {
                    visible: modelData.section !== true
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: Theme.space4
                    anchors.rightMargin: Theme.space4
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Text {
                        width: parent.width
                        text: modelData.section === true ? ""
                              : (modelData.label !== undefined ? String(modelData.label) : "")
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontBody
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        text: modelData.section === true ? ""
                              : (modelData.detail !== undefined ? String(modelData.detail) : "")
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

            // Empty states: no rows at all (the list or the collection is empty) and no match for
            // the filter are different facts, and the action differs too.
            Column {
                anchors.centerIn: parent
                width: parent.width - 32
                spacing: Theme.space3
                visible: root.filtered.length === 0

                Text {
                    width: parent.width
                    text: root.entries.length === 0
                          ? (root.hostList && root.statusWarn()
                             ? qsTr("Nothing to list — see the state above.")
                             : root.listState === "error"
                               ? qsTr("The list could not be read — Refresh asks again.")
                               : root.listState === "loading"
                                 ? qsTr("Enumerating…")
                                 : root.refreshable
                                   ? qsTr("The engine returned no %1 entries.")
                                     .arg(root.subject.toLowerCase())
                                   : qsTr("The collection has no %1 to pick.")
                                     .arg(root.subject.toLowerCase()))
                          : qsTr("No match for: %1").arg(root.query)
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingTable
                    lineHeightMode: Text.FixedHeight
                }

                FerrousButton {
                    anchors.horizontalCenter: parent.horizontalCenter
                    visible: root.query !== ""
                    text: qsTr("Clear search")
                    compact: true
                    onClicked: root.clearQuery()
                }

                FerrousButton {
                    anchors.horizontalCenter: parent.horizontalCenter
                    visible: root.query === "" && root.entries.length === 0 && root.refreshable
                    text: qsTr("Refresh")
                    compact: true
                    enabled: root.listState !== "loading"
                    Accessible.name: qsTr("Refresh the %1 list").arg(root.subject.toLowerCase())
                    onClicked: root.rescan()
                }
            }
        }
    }
}
