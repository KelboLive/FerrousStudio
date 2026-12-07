import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The generated Source tab. Every row comes from the catalog entry's `fields`: no kind is named
// here. Edits go to a draft (never to the engine); Apply writes the whole `source` once, and the
// editor re-reads the collection to show what was stored. A picker pick hands back the ready
// `source` object, so the stable id and the legacy mirror are written together.
Item {
    id: root

    property real sourceId: -1
    property string createKind: ""
    property bool createMode: createKind !== ""
    // The selected row's kind (from the collection) or the staged create kind.
    property string kindName: ""
    property var kindData: ({})
    property var fields: []
    // A kind the engine composes itself (group): no fields because its transform is the Transform
    // tab and its members are the Sources tree, not because this build cannot edit it. The
    // catalog says so (`engine_owned` + `note`), so the editor shows that instead of the
    // "newer build" warning and the raw config.
    readonly property bool engineOwnedEmpty: root.kindName !== "" && root.fields.length === 0
                                              && root.kindData.engine_owned === true
    property var needsPick: []
    property var draftValues: ({})
    property string draftText: ""
    property string storedText: ""
    property string statusText: ""
    property string engineError: ""
    property int nativeWidth: 0
    property int nativeHeight: 0
    property string createName: ""
    property bool pendingApply: false
    property bool dirty: false

    // A kind whose pick field is filled by the OBS plugin type list: its settings come from the
    // plugin (ObsPropertyForm), not from the catalog. Keyed on the catalog data so no kind name
    // is written here.
    readonly property bool pluginSettings: {
        for (let i = 0; i < fields.length; ++i) {
            if (String(fields[i].source) === "obs_plugins")
                return true
        }
        return false
    }

    // Create mode still needs the type pick and the instance name; the `settings` JSON string is
    // owned by the plugin form (a hand edit of it would bypass the host's merge).
    readonly property var editFields: {
        if (!pluginSettings)
            return fields
        const out = []
        for (let i = 0; i < fields.length; ++i) {
            if (String(fields[i].name) !== "settings")
                out.push(fields[i])
        }
        return out
    }

    signal created()
    signal cancelled()

    // --verify reads the OBS property form through this alias.
    property alias pluginForm: pluginForm

    function rowForId(id) {
        const rows = engineBridge.sources
        for (let i = 0; i < rows.length; ++i) {
            if (Number(rows[i].id) === Number(id))
                return rows[i]
        }
        return null
    }

    function parseDraft(text) {
        try {
            const parsed = JSON.parse(text)
            root.draftValues = (parsed !== null && typeof parsed === "object") ? parsed : ({})
        } catch (error) {
            root.draftValues = ({})
        }
    }

    function reload() {
        statusText = ""
        engineError = ""
        nativeWidth = 0
        nativeHeight = 0
        if (createMode) {
            kindName = createKind
            kindData = engineBridge.kindInfo(kindName)
            storedText = ""
        } else {
            const row = rowForId(sourceId)
            if (row === null) {
                kindName = ""
                kindData = ({})
                fields = []
                needsPick = []
                draftText = ""
                draftValues = ({})
                return
            }
            kindName = String(row.kind)
            kindData = engineBridge.kindInfo(kindName)
            storedText = engineBridge.sourceConfig(Number(row.id))
        }
        fields = kindData.fields !== undefined ? kindData.fields : []
        needsPick = kindData.needs_pick !== undefined ? kindData.needs_pick : []
        if (createMode) {
            draftText = engineBridge.sourceDefaultJson(kindName)
            createName = kindData.label !== undefined ? String(kindData.label) : kindName
        } else {
            draftText = storedText
        }
        parseDraft(draftText)
        dirty = createMode
        refreshInfo()
    }

    function refreshInfo() {
        if (sourceId <= 0)
            return
        const info = JSON.parse(engineBridge.sourceInfo(Number(sourceId)))
        nativeWidth = info.width !== undefined ? Number(info.width) : 0
        nativeHeight = info.height !== undefined ? Number(info.height) : 0
        engineError = info.error !== undefined ? String(info.error) : ""
    }

    // One line under the engine's error saying what the one action does (mockup §1, "One error
    // block, three fixes"). The catalog is the only thing consulted: no kind is named here.
    function engineErrorHint() {
        if (root.pluginSettings)
            return qsTr("the plugin form owns this source's settings")
        if (root.firstPickField() !== null)
            return qsTr("writes a new value on this item; nothing is deleted and re-added")
        return qsTr("no pick field on this kind — set the value in the form")
    }

    // Footer words: the editor's own status first, then the bridge's (a mutation failure must
    // never be swallowed), then the mockup's quiet line for a clean/edited form.
    function footerStatus() {
        if (root.statusText !== "")
            return root.statusText
        if (engineBridge.collectionStatus !== "")
            return engineBridge.collectionStatus
        if (root.pluginSettings && !root.createMode)
            return qsTr("Each plugin row writes its own key; there is no whole-source draft here")
        return root.dirty ? qsTr("edited · Apply writes the whole source once")
                          : qsTr("No edit to apply")
    }

    function footerFailed() {
        const text = root.statusText !== "" ? root.statusText : engineBridge.collectionStatus
        return text.toLowerCase().indexOf("fail") >= 0
                || text.toLowerCase().indexOf("error") >= 0
                || text.toLowerCase().indexOf("unavailable") >= 0
    }

    function setField(name, value) {
        draftText = engineBridge.editSourceField(draftText, kindName, name, value)
        parseDraft(draftText)
        dirty = draftText !== storedText
        statusText = ""
    }

    function applyPickedSource(text) {
        if (text === undefined || text === null || String(text) === "")
            return
        draftText = String(text)
        parseDraft(draftText)
        if (createMode) {
            // An OBS type pick carries its display name; the new item is named for it.
            const pickedName = draftValues["name"]
            if (pickedName !== undefined && String(pickedName).trim() !== "")
                createName = String(pickedName)
        }
        dirty = draftText !== storedText
        if (sourceId > 0) {
            // Re-pick: rewrite id + mirror on the same item, never delete and re-add.
            pendingApply = true
            engineBridge.applySourceConfig(Number(sourceId), draftText)
        }
    }

    function missingRequired() {
        const out = []
        for (let i = 0; i < needsPick.length; ++i) {
            const name = String(needsPick[i])
            const value = draftValues[name]
            let empty = value === undefined || value === null || String(value).trim() === ""
            if (!empty && (value === 0 || value === "0"))
                empty = true
            if (empty) {
                let label = name
                for (let f = 0; f < fields.length; ++f) {
                    if (String(fields[f].name) === name)
                        label = String(fields[f].label)
                }
                out.push(label)
            }
        }
        return out
    }

    function canApply() {
        return !createMode && dirty && missingRequired().length === 0 && rowForId(sourceId) !== null
    }

    function canCreate() {
        return createMode && missingRequired().length === 0
    }

    function apply() {
        if (!canApply())
            return
        pendingApply = true
        if (!engineBridge.applySourceConfig(Number(sourceId), draftText)) {
            pendingApply = false
            statusText = "Apply failed: " + engineBridge.collectionStatus
        }
    }

    function revert() {
        reload()
    }

    function create() {
        if (!canCreate())
            return
        if (!engineBridge.addSourceFromSource(kindName, draftText, createName)) {
            statusText = "Create failed: " + engineBridge.collectionStatus
            return
        }
        statusText = "Created"
        createKind = ""
        root.created()
    }

    function firstPickField() {
        for (let i = 0; i < fields.length; ++i) {
            const f = fields[i]
            if (f.source !== undefined && String(f.source) !== "" && String(f.source) !== "files"
                    && f.address === true)
                return f
        }
        for (let i = 0; i < fields.length; ++i) {
            const f = fields[i]
            // `files` is the Qt file dialog (Browse…), not the SourcePicker: a kind whose only
            // source is `files` has no re-pick, which is the mockup's image/media/browser/text case.
            if (f.source !== undefined && String(f.source) !== "" && String(f.source) !== "files")
                return f
        }
        return null
    }

    function openPicker() {
        const f = firstPickField()
        if (f === null)
            return
        repickPicker.sourceName = String(f.source)
        repickPicker.subject = String(f.label)
        repickPicker.currentValue = draftValues[String(f.name)]
        repickPicker.open()
    }

    // Stages a pick-first kind synchronously: the caller (Add Source) has just chosen it, so the
    // form must be on screen before the next tick, not after a binding round trip.
    function beginCreate(kind) {
        createKind = kind
        reload()
        // The OBS kind's only address is a plugin type; pick it first so Create is never blocked
        // by an empty form the user cannot fill from the catalog alone.
        if (pluginSettings)
            openPicker()
    }

    function cancelCreate() {
        createKind = ""
        cancelled()
    }

    onSourceIdChanged: reload()
    onCreateKindChanged: reload()

    Connections {
        target: engineBridge
        function onCollectionChanged() {
            if (root.createMode)
                return
            if (root.sourceId <= 0) {
                root.reload()
                return
            }
            const row = root.rowForId(root.sourceId)
            if (row === null) {
                root.reload()
                return
            }
            const fresh = engineBridge.sourceConfig(Number(root.sourceId))
            if (root.pendingApply) {
                root.pendingApply = false
                root.storedText = fresh
                root.draftText = fresh
                root.parseDraft(fresh)
                root.dirty = false
                root.statusText = "Applied — the engine stored this config"
                root.refreshInfo()
            } else if (!root.dirty && fresh !== root.storedText) {
                root.reload()
            }
        }
    }

    // Live size/error line: only while the editor is on screen *and* the app is the active window
    // (docs/A11Y-GAPS.md §5); re-read once when the app comes back.
    Timer {
        interval: 1000
        repeat: true
        running: root.visible && root.sourceId > 0
                 && (Qt.application.state === Qt.ApplicationActive || verifyMode)
        onTriggered: root.refreshInfo()
    }

    Connections {
        target: Qt.application
        function onStateChanged() {
            if (Qt.application.state === Qt.ApplicationActive && root.visible && root.sourceId > 0)
                root.refreshInfo()
        }
    }

    ColumnLayout {
        anchors.fill: parent
        // `.sbody{padding:10px 8px 11px 12px}`.
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: 0
        anchors.topMargin: Theme.space3
        anchors.bottomMargin: Theme.space3
        spacing: Theme.space3

        // Empty state.
        Text {
            Layout.fillWidth: true
            visible: root.kindName === "" && !root.createMode
            text: "Select a source in the Sources dock to edit its settings."
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            wrapMode: Text.WordWrap
            lineHeight: Theme.leadingTable
            lineHeightMode: Text.FixedHeight
        }

        // Identity line: what is being edited, the TEST chip and the native size. The dialog
        // header names the source too; the dock has no header, so the line stays here for both.
        RowLayout {
            Layout.fillWidth: true
            visible: root.kindName !== ""
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: root.createMode
                      ? "Add " + (root.kindData.label !== undefined ? String(root.kindData.label)
                                                                    : root.kindName)
                      : (root.kindData.label !== undefined ? String(root.kindData.label)
                                                         : root.kindName)
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }

            Rectangle {
                visible: root.kindData.synthetic === true
                implicitWidth: syntheticText.implicitWidth + Theme.space3
                implicitHeight: Theme.fontMicro + Theme.space3
                radius: Theme.radiusBadge
                color: Theme.surface
                border.width: Theme.borderWidth
                border.color: Theme.accentDim

                Text {
                    id: syntheticText
                    anchors.centerIn: parent
                    text: "TEST"
                    color: Theme.accent
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    font.bold: true
                }
            }

            Rectangle {
                visible: root.nativeWidth > 0 && root.nativeHeight > 0
                implicitWidth: nativeText.implicitWidth + Theme.space3
                implicitHeight: Theme.fontMicro + Theme.space3
                radius: Theme.radiusBadge
                color: Theme.surface
                border.width: Theme.borderWidth
                border.color: Theme.lineSoft

                Text {
                    id: nativeText
                    anchors.centerIn: parent
                    text: root.nativeWidth + " × " + root.nativeHeight
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }
        }

        Text {
            Layout.fillWidth: true
            visible: root.kindData.help !== undefined && String(root.kindData.help) !== ""
            text: root.kindData.help !== undefined ? String(root.kindData.help) : ""
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
        }

        // Create mode opens with a name field above the generated rows (mockup rail: create mode
        // is Cancel · Create, with the name the item will carry).
        ColumnLayout {
            Layout.fillWidth: true
            visible: root.createMode
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: qsTr("Source name")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }

            FerrousField {
                Layout.fillWidth: true
                fill: Theme.mockWell
                text: root.createName
                placeholderText: qsTr("Source name")
                Accessible.name: qsTr("Source name")
                onTextEdited: root.createName = text
            }
        }

        // The engine's error, verbatim. The stored config is never cleared or substituted; the
        // action is Re-pick only where a pick field exists, and the line under it says why.
        Rectangle {
            Layout.fillWidth: true
            visible: root.engineError !== ""
            implicitHeight: errorColumn.implicitHeight + Theme.space5
            radius: Theme.radiusSm
            color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.12)
            border.width: Theme.borderWidth
            border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.5)

            ColumnLayout {
                id: errorColumn
                anchors.fill: parent
                anchors.margins: Theme.space3
                spacing: Theme.space2

                Text {
                    Layout.fillWidth: true
                    text: qsTr("The engine reports:")
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.bold: true
                }

                Text {
                    Layout.fillWidth: true
                    text: root.engineError
                    color: Theme.text
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WrapAnywhere
                    maximumLineCount: 2
                    elide: Text.ElideRight
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space3

                    FerrousButton {
                        visible: !root.pluginSettings && root.firstPickField() !== null
                        text: qsTr("Re-pick…")
                        compact: true
                        onClicked: root.openPicker()
                    }

                    Text {
                        Layout.fillWidth: true
                        text: root.engineErrorHint()
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                lineHeight: 1.45
                lineHeightMode: Text.ProportionalHeight
                        elide: Text.ElideRight
                        maximumLineCount: 2
                    }
                }
            }
        }

        // An engine-owned kind with no fields: say what it is and where its controls are.
        ColumnLayout {
            Layout.fillWidth: true
            visible: root.engineOwnedEmpty
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: qsTr("No fields: this source has no settings of its own.")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingBody
                lineHeightMode: Text.FixedHeight
            }

            Text {
                Layout.fillWidth: true
                visible: text !== ""
                text: root.kindData.note !== undefined ? String(root.kindData.note) : ""
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Position and scale are on the Transform tab; members are in the Sources list.")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
            }

            Item { Layout.fillHeight: true }
        }

        // Unknown kind: a collection from a newer build. Show the raw config; never rewrite it.
        Text {
            Layout.fillWidth: true
            visible: root.kindName !== "" && root.fields.length === 0 && !root.engineOwnedEmpty
            text: "This build cannot edit " + root.kindName + "; its stored config is shown as-is."
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
        }

        // OBS plugin sources: the plugin's own property tree, not the catalog's field list.
        ObsPropertyForm {
            id: pluginForm
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: root.kindName !== "" && root.pluginSettings && !root.createMode
            sourceId: root.sourceId
            typeId: root.draftValues["type_id"] !== undefined
                    ? String(root.draftValues["type_id"]) : ""
        }

        // In create mode the host has not built the new source yet, so the property tree cannot
        // exist. Say that instead of leaving an empty Source tab under the type picker.
        Text {
            Layout.fillWidth: true
            visible: root.pluginSettings && root.createMode
            text: qsTr("The plugin's own properties appear after Create: the host builds them "
                       + "from the chosen type. This form cannot invent a row the plugin has not "
                       + "answered with.")
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
        }

        ScrollView {
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Source editor")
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
            visible: root.kindName !== "" && root.editFields.length > 0
                     && !(root.pluginSettings && !root.createMode)
            ScrollBar.vertical.policy: ScrollBar.AsNeeded

            // 8 px reserved for the scrollbar; the editor's right inset is the mockup's 8.
            ColumnLayout {
                width: parent.width - 8
                spacing: Theme.space3

                Repeater {
                    model: root.editFields
                    delegate: SourceField {
                        Layout.fillWidth: true
                        field: modelData
                        value: root.draftValues[String(modelData.name)]
                        onEdited: function (name, value) { root.setField(name, value) }
                        onPickedSource: function (text) { root.applyPickedSource(text) }
                    }
                }
            }
        }

        FerrousArea {
            Layout.fillWidth: true
            Layout.fillHeight: true
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMono
            fill: Theme.mockWell
            visible: root.kindName !== "" && root.fields.length === 0 && !root.engineOwnedEmpty
            readOnly: true
            text: root.draftText
            color: Theme.muted
            wrapMode: TextEdit.Wrap
        }

        Text {
            Layout.fillWidth: true
            visible: root.missingRequired().length > 0 && root.kindName !== ""
            text: "Fill in: " + root.missingRequired().join(", ")
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            wrapMode: Text.WordWrap
                lineHeight: 1.45
                lineHeightMode: Text.ProportionalHeight
        }

        RowLayout {
            Layout.fillWidth: true
            // A plugin source has no whole-source draft: its rows write one key at a time through
            // the host (ObsPropertyForm), so Revert/Apply here would be dead controls.
            visible: root.kindName !== "" && !root.engineOwnedEmpty
                     && !(root.pluginSettings && !root.createMode)
            spacing: Theme.space3

            FerrousButton {
                Layout.fillWidth: true
                visible: root.createMode
                text: qsTr("Cancel")
                compact: true
                onClicked: root.cancelCreate()
            }

            FerrousButton {
                Layout.fillWidth: true
                visible: !root.createMode
                text: qsTr("Revert")
                compact: true
                enabled: root.dirty
                onClicked: root.revert()

                FerrousToolTip {
                    text: qsTr("Drops the draft and re-reads the stored source")
                    shown: parent.hovered
                }
            }

            FerrousButton {
                Layout.fillWidth: true
                visible: root.createMode
                text: qsTr("Create")
                compact: true
                accent: true
                enabled: root.canCreate()
                onClicked: root.create()

                FerrousToolTip {
                    text: root.canCreate()
                                   ? qsTr("Adds the source to the active scene")
                                   : qsTr("Fill in: ") + root.missingRequired().join(", ")
                    shown: parent.hovered
                }
            }

            FerrousButton {
                Layout.fillWidth: true
                visible: !root.createMode
                text: qsTr("Apply")
                compact: true
                accent: true
                enabled: root.canApply()
                onClicked: root.apply()

                FerrousToolTip {
                    text: root.dirty
                                   ? qsTr("Writes the whole source once. Changing an address re-opens the capture.")
                                   : qsTr("No edit to apply")
                    shown: parent.hovered
                }
            }
        }

        // The one status line under the footer, in the engine's words when it has any.
        Text {
            Layout.fillWidth: true
            text: root.footerStatus()
            color: root.footerFailed() ? Theme.warn : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            elide: Text.ElideRight
        }
    }

    SourcePicker {
        id: repickPicker
        onPicked: function (entry) { root.applyPickedSource(entry.sourceText) }
    }
}
