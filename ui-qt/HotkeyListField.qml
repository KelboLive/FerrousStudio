import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Editor for `settings.hotkeys` (the schema's list field on the Hotkeys tab).
//
// The list is the settings document, exactly like SettingsListField: every
// change writes the whole array through configBridge.setValue, so Apply remains
// the only path to the engine. What this component adds is the chord workflow:
//
//   * Record starts a capture session in HotkeysBridge. The bridge consumes the
//     next non-modifier key application wide, maps the Qt key/modifier pair to
//     the crate's canonical chord text, validates it and conflict-checks it
//     against the *candidate* array (unsaved edits included). Escape cancels,
//     a modifier on its own is ignored, clicking elsewhere cancels.
//   * Clear removes the row (the config schema has no "row without a chord":
//     an empty keys field is a validation error, so unbinding is deleting the
//     row). Delete is the same destructive action with the generic wording.
//   * Add binding opens a small popup: the action comes from the crate catalog
//     (`ferrous_hotkeys_actions_json`) and the popup offers the scene/source/
//     mixer/pad picker that action declares, plus its own chord capture.
//
// Action, scene, source and channel still render through SettingsField, so the
// enum options and visibility rules stay schema-driven.
Column {
    id: root

    property var field: ({})
    property string path: ""
    property var records: []

    // Bumped after a nested edit so visibility conditions inside the record
    // re-evaluate without rebuilding the delegates.
    property int visibilityTick: 0
    // True while this editor is writing the array itself, so its own
    // fieldChanged signal does not reset the delegates mid-edit.
    property bool selfWrite: false

    // Inline capture feedback (rejections and warnings), keyed by row.
    property string captureMessage: ""
    property int captureMessageRow: -1
    // True when the active capture belongs to the Add popup instead of a row.
    property bool addCapture: false
    // The row this editor asked the bridge to capture (-1 = none). Terminal
    // capture signals for any other row belong to another caller (e.g. the
    // evidence run) and must not write this document.
    property int pendingCaptureRow: -1

    width: parent ? parent.width : 480
    spacing: Theme.space3

    function recordFields() {
        return field.item !== undefined && field.item !== null ? field.item : []
    }

    function editableFields() {
        var out = []
        var fields = recordFields()
        for (var i = 0; i < fields.length; ++i) {
            if (fields[i].path !== "keys")
                out.push(fields[i])
        }
        return out
    }

    function setPath(object, dotted, value) {
        var parts = ("" + dotted).split(".")
        var current = object
        for (var i = 0; i < parts.length - 1; ++i) {
            if (current[parts[i]] === null || typeof current[parts[i]] !== "object")
                current[parts[i]] = {}
            current = current[parts[i]]
        }
        current[parts[parts.length - 1]] = value
    }

    function reload() {
        var value = configBridge.value(path)
        if (value !== undefined && value !== null && value.length !== undefined)
            records = value
        else
            records = []
    }

    function persist(nextJson) {
        if (nextJson === undefined || nextJson === null || nextJson === "")
            return false
        var next = JSON.parse(nextJson)
        selfWrite = true
        var ok = configBridge.setValue(path, next)
        selfWrite = false
        if (ok) {
            records = next
            visibilityTick += 1
        }
        return ok
    }

    // Persist the whole array after a SettingsField edit. The record object was
    // mutated in place, so the length does not change and the Repeater is not
    // reset while the user drags or types.
    function noteEdited() {
        visibilityTick += 1
        selfWrite = true
        configBridge.setValue(path, records)
        selfWrite = false
    }

    function setField(index, name, value) {
        if (index < 0 || index >= records.length)
            return
        var row = records[index]
        row[name] = value
        noteEdited()
    }

    function bindingFor(index) {
        var list = hotkeysBridge.bindings
        for (var i = 0; i < list.length; ++i) {
            if (list[i].source === "hotkeys" && list[i].row === index)
                return list[i]
        }
        return null
    }

    function statusText(index) {
        // Read a dependency so the binding re-evaluates after Apply.
        var tick = configBridge.revision + configBridge.errorCount
        var error = tick >= 0 ? configBridge.errorAt("hotkeys[" + index + "].keys") : ""
        if (error === "" && tick >= 0)
            error = configBridge.errorAt("hotkeys[" + index + "]")
        if (error !== "")
            return { text: error, color: Theme.warn }
        var binding = bindingFor(index)
        if (binding === null)
            return { text: "not applied yet", color: Theme.faint }
        if (binding.registered)
            return { text: "registered · id " + binding.id, color: Theme.ok }
        if (binding.status === "unavailable")
            return { text: "unavailable", color: Theme.live }
        if (binding.status === "error")
            return { text: "error", color: Theme.live }
        return { text: binding.status, color: Theme.muted }
    }

    function keysFor(index) {
        if (index < 0 || index >= records.length)
            return ""
        return records[index].keys !== undefined ? records[index].keys : ""
    }

    function beginRowCapture(index) {
        if (hotkeysBridge.capturing)
            hotkeysBridge.cancelCapture()
        captureMessage = ""
        captureMessageRow = index
        addCapture = false
        pendingCaptureRow = index
        hotkeysBridge.beginCapture(index, JSON.stringify(records))
        if (!hotkeysBridge.capturing)
            pendingCaptureRow = -1
    }

    function removeRow(index) {
        if (hotkeysBridge.capturing && hotkeysBridge.captureRow === index)
            hotkeysBridge.cancelCapture()
        persist(hotkeysBridge.hotkeysWithoutRow(JSON.stringify(records), index))
        if (captureMessageRow === index) {
            captureMessage = ""
            captureMessageRow = -1
        }
    }

    function applyCaptured(row, canonical) {
        if (addCapture) {
            addPopup.capturedKeys = canonical
            addPopup.message = ""
            return
        }
        persist(hotkeysBridge.hotkeysWithKeys(JSON.stringify(records), row, canonical))
    }

    function padChoices() {
        var out = []
        var pads = configBridge.value("soundboard.pads")
        if (pads !== undefined && pads !== null && pads.length !== undefined) {
            for (var i = 0; i < pads.length; ++i) {
                var pad = pads[i]
                var id = pad.id !== undefined ? pad.id : ""
                if (id !== "")
                    out.push(id)
            }
        }
        if (out.length === 0) {
            var local = soundboardStore.load()
            if (local !== undefined && local !== null && local.length !== undefined) {
                for (var j = 0; j < local.length; ++j) {
                    var localPad = local[j]
                    var localId = localPad.id !== undefined ? localPad.id : ""
                    if (localId !== "")
                        out.push(localId)
                }
            }
        }
        return out
    }

    function choicesFor(kind) {
        var out = []
        if (kind === "scene") {
            var scenes = engineBridge.scenes
            for (var i = 0; i < scenes.length; ++i)
                out.push(scenes[i].name)
        } else if (kind === "source") {
            var sources = engineBridge.sources
            for (var j = 0; j < sources.length; ++j)
                out.push(sources[j].name)
        } else if (kind === "soundboard_pad") {
            out = padChoices()
        }
        return out
    }

    Component.onCompleted: reload()

    Connections {
        target: configBridge
        function onDocumentChanged() {
            root.reload()
        }
        function onFieldChanged(changedPath) {
            // An external write (revert, preset, evidence fixture) refreshes
            // the cards; this editor's own writes must not.
            if (changedPath === root.path && !root.selfWrite)
                root.reload()
        }
    }

    Connections {
        target: hotkeysBridge
        function onChordCaptured(row, canonical) {
            if (row !== root.pendingCaptureRow)
                return
            root.pendingCaptureRow = -1
            root.applyCaptured(row, canonical)
        }
        function onCaptureRejected(row, message) {
            if (row !== root.pendingCaptureRow)
                return
            if (root.addCapture) {
                addPopup.message = message
            } else {
                root.captureMessage = message
                root.captureMessageRow = row
            }
        }
        function onCaptureCancelled(row) {
            if (row !== root.pendingCaptureRow)
                return
            root.pendingCaptureRow = -1
            if (root.addCapture) {
                addPopup.message = "Capture cancelled."
            } else if (root.captureMessageRow === row) {
                root.captureMessage = ""
                root.captureMessageRow = -1
            }
        }
    }

    Repeater {
        model: root.records

        Rectangle {
            id: card

            required property int index
            required property var modelData

            readonly property bool listening: hotkeysBridge.capturing
                                                  && hotkeysBridge.captureRow === card.index
            readonly property var rowState: root.statusText(card.index)

            width: root.width
            radius: Theme.radiusSm
            color: Theme.panelFill
            border.width: 1
            border.color: {
                var tick = configBridge.revision + configBridge.errorCount
                if (listening)
                    return Theme.accent
                return tick >= 0 && configBridge.errorAt("hotkeys[" + card.index + "]") !== ""
                       ? Theme.accentDim : Theme.border
            }
            implicitHeight: cardColumn.implicitHeight + 16
            height: implicitHeight

            Column {
                id: cardColumn
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 8
                spacing: Theme.space2

                RowLayout {
                    width: parent.width
                    spacing: Theme.space3

                    Text {
                        text: "Binding " + (card.index + 1)
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        font.bold: true
                    }

                    Text {
                        Layout.fillWidth: true
                        text: {
                            // Re-read the tick so a changed action re-labels.
                            var tick = root.visibilityTick
                            return tick >= 0 ? hotkeysBridge.hotkeyActionLabel(card.modelData.action)
                                             : ""
                        }
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }

                    Text {
                        text: card.rowState.text
                        color: card.rowState.color
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                        Layout.maximumWidth: 180
                    }

                    FerrousButton {
                        compact: true
                        visible: !card.listening
                        text: "Record"
                        onClicked: root.beginRowCapture(card.index)
                    }

                    FerrousButton {
                        compact: true
                        visible: card.listening
                        text: "Cancel"
                        onClicked: hotkeysBridge.cancelCapture()
                    }

                    FerrousButton {
                        compact: true
                        text: "Clear"
                        enabled: card.modelData.keys !== undefined
                                 && card.modelData.keys !== ""
                        onClicked: root.removeRow(card.index)
                    }

                    FerrousButton {
                        compact: true
                        danger: true
                        text: "Delete"
                        onClicked: root.removeRow(card.index)
                    }
                }

                Rectangle {
                    width: parent.width
                    height: 26
                    radius: Theme.radiusSm
                    color: card.listening ? Theme.accentSoft : Theme.surface
                    border.width: 1
                    border.color: card.listening ? Theme.accent : Theme.border

                    Text {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        text: card.listening
                              ? "Listening… press the chord now. Escape cancels."
                              : (root.keysFor(card.index) !== ""
                                 ? root.keysFor(card.index)
                                 : "No chord — press Record, then the keys.")
                        color: card.listening ? Theme.accent
                                              : (root.keysFor(card.index) !== "" ? Theme.text
                                                                                 : Theme.faint)
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }
                }

                Text {
                    width: parent.width
                    visible: root.captureMessageRow === card.index
                             && root.captureMessage !== ""
                    text: root.captureMessage
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                }

                Repeater {
                    model: root.editableFields()

                    SettingsField {
                        required property var modelData

                        width: cardColumn.width
                        field: modelData
                        record: root.records[card.index]
                        owner: root
                        path: root.path + "[" + card.index + "]." + modelData.path
                    }
                }

                RowLayout {
                    width: parent.width
                    spacing: Theme.space3
                    visible: root.visibilityTick >= 0
                             && card.modelData.action === "play_sound"

                    Text {
                        text: "Pad"
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                    }

                    TextField {
                        id: padField
                        Layout.fillWidth: true
                        implicitHeight: 24
                        text: card.modelData.pad !== undefined ? card.modelData.pad : ""
                        placeholderText: "Soundboard pad id"
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        color: Theme.text
                        background: Rectangle {
                            color: Theme.surface
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: Theme.border
                        }
                        onEditingFinished: root.setField(card.index, "pad", text)
                    }

                    ComboBox {
                        implicitHeight: 24
                        implicitWidth: 140
                        model: root.padChoices()
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        onActivated: {
                            padField.text = currentText
                            root.setField(card.index, "pad", currentText)
                        }
                    }
                }
            }
        }
    }

    RowLayout {
        width: parent.width
        spacing: Theme.space3

        FerrousButton {
            text: "+ Add binding"
            compact: true
            onClicked: addPopup.openDialog()
        }

        Text {
            Layout.fillWidth: true
            text: hotkeysBridge.available
                  ? "Record captures the next chord (Escape cancels). Changes apply with Apply."
                  : "Hotkey FFI unavailable: chords cannot be validated or registered."
            color: hotkeysBridge.available ? Theme.faint : Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            elide: Text.ElideRight
        }
    }

    // ---- Add binding -------------------------------------------------------
    Popup {
        id: addPopup

        property var entry: null
        property var params: ({})
        property string capturedKeys: ""
        property string message: ""
        property int captureRow: -1

        parent: Overlay.overlay
        anchors.centerIn: parent
        width: 440
        implicitHeight: addColumn.implicitHeight + 28
        modal: true
        dim: true
        focus: true
        padding: 0
        closePolicy: Popup.CloseOnEscape
        objectName: "hotkeyAddPopup"

        onClosed: {
            if (hotkeysBridge.capturing)
                hotkeysBridge.cancelCapture()
            root.addCapture = false
            root.pendingCaptureRow = -1
        }

        function openDialog() {
            entry = null
            params = ({})
            capturedKeys = ""
            message = ""
            captureRow = -1
            var actions = hotkeysBridge.hotkeyActions()
            for (var i = 0; i < actions.length; ++i) {
                if (actions[i].listed_in_settings === true
                        || actions[i].bound_from === "soundboard_pad") {
                    entry = actions[i]
                    break
                }
            }
            selectAction(entry !== null ? entry.id : "")
            open()
            forceActiveFocus()
        }

        function selectAction(actionId) {
            var actions = hotkeysBridge.hotkeyActions()
            for (var i = 0; i < actions.length; ++i) {
                if (actions[i].id === actionId) {
                    entry = actions[i]
                    break
                }
            }
            capturedKeys = ""
            message = ""
            params = ({})
            if (entry === null)
                return
            var template = entry.template !== undefined ? entry.template : ({})
            for (var key in template) {
                if (key !== "action")
                    params[key] = template[key]
            }
        }

        function pendingRow() {
            var row = ({})
            if (entry !== null)
                row.action = entry.id
            for (var key in params)
                row[key] = params[key]
            return row
        }

        function beginCapture() {
            if (entry === null)
                return
            if (hotkeysBridge.capturing)
                hotkeysBridge.cancelCapture()
            message = ""
            captureRow = root.records.length
            root.addCapture = true
            root.pendingCaptureRow = captureRow
            hotkeysBridge.beginCapture(captureRow,
                                       JSON.stringify(root.records.concat([pendingRow()])))
            if (!hotkeysBridge.capturing)
                root.pendingCaptureRow = -1
        }

        function missingParam() {
            if (entry === null)
                return "Choose an action."
            var declared = entry.params !== undefined ? entry.params : []
            for (var i = 0; i < declared.length; ++i) {
                var name = declared[i].name
                var value = params[name] !== undefined ? ("" + params[name]).trim() : ""
                if (value === "")
                    return "Choose a " + (declared[i].kind === "mixer_channel"
                                          ? "mixer channel" : name) + "."
            }
            return ""
        }

        function addBinding() {
            if (entry === null) {
                message = "Choose an action."
                return
            }
            var missing = missingParam()
            if (missing !== "") {
                message = missing
                return
            }
            if (capturedKeys === "") {
                message = "Record a chord first."
                return
            }
            var next = hotkeysBridge.hotkeysWithRow(JSON.stringify(root.records),
                                                    JSON.stringify(pendingRow()),
                                                    capturedKeys)
            if (!root.persist(next)) {
                message = "The settings document refused the new binding."
                return
            }
            close()
        }

        background: Rectangle {
            color: Theme.panel
            radius: Theme.radius
            border.width: 1
            border.color: Theme.border
        }

        contentItem: Column {
            id: addColumn
            width: addPopup.width
            spacing: Theme.space3

            Item { width: 1; height: 8 }

            Text {
                x: 14
                width: parent.width - 28
                text: "Add binding"
                color: Theme.text
                font.family: Theme.displayFont
                font.pixelSize: Theme.fontTitle
                font.bold: true
            }

            RowLayout {
                x: 14
                width: parent.width - 28
                spacing: Theme.space3

                Text {
                    text: "Action"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                }

                ComboBox {
                    id: actionCombo
                    Layout.fillWidth: true
                    implicitHeight: 26
                    textRole: "label"
                    valueRole: "id"
                    model: {
                        var all = hotkeysBridge.hotkeyActions()
                        var out = []
                        for (var i = 0; i < all.length; ++i) {
                            if (all[i].listed_in_settings === true
                                    || all[i].bound_from === "soundboard_pad")
                                out.push(all[i])
                        }
                        return out
                    }
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    onActivated: addPopup.selectAction(currentValue)
                }
            }

            Repeater {
                model: addPopup.entry !== null ? addPopup.entry.params : []

                RowLayout {
                    required property var modelData

                    x: 14
                    width: parent.width - 28
                    spacing: Theme.space3

                    Text {
                        text: modelData.kind === "mixer_channel" ? "Mixer channel"
                              : modelData.name.charAt(0).toUpperCase() + modelData.name.slice(1)
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                    }

                    TextField {
                        id: paramField
                        Layout.fillWidth: true
                        implicitHeight: 24
                        text: addPopup.params[modelData.name] !== undefined
                              ? addPopup.params[modelData.name] : ""
                        placeholderText: modelData.kind === "soundboard_pad"
                                         ? "Soundboard pad id" : modelData.name
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        color: Theme.text
                        background: Rectangle {
                            color: Theme.surface
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: Theme.border
                        }
                        onTextEdited: addPopup.params[modelData.name] = text
                    }

                    ComboBox {
                        visible: modelData.kind === "scene"
                                 || modelData.kind === "source"
                                 || modelData.kind === "soundboard_pad"
                        implicitHeight: 24
                        implicitWidth: 120
                        model: root.choicesFor(modelData.kind)
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        onActivated: {
                            paramField.text = currentText
                            addPopup.params[modelData.name] = currentText
                        }
                    }
                }
            }

            RowLayout {
                x: 14
                width: parent.width - 28
                spacing: Theme.space3

                Text {
                    text: "Chord"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 24
                    radius: Theme.radiusSm
                    color: hotkeysBridge.capturing && root.addCapture
                           ? Theme.accentSoft : Theme.surface
                    border.width: 1
                    border.color: hotkeysBridge.capturing && root.addCapture
                                  ? Theme.accent : Theme.border

                    Text {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        text: hotkeysBridge.capturing && root.addCapture
                              ? "Listening… press the chord. Escape cancels."
                              : (addPopup.capturedKeys !== "" ? addPopup.capturedKeys
                                                              : "Not recorded yet")
                        color: addPopup.capturedKeys !== "" ? Theme.text : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }

                FerrousButton {
                    compact: true
                    visible: !(hotkeysBridge.capturing && root.addCapture)
                    text: "Record"
                    onClicked: addPopup.beginCapture()
                }

                FerrousButton {
                    compact: true
                    visible: hotkeysBridge.capturing && root.addCapture
                    text: "Cancel"
                    onClicked: hotkeysBridge.cancelCapture()
                }
            }

            Text {
                x: 14
                width: parent.width - 28
                visible: addPopup.message !== ""
                text: addPopup.message
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }

            RowLayout {
                x: 14
                width: parent.width - 28
                spacing: Theme.space3

                FerrousButton {
                    text: "Add"
                    accent: true
                    enabled: addPopup.capturedKeys !== ""
                    opacity: enabled ? 1.0 : 0.45
                    onClicked: addPopup.addBinding()
                }

                FerrousButton {
                    text: "Cancel"
                    onClicked: addPopup.close()
                }

                Item { Layout.fillWidth: true }
            }

            Item { width: 1; height: 8 }
        }
    }
}
