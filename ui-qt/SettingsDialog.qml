import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

// Settings — the 8-tab window generated from `ferrous.config.schema/1`.
//
// An in-window Popup (no native child HWNDs, no KDDW dock, no schema bump).
// Every label, range, default, option and visibility rule comes from the config
// service; QML only chooses a widget by `kind`. The document is the engine's
// whole settings object; edits mutate it, Apply sends the whole document, and a
// preset load only marks the window dirty.
//
// Type sizes are integers on purpose: Qt 6.8.3 qml.exe rejects fractional
// font.pixelSize at load time.
Popup {
    id: settingsDialog

    // Settings → "Migrate from the classic app…": the shell opens the first-run
    // wizard again. Settings stays a generic schema window; the migration
    // dialog owns the consent, so this is only a request signal.
    signal migrateRequested()

    property string activeTabId: "general"
    property bool advancedOpen: false
    property string highlightPath: ""
    property string pendingScrollPath: ""
    property string presetName: "Preset"
    property string lastActionText: ""

    readonly property var activeTab: tabForId(activeTabId)
    readonly property bool hotkeysTab: activeTabId === "hotkeys"
    readonly property bool remoteTab: activeTabId === "remote"
    readonly property int activeTabFieldCount: fieldCountForTab(activeTab)
    readonly property int activeAdvancedCount: advancedCountForTab(activeTab)
    readonly property bool searching: configBridge.searchQuery.trim() !== ""

    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.max(560, Math.min(720, (parent ? parent.width : 720) - 48))
    height: Math.max(420, Math.min(590, (parent ? parent.height : 590) - 48))
    modal: true
    dim: true
    focus: true
    padding: 0
    closePolicy: Popup.CloseOnEscape
    objectName: "settingsDialog"

    onClosed: {
        saveAsPopup.close()
        highlightPath = ""
    }

    function openDialog() {
        // Re-read the live document when there are no local edits; a dirty
        // window is never overwritten just by reopening.
        configBridge.refreshDocument(!configBridge.dirty)
        activeTabId = configBridge.tabs.length > 0 ? configBridge.tabs[0].id : "general"
        advancedOpen = false
        highlightPath = ""
        lastActionText = ""
        configBridge.searchQuery = ""
        searchField.text = ""
        configBridge.refreshPresets()
        open()
        forceActiveFocus()
    }

    function closeDialog() {
        close()
    }

    // --verify a11y case: focus a rail tab through the keyboard reason and
    // report whether the 2 px ring is on. `index` counts the schema tabs, then
    // "Remote control" at the end.
    function focusRailButton(index) {
        const count = railRepeater.count
        const item = index < count ? railRepeater.itemAt(index) : remoteRailButton
        if (!item)
            return false
        item.forceActiveFocus(Qt.TabFocusReason)
        return item.visualFocus
    }

    function railButtonCount() {
        return railRepeater.count + 1
    }

    function tabForId(id) {
        for (var i = 0; i < configBridge.tabs.length; ++i) {
            if (configBridge.tabs[i].id === id)
                return configBridge.tabs[i]
        }
        return null
    }

    function fieldCountForTab(tab) {
        if (tab === null)
            return remoteTab ? 4 : 0
        var count = 0
        for (var g = 0; g < tab.groups.length; ++g)
            count += tab.groups[g].fields.length
        // The Remote tab renders the schema `remote` group in its own card.
        if (tab.id === "advanced")
            count -= remoteGroupFieldCount(tab)
        return count
    }

    function remoteGroupFieldCount(tab) {
        if (tab === null)
            return 0
        for (var g = 0; g < tab.groups.length; ++g) {
            if (tab.groups[g].id === "remote")
                return tab.groups[g].fields.length
        }
        return 0
    }

    function advancedCountForTab(tab) {
        if (tab === null)
            return 0
        var count = 0
        for (var g = 0; g < tab.groups.length; ++g) {
            var fields = tab.groups[g].fields
            for (var f = 0; f < fields.length; ++f) {
                if (fields[f].advanced === true)
                    count += 1
            }
        }
        return count
    }

    function visibleFieldsForGroup(group) {
        var out = []
        if (group === undefined || group === null)
            return out
        // `remote.*` is edited in the Remote tab's card, not as plain rows.
        if (group.id === "remote")
            return out
        for (var i = 0; i < group.fields.length; ++i) {
            var field = group.fields[i]
            if (field.advanced === true && !advancedOpen)
                continue
            out.push(field)
        }
        return out
    }

    function selectTab(id) {
        activeTabId = id
        advancedOpen = false
        highlightPath = ""
        configBridge.searchQuery = ""
        searchField.text = ""
        contentScroll.contentItem.contentY = 0
    }

    function jumpToField(field) {
        if (field === undefined || field === null)
            return
        // The schema `remote` group is rendered by the Remote tab card.
        if (field.path !== undefined && field.path.indexOf("remote.") === 0) {
            activeTabId = "remote"
            if (field.advanced === true)
                advancedOpen = true
            highlightPath = field.path
            configBridge.searchQuery = ""
            searchField.text = ""
            pendingScrollPath = field.path
            scrollTimer.restart()
            return
        }
        var target = configBridge.fieldForPath(field.path)
        if (target === null || target.path === undefined) {
            lastActionText = "No Settings row for " + field.path
            return
        }
        activeTabId = target.tabId
        if (target.advanced === true)
            advancedOpen = true
        highlightPath = target.path
        configBridge.searchQuery = ""
        searchField.text = ""
        pendingScrollPath = target.path
        scrollTimer.restart()
    }

    function jumpToPath(path) {
        var target = configBridge.fieldForPath(path)
        if (target === null || target.path === undefined) {
            lastActionText = "No Settings row for " + path
            return
        }
        jumpToField(target)
    }

    function allFieldRows() {
        var rows = []
        function walk(item) {
            if (item === null || item === undefined)
                return
            var children = item.children
            if (children === undefined)
                return
            for (var i = 0; i < children.length; ++i) {
                var child = children[i]
                if (child.isSettingsField === true)
                    rows.push(child)
                walk(child)
            }
        }
        walk(contentColumn)
        return rows
    }

    function scrollToPath(path) {
        var rows = allFieldRows()
        for (var i = 0; i < rows.length; ++i) {
            if (rows[i].path === path) {
                var y = rows[i].mapToItem(contentColumn, 0, 0).y
                contentScroll.contentItem.contentY = Math.max(0, y - 14)
                return true
            }
        }
        return false
    }

    function urlToPath(url) {
        var text = "" + url
        if (text.indexOf("file:///") === 0)
            text = text.substring(8)
        else if (text.indexOf("file://") === 0)
            text = text.substring(7)
        try {
            return decodeURIComponent(text)
        } catch (error) {
            return text
        }
    }

    function presetNameAt(index) {
        if (index < 0 || index >= configBridge.presets.length)
            return ""
        return configBridge.presets[index].name
    }

    // Evidence/status report for the Remote control card. Contains no secret:
    // only whether a password is set.
    function remoteSectionReport() {
        return JSON.stringify({
            "open": visible,
            "tab": activeTabId,
            "available": remoteBridge.available,
            "state": remoteBridge.state,
            "enabled": remoteBridge.enabled,
            "toggle": remoteEnableBox.checked,
            "network": remoteBridge.allowNetwork,
            "networkToggle": remoteNetworkBox.checked,
            "hasPassword": remoteBridge.hasPassword,
            "port": remoteBridge.port,
            "boundPort": remoteBridge.boundPort,
            "clients": remoteBridge.clients,
            "calls": remoteBridge.callCount,
            "events": remoteBridge.eventCount,
            "lastError": remoteBridge.lastError
        })
    }

    function applyPresetToName() {
        var name = presetCombo.currentText
        if (name !== "")
            configBridge.loadPreset(name)
    }

    Timer {
        id: scrollTimer
        interval: 40
        repeat: false
        onTriggered: {
            if (!settingsDialog.scrollToPath(settingsDialog.pendingScrollPath))
                settingsDialog.scrollToPath(settingsDialog.pendingScrollPath)
        }
    }

    background: Rectangle {
        color: Theme.modalFill
        radius: Theme.radius
        border.width: 1
        border.color: Theme.border
    }

    contentItem: Item {
        implicitWidth: 720
        implicitHeight: 590

        Column {
            anchors.fill: parent
            spacing: 0

            // ------------------------------------------------------------ header
            Item {
                width: parent.width
                height: 50

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Text {
                        text: "Settings"
                        color: Theme.text
                        font.family: Theme.displayFont
                        font.pixelSize: Theme.fontHeading
                        font.bold: true
                    }

                    Text {
                        text: "Generated from ferrous.config.schema/1  ·  "
                              + configBridge.tabCount + " tabs  ·  "
                              + configBridge.fieldCount + " fields"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 16
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    Rectangle {
                        width: abiText.implicitWidth + 16
                        height: 22
                        radius: Theme.radiusSm
                        color: Theme.panelFill
                        border.width: 1
                        border.color: Theme.border

                        Text {
                            id: abiText
                            anchors.centerIn: parent
                            text: "config " + (configBridge.abiVersion !== ""
                                               ? configBridge.abiVersion : "unavailable")
                            color: configBridge.available ? Theme.muted : Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    FerrousButton {
                        text: "Close"
                        compact: true
                        onClicked: settingsDialog.closeDialog()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ------------------------------------------------------------ search
            Item {
                width: parent.width
                height: 38

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 18
                    anchors.rightMargin: 18
                    spacing: Theme.space3

                    TextField {
                        id: searchField
                        Layout.fillWidth: true
                        implicitHeight: 26
                        selectByMouse: true
                        placeholderText: "Search every tab — label, help, keywords or path"
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        color: Theme.text
                        leftPadding: 8
                        rightPadding: 8
                        topPadding: 0
                        bottomPadding: 0
                        background: Rectangle {
                            color: Theme.panelFill
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: searchField.activeFocus ? Theme.accent : Theme.border
                        }
                        onTextChanged: {
                            if (configBridge.searchQuery !== text)
                                configBridge.searchQuery = text
                        }
                    }

                    Text {
                        visible: settingsDialog.searching
                        text: configBridge.filteredFields.length + " match"
                              + (configBridge.filteredFields.length === 1 ? "" : "es")
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    FerrousButton {
                        text: "Clear"
                        compact: true
                        enabled: searchField.text !== ""
                        onClicked: {
                            searchField.text = ""
                            configBridge.searchQuery = ""
                        }
                    }
                }

                Connections {
                    target: configBridge
                    function onSearchChanged() {
                        if (configBridge.searchQuery === "" && searchField.text !== "")
                            searchField.text = ""
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // -------------------------------------------------------------- body
            RowLayout {
                width: parent.width
                height: 375
                spacing: 0
                enabled: !configBridge.busy

                // Tab rail: one button per schema tab.
                Rectangle {
                    Layout.preferredWidth: 138
                    Layout.fillHeight: true
                    color: Theme.chrome

                    Column {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 8
                        spacing: Theme.space1

                        Repeater {
                            id: railRepeater
                            model: configBridge.tabs

                            FerrousButton {
                                required property var modelData

                                width: parent.width
                                height: 32
                                text: modelData.label
                                compact: true
                                selected: settingsDialog.activeTabId === modelData.id
                                // NVDA: the rail is a tab list, and the current
                                // tab is reported as selected.
                                Accessible.role: Accessible.PageTab
                                Accessible.name: modelData.label
                                Accessible.selected: settingsDialog.activeTabId === modelData.id
                                onClicked: settingsDialog.selectTab(modelData.id)
                            }
                        }

                        // Remote control is not a schema tab: it has a live
                        // server state and a masked password field the generic
                        // SettingsField renderer cannot express.
                        FerrousButton {
                            id: remoteRailButton
                            width: parent.width
                            height: 32
                            text: "Remote control"
                            compact: true
                            selected: settingsDialog.remoteTab
                            Accessible.role: Accessible.PageTab
                            Accessible.name: qsTr("Remote control")
                            Accessible.selected: settingsDialog.remoteTab
                            onClicked: settingsDialog.selectTab("remote")
                        }
                    }

                    Rectangle {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 12
                        height: 1
                        color: Theme.lineSoft
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 10
                        text: configBridge.documentLive ? "live engine document"
                                                         : "defaults (engine not running)"
                        color: configBridge.documentLive ? Theme.faint : Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                Rectangle {
                    Layout.preferredWidth: 1
                    Layout.fillHeight: true
                    color: Theme.lineSoft
                }

                // Tab content or cross-tab search results.
                ScrollView {
                    id: contentScroll
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    clip: true
                    contentWidth: availableWidth
                    ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                    ScrollBar.vertical.policy: ScrollBar.AsNeeded

                    Column {
                        id: contentColumn
                        width: contentScroll.availableWidth
                        spacing: 0

                        // ---- search results
                        Column {
                            width: parent.width
                            visible: settingsDialog.searching
                            spacing: 0

                            Repeater {
                                model: configBridge.filteredFields

                                Rectangle {
                                    id: resultRow

                                    required property var modelData
                                    required property int index

                                    width: contentColumn.width
                                    height: 44
                                    color: resultHover.hovered ? Theme.hoverSurface
                                                               : index % 2 === 0 ? "transparent"
                                                                                 : Theme.chrome

                                    HoverHandler { id: resultHover }
                                    TapHandler {
                                        onTapped: settingsDialog.jumpToField(resultRow.modelData)
                                    }

                                    Column {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.leftMargin: 14
                                        anchors.rightMargin: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        spacing: Theme.space1

                                        Text {
                                            width: parent.width
                                            text: resultRow.modelData.tabLabel + "  /  "
                                                  + resultRow.modelData.groupLabel + "  /  "
                                                  + resultRow.modelData.path
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            width: parent.width
                                            text: resultRow.modelData.label
                                            color: Theme.text
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            elide: Text.ElideRight
                                        }
                                    }
                                }
                            }

                            Text {
                                width: parent.width
                                visible: configBridge.filteredFields.length === 0
                                text: "No field matches '" + configBridge.searchQuery + "'."
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                horizontalAlignment: Text.AlignHCenter
                                topPadding: 28
                            }
                        }

                        // ---- active tab
                        Column {
                            width: parent.width
                            visible: !settingsDialog.searching
                            spacing: 0

                            Item {
                                width: parent.width
                                height: 34

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 14
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: settingsDialog.hotkeysTab ? "Hotkeys"
                                          : settingsDialog.remoteTab ? "Remote control"
                                          : settingsDialog.activeTab !== null
                                            ? settingsDialog.activeTab.label : ""
                                    color: Theme.text
                                    font.family: Theme.displayFont
                                    font.pixelSize: Theme.fontTitle
                                    font.bold: true
                                }

                                Row {
                                    anchors.right: parent.right
                                    anchors.rightMargin: 14
                                    anchors.verticalCenter: parent.verticalCenter
                                    spacing: Theme.space3

                                    Text {
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: settingsDialog.hotkeysTab
                                              ? hotkeysBridge.registrationCount + " registered"
                                              : settingsDialog.activeTabFieldCount + " field"
                                                + (settingsDialog.activeTabFieldCount === 1 ? "" : "s")
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }

                                    FerrousButton {
                                        visible: !settingsDialog.hotkeysTab
                                                 && settingsDialog.activeAdvancedCount > 0
                                        text: settingsDialog.advancedOpen
                                              ? "Hide advanced"
                                              : "Show " + settingsDialog.activeAdvancedCount
                                                + " advanced"
                                        compact: true
                                        selected: settingsDialog.advancedOpen
                                        onClicked: settingsDialog.advancedOpen =
                                                   !settingsDialog.advancedOpen
                                    }
                                }
                            }

                            // ---- Remote control (live server) ----------
                            // The settings document keeps `remote.*`; this card
                            // is the live control surface over it. The server
                            // follows every edit immediately, and the masked
                            // field is never pre-filled from the document: an
                            // empty field means "keep the stored password".
                            Column {
                                id: remoteSection
                                width: parent.width
                                visible: settingsDialog.remoteTab
                                spacing: 0

                                Item { width: 1; height: 6 }

                                // Unavailable note (missing DLL).
                                Rectangle {
                                    width: parent.width - 28
                                    x: 14
                                    height: remoteUnavailable.height + 16
                                    visible: !remoteBridge.available
                                    color: Theme.chrome
                                    border.width: 1
                                    border.color: Theme.warn
                                    radius: Theme.radiusSm

                                    Text {
                                        id: remoteUnavailable
                                        x: 10
                                        y: 8
                                        width: parent.width - 20
                                        text: "Remote control is unavailable.\n"
                                              + remoteBridge.detail
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WordWrap
                                    }
                                }

                                // Live status.
                                Rectangle {
                                    width: parent.width - 28
                                    x: 14
                                    height: remoteStatusColumn.height + 16
                                    color: Theme.panelFill
                                    border.width: 1
                                    border.color: Theme.lineSoft
                                    radius: Theme.radiusSm

                                    Column {
                                        id: remoteStatusColumn
                                        x: 10
                                        y: 8
                                        width: parent.width - 20
                                        spacing: Theme.space2

                                        Text {
                                            width: parent.width
                                            text: "SERVER · " + remoteBridge.statusText
                                            color: Theme.text
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            wrapMode: Text.WordWrap
                                        }

                                        Text {
                                            width: parent.width
                                            text: "calls " + remoteBridge.callCount
                                                  + " · dropped " + remoteBridge.droppedCalls
                                                  + " · events " + remoteBridge.eventCount
                                                  + " · library "
                                                  + (remoteBridge.available ? "loaded"
                                                                            : "missing")
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            wrapMode: Text.WordWrap
                                        }

                                        Text {
                                            width: parent.width
                                            visible: remoteBridge.lastError !== ""
                                            text: remoteBridge.lastError
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            wrapMode: Text.WordWrap
                                        }

                                        Text {
                                            width: parent.width
                                            visible: remoteBridge.lastEvents !== ""
                                            text: "last events: " + remoteBridge.lastEvents
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            wrapMode: Text.WordWrap
                                        }
                                    }
                                }

                                // Enable.
                                Item {
                                    width: parent.width
                                    height: 48

                                    Column {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 14
                                        anchors.right: parent.right
                                        anchors.rightMargin: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        spacing: Theme.space1

                                        CheckBox {
                                            id: remoteEnableBox
                                            text: "Enable remote control server"
                                            checked: remoteBridge.enabled
                                            enabled: remoteBridge.available
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            onClicked: {
                                                if (!remoteBridge.setEnabled(checked))
                                                    checked = remoteBridge.enabled
                                                remoteNotice.text = remoteBridge.lastError
                                            }
                                        }

                                        Text {
                                            x: 28
                                            text: remoteBridge.statusText
                                            color: remoteBridge.state === "running" ? Theme.accent
                                                   : remoteBridge.state === "failed" ? Theme.warn
                                                                                    : Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }
                                }

                                // Port.
                                Item {
                                    width: parent.width
                                    height: 48

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: "Port"
                                        color: Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                    }

                                    TextField {
                                        id: remotePortField
                                        anchors.left: parent.left
                                        anchors.leftMargin: 118
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 88
                                        implicitHeight: 24
                                        selectByMouse: true
                                        text: remoteBridge.port
                                        enabled: remoteBridge.available
                                        validator: IntValidator { bottom: 1024; top: 65535 }
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        color: Theme.text
                                        leftPadding: 6
                                        rightPadding: 6
                                        topPadding: 0
                                        bottomPadding: 0
                                        background: Rectangle {
                                            color: Theme.panelFill
                                            radius: Theme.radiusSm
                                            border.width: 1
                                            border.color: remotePortField.activeFocus
                                                          ? Theme.accent : Theme.border
                                        }
                                        onEditingFinished: {
                                            remoteBridge.setPort(parseInt(text))
                                            text = remoteBridge.port
                                            remoteNotice.text = remoteBridge.lastError
                                        }
                                    }

                                    Text {
                                        anchors.left: remotePortField.right
                                        anchors.leftMargin: 10
                                        anchors.right: parent.right
                                        anchors.rightMargin: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: "4455 is the obs-websocket default. 1024–65535; "
                                              + "0 lets the OS pick a free port (not saved)."
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WordWrap
                                    }

                                    Connections {
                                        target: remoteBridge
                                        function onConfigChanged() {
                                            if (!remotePortField.activeFocus)
                                                remotePortField.text = remoteBridge.port
                                        }
                                    }
                                }

                                // Password. The field starts empty on purpose.
                                Item {
                                    width: parent.width
                                    height: 54

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: "Password"
                                        color: Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                    }

                                    TextField {
                                        id: remotePasswordField
                                        anchors.left: parent.left
                                        anchors.leftMargin: 118
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 210
                                        implicitHeight: 24
                                        selectByMouse: true
                                        echoMode: TextInput.Password
                                        enabled: remoteBridge.available
                                        placeholderText: remoteBridge.hasPassword
                                                         ? "set — type to replace"
                                                         : "no password"
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        color: Theme.text
                                        leftPadding: 6
                                        rightPadding: 6
                                        topPadding: 0
                                        bottomPadding: 0
                                        background: Rectangle {
                                            color: Theme.panelFill
                                            radius: Theme.radiusSm
                                            border.width: 1
                                            border.color: remotePasswordField.activeFocus
                                                          ? Theme.accent : Theme.border
                                        }
                                        onAccepted: remoteSection.commitPassword()
                                    }

                                    FerrousButton {
                                        anchors.left: remotePasswordField.right
                                        anchors.leftMargin: 8
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: "Set"
                                        compact: true
                                        enabled: remoteBridge.available
                                                 && remotePasswordField.text.length > 0
                                        onClicked: remoteSection.commitPassword()
                                    }

                                    FerrousButton {
                                        anchors.left: remotePasswordField.right
                                        anchors.leftMargin: 58
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: "Clear"
                                        compact: true
                                        danger: true
                                        visible: remoteBridge.hasPassword
                                        enabled: remoteBridge.available
                                        onClicked: {
                                            remoteNotice.text = remoteBridge.clearPassword()
                                                ? "password cleared"
                                                : remoteBridge.lastError
                                        }
                                    }

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 118
                                        anchors.top: remotePasswordField.bottom
                                        anchors.topMargin: 2
                                        text: remoteBridge.hasPassword
                                              ? "a password is set (masked · never logged)"
                                              : "no password — this PC only"
                                        color: remoteBridge.hasPassword ? Theme.faint : Theme.warn
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                }

                                // Network access (needs the password above).
                                Item {
                                    width: parent.width
                                    height: 34

                                    CheckBox {
                                        id: remoteNetworkBox
                                        x: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: "Let other PCs on my network connect"
                                        checked: remoteBridge.allowNetwork
                                        enabled: remoteBridge.available
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontTable
                                        onClicked: {
                                            if (!remoteBridge.setAllowNetwork(checked)) {
                                                checked = remoteBridge.allowNetwork
                                                remotePasswordField.forceActiveFocus()
                                                remoteNotice.text = remoteBridge.lastError
                                            } else {
                                                remoteNotice.text = ""
                                            }
                                        }
                                    }
                                }

                                // Security warning: always visible, stronger
                                // while the listener is on every interface.
                                Rectangle {
                                    width: parent.width - 28
                                    x: 14
                                    height: remoteWarning.height + 16
                                    color: Theme.chrome
                                    border.width: 1
                                    border.color: remoteBridge.allowNetwork ? Theme.warn
                                                                           : Theme.lineSoft
                                    radius: Theme.radiusSm

                                    Text {
                                        id: remoteWarning
                                        x: 10
                                        y: 8
                                        width: parent.width - 20
                                        text: remoteBridge.allowNetwork
                                              ? "NETWORK ACCESS IS ON. Every PC that can reach "
                                                + "this port can control the studio. The server "
                                                + "requires the password above; use a long random "
                                                + "one and treat the port as public."
                                              : "Remote control with network access is "
                                                + "password-protected: turning it on requires a "
                                                + "password, and the server refuses to start on "
                                                + "the network without one."
                                        color: remoteBridge.allowNetwork ? Theme.warn : Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WordWrap
                                    }
                                }

                                // Restart / stop.
                                Item {
                                    width: parent.width
                                    height: 40

                                    Row {
                                        x: 14
                                        anchors.verticalCenter: parent.verticalCenter
                                        spacing: Theme.space3

                                        FerrousButton {
                                            text: "Restart server"
                                            compact: true
                                            enabled: remoteBridge.available
                                            onClicked: {
                                                if (remoteBridge.restart())
                                                    remoteNotice.text = "server restarted"
                                                else
                                                    remoteNotice.text = remoteBridge.lastError
                                            }
                                        }

                                        FerrousButton {
                                            text: "Stop server"
                                            compact: true
                                            enabled: remoteBridge.available
                                                     && remoteBridge.state !== "stopped"
                                            onClicked: {
                                                remoteBridge.stopServer()
                                                remoteNotice.text = "server stopped"
                                            }
                                        }
                                    }
                                }

                                Text {
                                    id: remoteNotice
                                    x: 14
                                    width: parent.width - 28
                                    height: 18
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Item { width: 1; height: 8 }

                                // Programmatic changes (Stop, Restart, a config
                                // reload) must move the two checkboxes even
                                // after a user click replaced their binding.
                                Connections {
                                    target: remoteBridge

                                    function onStateChanged() {
                                        remoteEnableBox.checked = remoteBridge.enabled
                                    }

                                    function onConfigChanged() {
                                        remoteNetworkBox.checked = remoteBridge.allowNetwork
                                    }
                                }

                                // Masked apply. Never log or echo the value;
                                // the field is cleared whether the call
                                // succeeds or fails.
                                function commitPassword() {
                                    var candidate = remotePasswordField.text
                                    if (candidate.length === 0) {
                                        remoteNotice.text = "type a password first"
                                        return
                                    }
                                    if (remoteBridge.applyPassword(candidate)) {
                                        remotePasswordField.text = ""
                                        remoteNotice.text = "password updated (masked)"
                                    } else {
                                        remotePasswordField.text = ""
                                        remoteNotice.text = remoteBridge.lastError
                                    }
                                }
                            }

                            Repeater {
                                model: settingsDialog.activeTab !== null
                                       ? settingsDialog.activeTab.groups : []

                                Column {
                                    id: groupSection
                                    required property var modelData

                                    width: contentColumn.width
                                    spacing: Theme.space1
                                    visible: settingsDialog.visibleFieldsForGroup(groupSection.modelData).length > 0

                                    Item {
                                        width: parent.width
                                        height: 30

                                        Text {
                                            anchors.left: parent.left
                                            anchors.leftMargin: 14
                                            anchors.bottom: parent.bottom
                                            anchors.bottomMargin: 3
                                            text: Theme.uppercaseHeaders
                                                  ? groupSection.modelData.label.toUpperCase()
                                                  : groupSection.modelData.label
                                            color: Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontMicro
                                            font.letterSpacing: 1
                                        }

                                        Rectangle {
                                            anchors.left: parent.left
                                            anchors.right: parent.right
                                            anchors.bottom: parent.bottom
                                            anchors.leftMargin: 14
                                            anchors.rightMargin: 14
                                            height: 1
                                            color: Theme.lineSoft
                                            opacity: 0.6
                                        }
                                    }

                                    Repeater {
                                        model: settingsDialog.visibleFieldsForGroup(groupSection.modelData)

                                        SettingsField {
                                            required property var modelData

                                            width: contentColumn.width
                                            field: modelData
                                            path: modelData.path
                                            highlighted: settingsDialog.highlightPath === modelData.path
                                                         || (settingsDialog.highlightPath !== ""
                                                             && modelData.path.indexOf(
                                                                 settingsDialog.highlightPath + ".") === 0)
                                        }
                                    }

                                    Item { width: 1; height: 6 }
                                }
                            }

                            Item { width: 1; height: 8 }
                        }

                        // ---- Registration & conflicts (read-only, bridge) ----
                        // The schema tab above edits settings.hotkeys with the
                        // chord editor (Record/Clear/Add in HotkeyListField).
                        // This panel shows what the shell actually parsed,
                        // validated, conflict-checked and registered (plus pad
                        // hotkeys and the built-in default). Apply is the only
                        // path that changes registrations.
                        Column {
                            width: parent.width
                            visible: !settingsDialog.searching && settingsDialog.hotkeysTab
                            spacing: 0

                            Item {
                                width: parent.width
                                height: 34

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: 14
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: "Registration & conflicts"
                                    color: Theme.text
                                    font.family: Theme.displayFont
                                    font.pixelSize: Theme.fontTitle
                                    font.bold: true
                                }

                                Text {
                                    anchors.right: parent.right
                                    anchors.rightMargin: 14
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: hotkeysBridge.available
                                          ? hotkeysBridge.registrationCount + " of "
                                            + hotkeysBridge.bindingCount + " registered"
                                          : "FFI unavailable"
                                    color: hotkeysBridge.available ? Theme.faint : Theme.warn
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }
                            }

                            // Status + source note.
                            Rectangle {
                                width: parent.width
                                height: noteColumn.height + 16
                                color: Theme.chrome
                                border.width: 1
                                border.color: Theme.lineSoft
                                radius: Theme.radiusSm

                                Column {
                                    id: noteColumn
                                    anchors.left: parent.left
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    anchors.leftMargin: 12
                                    anchors.rightMargin: 12
                                    spacing: Theme.space2

                                    Text {
                                        width: parent.width
                                        text: hotkeysBridge.statusText
                                        color: Theme.text
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }

                                    Text {
                                        width: parent.width
                                        text: "The list above edits settings.hotkeys: Record captures the next chord, "
                                              + "Clear unbinds a row, Add binding picks an action from the hotkey catalog. "
                                              + "Everything applies with Apply; this panel is the read-only result of "
                                              + "ferrous_hotkeys_ffi.dll validating and conflict-checking the document, "
                                              + "then the shell registering it with Windows."
                                        color: Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WordWrap
                                    }

                                    Text {
                                        width: parent.width
                                        visible: !hotkeysBridge.available
                                        text: hotkeysBridge.detail
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WrapAnywhere
                                    }

                                    Text {
                                        width: parent.width
                                        visible: hotkeysBridge.bindingCount === 0
                                        text: "No hotkeys configured. On a first run the shell registers the built-in "
                                              + hotkeysBridge.defaultChord + " → Start/Stop Recording for the A/V soak."
                                        color: Theme.warn
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WordWrap
                                    }
                                }
                            }

                            Item { width: 1; height: 8 }

                            // One row per parsed binding, in registration order.
                            Repeater {
                                model: hotkeysBridge.bindings

                                Rectangle {
                                    id: hotkeyRow

                                    required property var modelData
                                    required property int index

                                    readonly property string stateText: modelData.registered
                                        ? "REGISTERED"
                                        : modelData.status === "unavailable" ? "UNAVAILABLE"
                                        : modelData.status === "error" ? "ERROR"
                                        : modelData.status === "warning" ? "WARNING"
                                        : modelData.status === "unbound" ? "UNASSIGNED"
                                        : "NOT REGISTERED"
                                    readonly property color stateColor: modelData.registered
                                        ? Theme.ok
                                        : modelData.status === "warning" ? Theme.warn
                                        : modelData.status === "unbound" ? Theme.faint
                                        : Theme.live

                                    width: contentColumn.width
                                    height: 52
                                    color: index % 2 === 0 ? "transparent" : Theme.chrome

                                    Column {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.leftMargin: 14
                                        anchors.rightMargin: 14
                                        spacing: Theme.space1

                                        Row {
                                            width: parent.width
                                            spacing: Theme.space3

                                            Text {
                                                text: modelData.canonical !== ""
                                                      ? modelData.canonical : modelData.keys
                                                color: Theme.text
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                            }

                                            Text {
                                                text: modelData.actionLabel
                                                color: Theme.muted
                                                font.family: Theme.uiFont
                                                font.pixelSize: Theme.fontMeta
                                                elide: Text.ElideRight
                                            }

                                            Text {
                                                text: modelData.source === "pads"
                                                      ? "PAD" : modelData.source === "default"
                                                        ? "BUILT-IN" : "SETTINGS"
                                                color: Theme.faint
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMicro
                                            }

                                            Text {
                                                text: hotkeyRow.stateText
                                                color: hotkeyRow.stateColor
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMicro
                                            }

                                            Text {
                                                visible: modelData.id > 0
                                                text: "id " + modelData.id
                                                color: Theme.faint
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMicro
                                            }
                                        }

                                        Text {
                                            width: parent.width
                                            text: modelData.registrationError !== ""
                                                  ? modelData.registrationError
                                                  : modelData.message
                                            color: modelData.registered ? Theme.faint
                                                                        : hotkeyRow.stateColor
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontMicro
                                            elide: Text.ElideRight
                                        }
                                    }
                                }
                            }

                            Item { width: 1; height: 8 }
                        }
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ------------------------------------------------------------ footer
            Item {
                width: parent.width
                height: 124

                Column {
                    anchors.fill: parent
                    anchors.leftMargin: 18
                    anchors.rightMargin: 18
                    anchors.topMargin: 6
                    anchors.bottomMargin: 6
                    spacing: Theme.space2

                    // Migration is not a schema field: it is a separate, one-time
                    // consent that reads the classic egui profile. Settings only
                    // asks for it; the wizard owns the decision.
                    RowLayout {
                        width: parent.width
                        height: 26
                        spacing: Theme.space3

                        Text {
                            text: "CLASSIC APP"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 1
                        }

                        FerrousButton {
                            text: "Migrate from the classic app…"
                            compact: true
                            enabled: !configBridge.busy
                            onClicked: settingsDialog.migrateRequested()
                        }

                        Text {
                            Layout.fillWidth: true
                            text: "Re-run the first-run import wizard. Settings and the scene "
                                  + "collection are offered; the dock layout is reported only."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }
                    }

                    Rectangle { width: parent.width; height: 1; color: Theme.lineSoft }

                    // Error summary + document actions.
                    RowLayout {
                        width: parent.width
                        height: 28
                        spacing: Theme.space3

                        Text {
                            visible: configBridge.errorCount > 0
                            text: configBridge.errorCount + " error"
                                  + (configBridge.errorCount === 1 ? "" : "s") + ":"
                            color: Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.bold: true
                        }

                        Row {
                            Layout.fillWidth: true
                            spacing: Theme.space3
                            clip: true

                            Repeater {
                                model: configBridge.errors

                                Text {
                                    id: errorPath
                                    required property var modelData
                                    required property int index

                                    visible: index < 3
                                    text: modelData.path !== "" ? modelData.path : "document"
                                    color: Theme.warn
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                    width: Math.min(implicitWidth, 150)

                                    MouseArea {
                                        anchors.fill: parent
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: settingsDialog.jumpToPath(errorPath.modelData.path)
                                    }
                                }
                            }
                        }

                        Text {
                            visible: configBridge.errorCount === 0
                            Layout.fillWidth: true
                            text: configBridge.restartNotice !== ""
                                  ? configBridge.restartNotice
                                  : configBridge.valid
                                    ? "All values valid"
                                    : "Checking…"
                            color: configBridge.restartNotice !== "" ? Theme.accent : Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }

                        FerrousButton {
                            text: "Restore defaults"
                            compact: true
                            enabled: !configBridge.busy
                            onClicked: {
                                configBridge.resetDefaults()
                                settingsDialog.lastActionText = "document reset to schema defaults"
                            }
                        }

                        FerrousButton {
                            text: "Revert"
                            compact: true
                            enabled: configBridge.dirty && !configBridge.busy
                            onClicked: {
                                configBridge.revert()
                                settingsDialog.lastActionText = "edits reverted"
                            }
                        }

                        FerrousButton {
                            text: configBridge.applyState === "applying" ? "Applying…" : "Apply"
                            accent: true
                            enabled: configBridge.canApply
                            opacity: enabled ? 1.0 : 0.45
                            onClicked: {
                                settingsDialog.lastActionText = ""
                                configBridge.apply()
                            }
                        }
                    }

                    Rectangle { width: parent.width; height: 1; color: Theme.lineSoft }

                    // Presets: full settings documents, never applied on load.
                    RowLayout {
                        width: parent.width
                        height: 26
                        spacing: Theme.space3

                        Text {
                            text: "PRESET"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 1
                        }

                        ComboBox {
                            id: presetCombo
                            Layout.preferredWidth: 168
                            implicitHeight: 24
                            leftPadding: 8
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            model: {
                                var names = []
                                for (var i = 0; i < configBridge.presets.length; ++i)
                                    names.push(configBridge.presets[i].name)
                                return names
                            }
                            currentIndex: count > 0 ? 0 : -1
                            background: Rectangle {
                                color: Theme.panelFill
                                radius: Theme.radiusSm
                                border.width: 1
                                border.color: presetCombo.activeFocus ? Theme.accent
                                                                      : Theme.border
                            }
                            contentItem: Text {
                                text: presetCombo.displayText !== ""
                                      ? presetCombo.displayText : "No presets"
                                color: Theme.text
                                font: presetCombo.font
                                elide: Text.ElideRight
                                verticalAlignment: Text.AlignVCenter
                            }
                        }

                        FerrousButton {
                            text: "Load"
                            compact: true
                            enabled: configBridge.presetCount > 0 && !configBridge.presetBusy && !configBridge.busy
                            onClicked: settingsDialog.applyPresetToName()
                        }

                        FerrousButton {
                            text: "Save as…"
                            compact: true
                            enabled: !configBridge.presetBusy && !configBridge.busy
                            onClicked: {
                                settingsDialog.presetName =
                                        "Preset " + (configBridge.presetCount + 1)
                                saveAsPopup.open()
                            }
                        }

                        FerrousButton {
                            text: "Delete"
                            compact: true
                            enabled: configBridge.presetCount > 0 && !configBridge.presetBusy && !configBridge.busy
                            onClicked: {
                                var name = settingsDialog.presetNameAt(presetCombo.currentIndex)
                                if (name !== "")
                                    configBridge.deletePreset(name)
                            }
                        }

                        FerrousButton {
                            text: "Import…"
                            compact: true
                            enabled: !configBridge.presetBusy && !configBridge.busy
                            onClicked: importDialog.open()
                        }

                        FerrousButton {
                            text: "Export…"
                            compact: true
                            enabled: configBridge.presetCount > 0 && !configBridge.presetBusy && !configBridge.busy
                            onClicked: exportDialog.open()
                        }

                        Text {
                            Layout.fillWidth: true
                            text: configBridge.presetStatus
                            color: configBridge.presetStatus.indexOf("failed") >= 0
                                   ? Theme.warn : Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }
                    }

                    Text {
                        width: parent.width
                        text: settingsDialog.lastActionText !== ""
                              ? settingsDialog.lastActionText
                              : configBridge.applyText !== ""
                                ? configBridge.applyText
                                : configBridge.sourceText
                        color: configBridge.applyState === "failed"
                               || configBridge.applyState === "refused"
                               ? Theme.warn : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------- save as
    Popup {
        id: saveAsPopup

        parent: Overlay.overlay
        anchors.centerIn: parent
        width: 320
        height: 132
        modal: true
        dim: true
        focus: true
        padding: 0
        closePolicy: Popup.CloseOnEscape

        background: Rectangle {
            color: Theme.surface
            radius: Theme.radiusSm
            border.width: 1
            border.color: Theme.border
        }

        contentItem: Column {
            anchors.fill: parent
            anchors.margins: 14
            spacing: Theme.space3

            Text {
                text: "Save the current settings as a preset"
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
            }

            TextField {
                id: presetNameField
                width: parent.width
                implicitHeight: 26
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                color: Theme.text
                selectByMouse: true
                background: Rectangle {
                    color: Theme.panelFill
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: presetNameField.activeFocus ? Theme.accent : Theme.border
                }
                onTextChanged: settingsDialog.presetName = text
            }

            Row {
                spacing: Theme.space3
                anchors.right: parent.right

                FerrousButton {
                    text: "Cancel"
                    compact: true
                    onClicked: saveAsPopup.close()
                }

                FerrousButton {
                    text: "Save"
                    compact: true
                    accent: true
                    onClicked: {
                        if (settingsDialog.presetName.trim() !== "")
                            configBridge.savePreset(settingsDialog.presetName)
                        saveAsPopup.close()
                    }
                }
            }
        }

        onOpened: {
            presetNameField.text = settingsDialog.presetName
            presetNameField.forceActiveFocus()
            presetNameField.selectAll()
        }
    }

    FileDialog {
        id: importDialog
        title: "Import presets"
        fileMode: FileDialog.OpenFile
        nameFilters: ["Preset files (*.json)", "All files (*)"]
        onAccepted: configBridge.importPreset(settingsDialog.urlToPath(selectedFile))
    }

    FileDialog {
        id: exportDialog
        title: "Export preset"
        fileMode: FileDialog.SaveFile
        defaultSuffix: "json"
        nameFilters: ["Preset files (*.json)", "All files (*)"]
        onAccepted: {
            var name = settingsDialog.presetNameAt(presetCombo.currentIndex)
            if (name !== "")
                configBridge.exportPreset(settingsDialog.urlToPath(selectedFile), name)
        }
    }
}
