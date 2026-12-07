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
//
// Look: the label rail plus card-grouped field rows of
// docs/mockups/ui-controls-settings.html. The right-hand "Staged changes" rail
// is the bridge's real diff: ConfigBridge keeps the baseline document and now
// exposes `changes` (old/new per schema path) and `revertPath`, so the rail can
// show the mockup's rows without inventing state. The footer still carries
// errors and the applied/applying stage.
FerrousDialog {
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
    // Task A: the scene collection's transition is engine data (SceneCollection),
    // not part of ferrous.config.schema/1. It is read from collectionJson and
    // written back through engineBridge.setCollectionJson (the Scenes/Sources
    // path), so ProfileStore persists it like any other collection edit.
    property var collectionTransition: ({ "kind": { "kind": "fade" },
                                          "duration_ms": 300 })

    function refreshCollectionTransition() {
        try {
            var doc = JSON.parse(engineBridge.collectionJson)
            if (doc !== null && doc.transition !== undefined && doc.transition !== null)
                collectionTransition = doc.transition
        } catch (error) {
            // Leave the last known value; the card shows the fallback summary.
        }
    }

    // --verify: write the collection transition through the same editor path
    // the Video card uses.
    function setCollectionTransitionForVerify(value) {
        return collectionTransitionEditor.applyCollection(value)
    }

    onAccepted: {
        if (configBridge.canApply)
            configBridge.apply()
    }

    // The shared modal surface (C13) owns the scrim, shadow, header and footer.
    // 1180 x 640 matches the mockup's three-column window: 210 px rail, the
    // field pane, and the 250 px staged-changes rail.
    implicitWidth: 1180
    implicitHeight: 640
    title: qsTr("Settings")
    subtitle: configBridge.documentLive ? qsTr("Changes apply live.")
                                        : qsTr("Showing schema defaults — the engine is not running.")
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
        refreshCollectionTransition()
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

    // --verify (a11y): Page Up/Down evidence. The pane is its own Tab stop and
    // moves its own flickable, so focusing it and sending Page Down must scroll.
    function focusContentScroll() {
        contentScroll.forceActiveFocus(Qt.TabFocusReason)
        return contentScroll.activeFocus
    }

    function contentScrollY() {
        return contentScroll.contentItem ? contentScroll.contentItem.contentY : -1
    }

    function contentScrollFits() {
        if (!contentScroll.contentItem)
            return false
        return contentScroll.contentItem.contentHeight <= contentScroll.height + 1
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

    // A collection edit from elsewhere (Scenes/Sources, OBS import, the scene
    // dialog) keeps the Video card's summary in step with the engine.
    Connections {
        target: engineBridge
        function onCollectionChanged() {
            settingsDialog.refreshCollectionTransition()
        }
    }

    Connections {
        target: configBridge
        function onSearchChanged() {
            if (configBridge.searchQuery === "" && searchField.text !== "")
                searchField.text = ""
        }
    }

    // Build metadata is a tooltip, not a header chip (C15).
    headerActions: [
        FerrousField {
            id: searchField
            width: 250
            implicitHeight: 29
            placeholderText: qsTr("Search every tab - label, help, keywords or path")
            Accessible.name: qsTr("Search settings")
            Accessible.description: qsTr("Filters this dialog to every field whose label, help text, "
                                         + "keywords or schema path matches. Escape clears the "
                                         + "dialog.")
            font.pixelSize: Theme.fontBody
            onTextChanged: {
                if (configBridge.searchQuery !== text)
                    configBridge.searchQuery = text
            }
        },
        FerrousButton {
            iconOnly: true
            iconName: "info"
            Accessible.name: qsTr("Settings schema")
            FerrousToolTip {
                text: "ferrous.config.schema/1 · config "
                              + (configBridge.abiVersion !== "" ? configBridge.abiVersion
                                                               : "unavailable")
                              + " · " + configBridge.tabCount + " tabs · "
                              + configBridge.fieldCount + " fields"
                shown: parent.hovered
                hoverDelay: 300
            }
        }
    ]

    // Footer — the staged-diff line. It carries only what the bridge knows: the
    // validation errors (still clickable, they jump to the offending row) and
    // whether the document holds edits. It never prints a change count or an
    // old value: ConfigBridge exposes `dirty` and a whole-document revert, not
    // the baseline document, so "CQ 18 -> CQ 20" would have to be invented.
    footerLead: [
        Text {
            visible: configBridge.errorCount > 0 || configBridge.dirty
            text: configBridge.errorCount > 0
                  ? "●  " + configBridge.errorCount + " error"
                    + (configBridge.errorCount === 1 ? "" : "s")
                  : configBridge.changes.length > 0
                    ? "●  " + configBridge.changes.length + " unsaved change"
                      + (configBridge.changes.length === 1 ? "" : "s")
                    : "●  " + qsTr("Unsaved changes")
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
        },
        Row {
            spacing: Theme.space3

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
                    font.pixelSize: Theme.fontMeta
                    // The row is a key, not a label: hovering underlines it and
                    // the pointer says it navigates.
                    font.underline: errorPathArea.containsMouse || errorPath.activeFocus
                    elide: Text.ElideRight
                    width: Math.min(implicitWidth, 150)

                    // A mouse-only jump left the error paths as the dialog's only
                    // unnamed action. It is a real key now: focus ring, Return/Space.
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("Show the setting with the error: %1")
                                    .arg(modelData.path !== "" ? modelData.path : qsTr("document"))
                    Accessible.description: modelData.message !== undefined
                                            && modelData.message !== ""
                                            ? modelData.message
                                            : qsTr("Moves to the offending row in its tab.")
                    Keys.onReturnPressed: settingsDialog.jumpToPath(errorPath.modelData.path)
                    Keys.onEnterPressed: settingsDialog.jumpToPath(errorPath.modelData.path)
                    Keys.onSpacePressed: settingsDialog.jumpToPath(errorPath.modelData.path)

                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: -Theme.space1
                        radius: Theme.radiusXs
                        color: "transparent"
                        border.width: Theme.focusWidth
                        border.color: Theme.focusRing
                        visible: errorPath.activeFocus
                    }

                    MouseArea {
                        id: errorPathArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: settingsDialog.jumpToPath(errorPath.modelData.path)
                    }
                }
            }
        }
    ]

    footerActions: [
        FerrousButton {
            text: qsTr("Restore defaults")
            implicitHeight: Theme.controlMd
            enabled: !configBridge.busy
            Accessible.name: qsTr("Restore defaults")
            Accessible.description: configBridge.busy
                                    ? qsTr("Unavailable while the settings are being applied.")
                                    : qsTr("Resets every field in this document to the schema default. "
                                           + "Nothing is saved until Apply.")
            onClicked: {
                configBridge.resetDefaults()
                settingsDialog.lastActionText = "document reset to schema defaults"
            }
        },
        FerrousButton {
            text: qsTr("Revert")
            implicitHeight: Theme.controlMd
            enabled: configBridge.dirty && !configBridge.busy
            Accessible.name: qsTr("Revert every change")
            Accessible.description: !configBridge.dirty
                                    ? qsTr("No staged changes to revert.")
                                    : configBridge.busy
                                      ? qsTr("Unavailable while the settings are being applied.")
                                      : qsTr("%1 staged change(s) will be discarded and the saved "
                                             + "document restored.").arg(configBridge.changes.length)
            onClicked: {
                configBridge.revert()
                settingsDialog.lastActionText = "edits reverted"
            }
        },
        FerrousButton {
            text: configBridge.applyState === "applying" ? qsTr("Applying…") : qsTr("Apply")
            accent: true
            implicitHeight: Theme.controlMd
            enabled: configBridge.canApply
            Accessible.name: qsTr("Apply settings")
            Accessible.description: configBridge.canApply
                                    ? qsTr("Saves the staged changes and applies them to the engine.")
                                    : (configBridge.errorCount > 0
                                       ? qsTr("Nothing to apply: %1 value(s) are invalid.")
                                         .arg(configBridge.errorCount)
                                       : configBridge.busy
                                         ? qsTr("Already applying.")
                                         : qsTr("Nothing to apply: no staged changes."))
            onClicked: {
                settingsDialog.lastActionText = ""
                configBridge.apply()
            }
        }
    ]

    footerText: settingsDialog.lastActionText !== ""
                ? settingsDialog.lastActionText
                : configBridge.applyText !== ""
                  ? configBridge.applyText
                  : configBridge.restartNotice !== ""
                    ? configBridge.restartNotice
                    : configBridge.errorCount === 0
                      ? (configBridge.valid ? qsTr("All values valid · ") + configBridge.sourceText
                                            : qsTr("Checking…"))
                      : ""
    footerTextWarn: configBridge.applyState === "failed"
                    || configBridge.applyState === "refused"
                    // An encoder restart is a decision, so the line is amber.
                    || configBridge.restartNotice !== ""

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // -------------------------------------------------------------- body
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0
            enabled: !configBridge.busy

            // Tab rail: rows are tabs, not bordered buttons (C11). Selection is
            // the raise fill plus a 2 px accent bar (mockup .cat.on); keyboard
            // focus is a 2 px accent ring, so both stay visible at once.
            Rectangle {
                Layout.preferredWidth: 210
                Layout.fillHeight: true
                color: Theme.chrome

                Column {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.topMargin: Theme.space3
                    spacing: Theme.space1

                    Repeater {
                        id: railRepeater
                        model: configBridge.tabs

                        FerrousButton {
                            required property var modelData

                            // Inset rows on a 30 px rhythm: the rail's padding
                            // is around the row, so the raise fill never touches
                            // the rail edges.
                            x: Theme.space2
                            width: parent.width - Theme.space4
                            height: 30
                            text: modelData.label
                            compact: true
                            selected: settingsDialog.activeTabId === modelData.id
                            activeFocusOnTab: true
                            // NVDA: the rail is a tab list, and the current
                            // tab is reported as selected.
                            Accessible.role: Accessible.PageTab
                            Accessible.name: modelData.label
                            Accessible.selected: settingsDialog.activeTabId === modelData.id
                            onClicked: settingsDialog.selectTab(modelData.id)

                            contentItem: Text {
                                text: modelData.label
                                color: parent.selected || parent.hovered ? Theme.text
                                                                        : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontBody
                                font.weight: parent.selected ? Font.DemiBold : Font.Normal
                                leftPadding: Theme.space4
                                verticalAlignment: Text.AlignVCenter
                                elide: Text.ElideRight
                            }

                            background: Rectangle {
                                radius: Theme.radiusMd
                                color: parent.selected ? Theme.surface
                                                       : parent.hovered ? Theme.hover
                                                                        : "transparent"
                                border.width: parent.visualFocus ? Theme.focusWidth : 0
                                border.color: Theme.accent

                                Rectangle {
                                    width: Theme.focusWidth
                                    height: parent.height - Theme.space3
                                    anchors.left: parent.left
                                    anchors.verticalCenter: parent.verticalCenter
                                    radius: 1
                                    color: Theme.accent
                                    visible: parent.parent.selected
                                }
                            }
                        }
                    }

                    // Remote control is not a schema tab: it has a live server
                    // state and a masked password field the generic
                    // SettingsField renderer cannot express.
                    FerrousButton {
                        id: remoteRailButton
                        x: Theme.space2
                        width: parent.width - Theme.space4
                        height: 30
                        text: qsTr("Remote control")
                        compact: true
                        selected: settingsDialog.remoteTab
                        activeFocusOnTab: true
                        Accessible.role: Accessible.PageTab
                        Accessible.name: qsTr("Remote control")
                        Accessible.selected: settingsDialog.remoteTab
                        onClicked: settingsDialog.selectTab("remote")

                        contentItem: Text {
                            text: qsTr("Remote control")
                            color: parent.selected || parent.hovered ? Theme.text
                                                                    : Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontBody
                            font.weight: parent.selected ? Font.DemiBold : Font.Normal
                            leftPadding: Theme.space4
                            verticalAlignment: Text.AlignVCenter
                            elide: Text.ElideRight
                        }

                        background: Rectangle {
                            radius: Theme.radiusMd
                            color: parent.selected ? Theme.surface
                                                   : parent.hovered ? Theme.hover
                                                                    : "transparent"
                            border.width: parent.visualFocus ? Theme.focusWidth : 0
                            border.color: Theme.accent

                            Rectangle {
                                width: Theme.focusWidth
                                height: parent.height - Theme.space3
                                anchors.left: parent.left
                                anchors.verticalCenter: parent.verticalCenter
                                radius: 1
                                color: Theme.accent
                                visible: parent.parent.selected
                            }
                        }
                    }
                }

                // Rail footer: where the document came from, stated once. The
                // dot and the rule carry the same rule as the footer (green
                // live, amber defaults), and the second line says what that
                // means for an edit.
                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    anchors.leftMargin: Theme.space2
                    anchors.rightMargin: Theme.space2
                    anchors.bottomMargin: Theme.space2
                    height: railDocumentColumn.implicitHeight + Theme.space3 * 2
                    radius: Theme.radiusMd
                    color: Theme.panel
                    border.width: Theme.borderWidth
                    border.color: configBridge.documentLive ? Theme.line : Theme.warn

                    Column {
                        id: railDocumentColumn
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space3
                        spacing: Theme.space1

                        Text {
                            width: parent.width
                            text: "●  " + (configBridge.documentLive ? qsTr("Live document")
                                                                     : qsTr("Schema defaults"))
                            color: configBridge.documentLive ? Theme.good : Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.weight: Font.DemiBold
                            elide: Text.ElideRight
                        }

                        Text {
                            width: parent.width
                            text: configBridge.documentLive
                                  ? qsTr("Apply sends the whole document.")
                                  : qsTr("Engine not running; values are defaults.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            lineHeight: 12
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                        }
                    }
                }
            }

            Rectangle {
                Layout.preferredWidth: Theme.dividerWidth
                Layout.fillHeight: true
                color: Theme.lineSoft
            }

                // Tab content or cross-tab search results.
                ScrollView {
                    // Page Up/Down and Home/End belong to the scroll area, not to a
                    // focused child: the pane is its own Tab stop and moves its own flickable
                    // (measured: with the flickable focused, Page Down left contentY at 0).
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Pane
                    Accessible.name: qsTr("Settings content")
                    Keys.onPressed: function (event) {
                        if (!contentItem)
                            return
                        const page = Math.max(40, height * 0.9)
                        const maxY = Math.max(0, contentItem.contentHeight - contentItem.height)
                        if (event.key === Qt.Key_PageDown) {
                            contentItem.contentY = Math.min(maxY, contentItem.contentY + page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_PageUp) {
                            contentItem.contentY = Math.max(0, contentItem.contentY - page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Home) {
                            contentItem.contentY = 0
                            event.accepted = true
                        } else if (event.key === Qt.Key_End) {
                            contentItem.contentY = maxY
                            event.accepted = true
                        }
                    }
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

                                    // No zebra (kit: rows are separated by a
                                    // hairline, not a fill); the hover wash is the
                                    // only fill a result row gets. Inset to the same
                                    // 12 px gutter as the group cards.
                                    x: Theme.space4
                                    width: contentColumn.width - Theme.space4 * 2
                                    // Two text lines (9 px path + 12 px label) follow the
                                    // type ramp; a fixed 40 px row clipped them at 200 %.
                                    height: Math.max(40, Theme.scaled(40))
                                    color: resultRow.activeFocus ? Theme.accentSoft
                                           : resultHover.hovered ? Theme.hover : "transparent"

                                    // Search results were a pointer-only row. The row is
                                    // the key that opens the field, so it is one Tab stop
                                    // with a name and a ring.
                                    activeFocusOnTab: true
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("Show %1 in %2")
                                                     .arg(resultRow.modelData.label)
                                                     .arg(resultRow.modelData.tabLabel)
                                    Accessible.description: resultRow.modelData.groupLabel + " / "
                                                            + resultRow.modelData.path
                                    Keys.onReturnPressed: settingsDialog.jumpToField(resultRow.modelData)
                                    Keys.onEnterPressed: settingsDialog.jumpToField(resultRow.modelData)
                                    Keys.onSpacePressed: settingsDialog.jumpToField(resultRow.modelData)

                                    Rectangle {
                                        anchors.fill: parent
                                        anchors.margins: -Theme.focusWidth
                                        radius: Theme.radiusXs
                                        color: "transparent"
                                        border.width: Theme.focusWidth
                                        border.color: Theme.focusRing
                                        visible: resultRow.activeFocus
                                        z: 2
                                    }

                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.bottom: parent.bottom
                                        height: Theme.dividerWidth
                                        color: Theme.lineSoft
                                    }

                                    HoverHandler { id: resultHover }
                                    TapHandler {
                                        onTapped: settingsDialog.jumpToField(resultRow.modelData)
                                    }

                                    Column {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.leftMargin: Theme.space4
                                        anchors.rightMargin: Theme.space4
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
                                            Accessible.ignored: true
                                        }

                                        Text {
                                            width: parent.width
                                            text: resultRow.modelData.label
                                            color: Theme.text
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontBody
                                            elide: Text.ElideRight
                                            Accessible.ignored: true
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
                                height: 32

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: Theme.space4
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: settingsDialog.hotkeysTab ? qsTr("Hotkeys")
                                          : settingsDialog.remoteTab ? qsTr("Remote control")
                                          : settingsDialog.activeTab !== null
                                            ? settingsDialog.activeTab.label : ""
                                    color: Theme.text
                                    font.family: Theme.displayFont
                                    font.pixelSize: Theme.fontTitle
                                    font.weight: Font.DemiBold
                                }

                                Row {
                                    anchors.right: parent.right
                                    anchors.rightMargin: Theme.space4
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
                                        font.pixelSize: Theme.fontMeta
                                    }

                                    FerrousButton {
                                        visible: !settingsDialog.hotkeysTab
                                                 && settingsDialog.activeAdvancedCount > 0
                                        text: settingsDialog.advancedOpen
                                              ? qsTr("Hide advanced")
                                              : qsTr("Show %1 advanced").arg(
                                                    settingsDialog.activeAdvancedCount)
                                        compact: true
                                        selected: settingsDialog.advancedOpen
                                        onClicked: settingsDialog.advancedOpen =
                                                   !settingsDialog.advancedOpen
                                    }
                                }
                            }

                            // ---- Scene transitions (Video) ------------------
                            // The collection transition is engine collection
                            // data, not a schema field: it is written through the
                            // same collection apply path as Scenes/Sources, and
                            // ProfileStore persists it. See TransitionEditor.qml.
                            Column {
                                width: parent.width
                                visible: settingsDialog.activeTabId === "video"
                                spacing: 0

                                Item {
                                    width: parent.width
                                    height: 30

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: Theme.uppercaseHeaders
                                              ? qsTr("SCENE TRANSITIONS")
                                              : qsTr("Scene transitions")
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        font.letterSpacing: 0.5
                                    }

                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.bottom: parent.bottom
                                        height: 1
                                        color: Theme.lineSoft
                                    }
                                }

                                Column {
                                    width: parent.width - Theme.space6 * 2
                                    x: Theme.space6
                                    topPadding: Theme.space3
                                    spacing: Theme.space3

                                    Text {
                                        width: parent.width
                                        text: qsTr("Used whenever the program scene changes. A scene can override it "
                                                   + "from its context menu.")
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        lineHeight: Theme.leadingMeta
                                        lineHeightMode: Text.FixedHeight
                                        wrapMode: Text.WordWrap
                                    }

                                    TransitionEditor {
                                        id: collectionTransitionEditor
                                        width: parent.width
                                        transition: settingsDialog.collectionTransition
                                        onEdited: function (value) {
                                            collectionTransitionEditor.applyCollection(value)
                                            settingsDialog.lastActionText =
                                                "scene transition: " + collectionTransitionEditor.statusText
                                        }
                                    }
                                }

                                Item { width: 1; height: Theme.space4 }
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

                                        FerrousCheck {
                                            id: remoteEnableBox
                                            text: qsTr("Enable remote control server")
                                            checked: remoteBridge.enabled
                                            enabled: remoteBridge.available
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
                                        anchors.leftMargin: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Port")
                                        color: Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontBody
                                    }

                                    FerrousField {
                                        id: remotePortField
                                        anchors.left: parent.left
                                        anchors.leftMargin: 130
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 96
                                        text: remoteBridge.port
                                        enabled: remoteBridge.available
                                        Accessible.name: qsTr("Remote control port")
                                        Accessible.description: qsTr("1024 to 65535. 4455 is the OBS default.")
                                        validator: IntValidator { bottom: 1024; top: 65535 }
                                        font.family: Theme.monoFont
                                        horizontalAlignment: Text.AlignRight
                                        onEditingFinished: {
                                            remoteBridge.setPort(parseInt(text))
                                            text = remoteBridge.port
                                            remoteNotice.text = remoteBridge.lastError
                                        }
                                    }

                                    Text {
                                        anchors.left: remotePortField.right
                                        anchors.leftMargin: Theme.space3
                                        anchors.right: parent.right
                                        anchors.rightMargin: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("4455 is the obs-websocket default. 1024–65535; "
                                                   + "0 lets the OS pick a free port (not saved).")
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        wrapMode: Text.WordWrap
                                        lineHeight: Theme.leadingMeta
                                        lineHeightMode: Text.FixedHeight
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
                                        anchors.leftMargin: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Password")
                                        color: Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontBody
                                    }

                                    FerrousField {
                                        id: remotePasswordField
                                        anchors.left: parent.left
                                        anchors.leftMargin: 130
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 210
                                        echoMode: TextInput.Password
                                        enabled: remoteBridge.available
                                        Accessible.name: qsTr("Remote control password")
                                        Accessible.description: qsTr("Leave empty to keep the stored password")
                                        placeholderText: remoteBridge.hasPassword
                                                         ? qsTr("set — type to replace")
                                                         : qsTr("no password")
                                        font.family: Theme.monoFont
                                        onAccepted: remoteSection.commitPassword()
                                    }

                                    FerrousButton {
                                        anchors.left: remotePasswordField.right
                                        anchors.leftMargin: Theme.space3
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Set")
                                        compact: true
                                        enabled: remoteBridge.available
                                                 && remotePasswordField.text.length > 0
                                        onClicked: remoteSection.commitPassword()
                                    }

                                    FerrousButton {
                                        anchors.left: remotePasswordField.right
                                        anchors.leftMargin: 64
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Clear")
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
                                        anchors.leftMargin: 130
                                        anchors.top: remotePasswordField.bottom
                                        anchors.topMargin: Theme.space1
                                        text: remoteBridge.hasPassword
                                              ? qsTr("A password is set (masked · never logged).")
                                              : qsTr("No password — this PC only.")
                                        color: remoteBridge.hasPassword ? Theme.faint : Theme.warn
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                    }
                                }

                                // Network access (needs the password above).
                                Item {
                                    width: parent.width
                                    height: 36

                                    FerrousCheck {
                                        id: remoteNetworkBox
                                        x: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Let other PCs on my network connect")
                                        checked: remoteBridge.allowNetwork
                                        enabled: remoteBridge.available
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

                            // One card per schema group: a 30 px eyebrow header
                            // on the card's top edge, field rows inside the
                            // frame, and no trailing rule after the last row
                            // (the card's own border closes it).
                            Repeater {
                                model: settingsDialog.activeTab !== null
                                       ? settingsDialog.activeTab.groups : []

                                Item {
                                    id: groupSection
                                    required property var modelData

                                    width: contentColumn.width
                                    height: groupCard.height + Theme.space3
                                    visible: settingsDialog.visibleFieldsForGroup(groupSection.modelData).length > 0

                                    Rectangle {
                                        id: groupCard
                                        x: Theme.space4
                                        width: parent.width - Theme.space4 * 2
                                        height: groupCardColumn.implicitHeight
                                        radius: Theme.radiusMd
                                        color: Theme.panel
                                        border.width: Theme.borderWidth
                                        border.color: configBridge.busy ? Theme.lineSoft
                                                                       : Theme.line

                                        Column {
                                            id: groupCardColumn
                                            width: parent.width
                                            spacing: 0

                                            Item {
                                                width: parent.width
                                                height: 30

                                                Text {
                                                    width: parent.width - Theme.space4 * 2
                                                    anchors.left: parent.left
                                                    anchors.leftMargin: Theme.space4
                                                    anchors.verticalCenter: parent.verticalCenter
                                                    text: Theme.uppercaseHeaders
                                                          ? groupSection.modelData.label.toUpperCase()
                                                          : groupSection.modelData.label
                                                    color: Theme.faint
                                                    // The group is not editable while
                                                    // an apply is in flight; the
                                                    // header says so before the rows
                                                    // dim themselves.
                                                    opacity: configBridge.busy
                                                             ? Theme.disabledOpacity : 1
                                                    font.family: Theme.monoFont
                                                    font.pixelSize: Theme.fontMeta
                                                    font.letterSpacing: 0.5
                                                    elide: Text.ElideRight
                                                }

                                                Rectangle {
                                                    anchors.left: parent.left
                                                    anchors.right: parent.right
                                                    anchors.bottom: parent.bottom
                                                    height: Theme.dividerWidth
                                                    color: Theme.lineSoft
                                                }
                                            }

                                            Repeater {
                                                model: settingsDialog.visibleFieldsForGroup(groupSection.modelData)

                                                SettingsField {
                                                    required property var modelData
                                                    required property int index

                                                    // 12 px inset: the label never
                                                    // touches the frame, and the
                                                    // row's own rule is inset with
                                                    // it.
                                                    x: Theme.space4
                                                    width: groupCardColumn.width - Theme.space4 * 2
                                                    field: modelData
                                                    path: modelData.path
                                                    // The card's border is the last
                                                    // row's bottom rule.
                                                    showDivider: index
                                                                 < settingsDialog.visibleFieldsForGroup(
                                                                       groupSection.modelData).length - 1
                                                    highlighted: settingsDialog.highlightPath === modelData.path
                                                                 || (settingsDialog.highlightPath !== ""
                                                                     && modelData.path.indexOf(
                                                                         settingsDialog.highlightPath + ".") === 0)
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            Item { width: 1; height: 8 }

                            // ---- Advanced: migration + presets ---------------
                            Column {
                                width: parent.width
                                visible: settingsDialog.activeTabId === "advanced"
                                spacing: 0

                                Item {
                                    width: parent.width
                                    height: 30

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Classic app")
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        font.letterSpacing: 0.5
                                    }

                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.bottom: parent.bottom
                                        height: 1
                                        color: Theme.lineSoft
                                    }
                                }

                                RowLayout {
                                    width: parent.width
                                    height: Theme.rowForm + Theme.space2
                                    anchors.leftMargin: Theme.space6
                                    anchors.rightMargin: Theme.space6
                                    spacing: Theme.space3

                                    Item { Layout.preferredWidth: Theme.space2 }

                                    FerrousButton {
                                        text: qsTr("Migrate from the classic app…")
                                        implicitHeight: Theme.controlMd
                                        enabled: !configBridge.busy
                                        onClicked: settingsDialog.migrateRequested()
                                    }

                                    Text {
                                        Layout.fillWidth: true
                                        text: qsTr("Re-run the import wizard for settings and the scene collection.")
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        elide: Text.ElideRight
                                    }
                                }

                                Item { width: 1; height: Theme.space4 }

                                Item {
                                    width: parent.width
                                    height: 30

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: Theme.space6
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: qsTr("Presets")
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        font.letterSpacing: 0.5
                                    }

                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.bottom: parent.bottom
                                        height: 1
                                        color: Theme.lineSoft
                                    }
                                }

                                // Presets: full settings documents, never applied
                                // on load.
                                RowLayout {
                                    width: parent.width - Theme.space6 * 2
                                    x: Theme.space6
                                    height: Theme.rowForm + Theme.space2
                                    spacing: Theme.space2

                                    FerrousCombo {
                                        id: presetCombo
                                        Layout.preferredWidth: 200
                                        model: {
                                            var names = []
                                            for (var i = 0; i < configBridge.presets.length; ++i)
                                                names.push(configBridge.presets[i].name)
                                            return names
                                        }
                                        currentIndex: count > 0 ? 0 : -1
                                        Accessible.name: qsTr("Settings preset")
                                        Accessible.description: count > 0
                                                                ? qsTr("Presets of the whole settings "
                                                                       + "document.")
                                                                : qsTr("Unavailable: no presets are saved.")
                                    }

                                    FerrousButton {
                                        text: qsTr("Load")
                                        compact: true
                                        enabled: configBridge.presetCount > 0 && !configBridge.presetBusy
                                                 && !configBridge.busy
                                        onClicked: settingsDialog.applyPresetToName()
                                    }

                                    FerrousButton {
                                        text: qsTr("Save as…")
                                        compact: true
                                        enabled: !configBridge.presetBusy && !configBridge.busy
                                        onClicked: {
                                            settingsDialog.presetName =
                                                    "Preset " + (configBridge.presetCount + 1)
                                            saveAsPopup.open()
                                        }
                                    }

                                    FerrousButton {
                                        text: qsTr("Delete")
                                        compact: true
                                        enabled: configBridge.presetCount > 0 && !configBridge.presetBusy
                                                 && !configBridge.busy
                                        onClicked: {
                                            var name = settingsDialog.presetNameAt(
                                                       presetCombo.currentIndex)
                                            if (name !== "")
                                                configBridge.deletePreset(name)
                                        }
                                    }

                                    FerrousButton {
                                        text: qsTr("Import…")
                                        compact: true
                                        enabled: !configBridge.presetBusy && !configBridge.busy
                                        onClicked: importDialog.open()
                                    }

                                    FerrousButton {
                                        text: qsTr("Export…")
                                        compact: true
                                        enabled: configBridge.presetCount > 0 && !configBridge.presetBusy
                                                 && !configBridge.busy
                                        onClicked: exportDialog.open()
                                    }
                                }

                                Text {
                                    width: parent.width - Theme.space6 * 2
                                    x: Theme.space6
                                    topPadding: Theme.space1
                                    text: configBridge.presetStatus
                                    color: configBridge.presetStatus.indexOf("failed") >= 0
                                           ? Theme.warn : Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    elide: Text.ElideRight
                                }

                                Item { width: 1; height: Theme.space4 }
                            }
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
                                    color: "transparent"

                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.bottom: parent.bottom
                                        height: Theme.dividerWidth
                                        color: Theme.lineSoft
                                    }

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
            Rectangle {
                Layout.preferredWidth: Theme.dividerWidth
                Layout.fillHeight: true
                color: Theme.lineSoft
            }

            // The mockup's staged-changes rail: the bridge now exposes the
            // baseline document, so this is the real old -> new diff.
            Rectangle {
                Layout.preferredWidth: 250
                Layout.fillHeight: true
                color: Theme.chrome

                ColumnLayout {
                    anchors.fill: parent
                    anchors.margins: Theme.space3
                    spacing: Theme.space2

                    Text {
                        text: qsTr("STAGED CHANGES")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 1.2
                    }

                    Text {
                        text: configBridge.changes.length === 0
                              ? qsTr("No staged changes.")
                              : configBridge.changes.length + qsTr(" change")
                                + (configBridge.changes.length === 1 ? "" : "s")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }

                    ScrollView {
                        // Keyboard scroll (the same contract as the settings pane):
                        // the rail is a Tab stop and moves its own flickable.
                        activeFocusOnTab: true
                        Accessible.role: Accessible.Pane
                        Accessible.name: qsTr("Staged changes")
                        Keys.onPressed: function (event) {
                            if (!contentItem)
                                return
                            const page = Math.max(40, height * 0.9)
                            const maxY = Math.max(0, contentItem.contentHeight - contentItem.height)
                            if (event.key === Qt.Key_PageDown) {
                                contentItem.contentY = Math.min(maxY, contentItem.contentY + page)
                                event.accepted = true
                            } else if (event.key === Qt.Key_PageUp) {
                                contentItem.contentY = Math.max(0, contentItem.contentY - page)
                                event.accepted = true
                            } else if (event.key === Qt.Key_Home) {
                                contentItem.contentY = 0
                                event.accepted = true
                            } else if (event.key === Qt.Key_End) {
                                contentItem.contentY = maxY
                                event.accepted = true
                            }
                        }
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        clip: true
                        contentWidth: availableWidth
                        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                        ScrollBar.vertical.policy: ScrollBar.AsNeeded

                        Column {
                            width: parent.width
                            spacing: Theme.space1

                            Repeater {
                                model: configBridge.changes

                                Rectangle {
                                    required property var modelData
                                    width: parent.width
                                    height: changeColumn.implicitHeight + Theme.space2 * 2
                                    radius: Theme.radius6
                                    color: Theme.surface

                                    RowLayout {
                                        anchors.fill: parent
                                        anchors.margins: Theme.space2
                                        spacing: Theme.space2

                                        ColumnLayout {
                                            id: changeColumn
                                            Layout.fillWidth: true
                                            spacing: 1

                                            Text {
                                                Layout.fillWidth: true
                                                text: modelData.label
                                                color: Theme.text
                                                font.family: Theme.uiFont
                                                font.pixelSize: Theme.fontMeta
                                                elide: Text.ElideRight
                                            }

                                            // The diff is "old → new" for the eye and
                                            // "was X, now Y" for the screen reader, so
                                            // the arrow is never the only cue.
                                            Text {
                                                Layout.fillWidth: true
                                                text: modelData.oldText + "  \u2192  " + modelData.newText
                                                color: Theme.faint
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMicro
                                                elide: Text.ElideRight
                                                Accessible.name: qsTr("Was %1, now %2")
                                                                  .arg(modelData.oldText)
                                                                  .arg(modelData.newText)
                                            }
                                        }

                                        FerrousButton {
                                            // One row per change: the name has to carry the
                                            // field, or every Revert key announces the same
                                            // word.
                                            text: qsTr("Revert")
                                            compact: true
                                            implicitHeight: Theme.controlSm
                                            Accessible.name: qsTr("Revert %1").arg(modelData.label)
                                            Accessible.description: qsTr("Discards this change: %1 "
                                                                         + "returns to %2.")
                                                                         .arg(modelData.label)
                                                                         .arg(modelData.oldText)
                                            onClicked: configBridge.revertPath(modelData.path)
                                        }
                                    }
                                }
                            }
                        }
                    }

                    FerrousButton {
                        Layout.fillWidth: true
                        text: qsTr("Revert all")
                        enabled: configBridge.dirty
                        Accessible.name: qsTr("Revert all staged changes")
                        Accessible.description: configBridge.dirty
                                                ? qsTr("%1 change(s) will be discarded.")
                                                  .arg(configBridge.changes.length)
                                                : qsTr("No staged changes to revert.")
                        onClicked: configBridge.revert()
                    }
                }
            }
            }

    }

    // ---------------------------------------------------------------- save as
    FerrousDialog {
        id: saveAsPopup

        implicitWidth: 380
        implicitHeight: 210
        title: qsTr("Save preset")
        subtitle: qsTr("The current settings document, saved as a preset.")

        function saveCurrent() {
            if (settingsDialog.presetName.trim() !== "")
                configBridge.savePreset(settingsDialog.presetName)
            close()
        }

        onAccepted: saveCurrent()

        footerActions: [
            FerrousButton {
                text: qsTr("Cancel")
                compact: true
                onClicked: saveAsPopup.close()
            },
            FerrousButton {
                text: qsTr("Save")
                accent: true
                implicitHeight: Theme.controlMd
                enabled: settingsDialog.presetName.trim() !== ""
                onClicked: saveAsPopup.saveCurrent()
            }
        ]

        Column {
            anchors.fill: parent
            anchors.leftMargin: Theme.space6
            anchors.rightMargin: Theme.space6
            anchors.topMargin: Theme.space5
            spacing: Theme.space3

            Text {
                width: parent.width
                text: qsTr("Preset name")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousField {
                id: presetNameField
                width: parent.width
                Accessible.name: qsTr("Preset name")
                onTextChanged: settingsDialog.presetName = text
                onAccepted: saveAsPopup.saveCurrent()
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
