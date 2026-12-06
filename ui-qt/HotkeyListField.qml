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

    Accessible.role: Accessible.Grouping
    Accessible.name: "Hotkey bindings, " + records.length
                     + (records.length === 1 ? " binding" : " bindings")
    Accessible.description: "Record, or Enter on a row's chord, captures the next chord. "
                            + "Escape cancels and keeps the previous chord. Clear removes a "
                            + "binding; a row always needs a chord."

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

    // Which of the four modifier chips a chord text lights. The crate's
    // canonical form is Ctrl/Shift/Alt/Meta (keys.rs::canonical); `Win` is the
    // user-facing name, so both spellings light the same chip. This only reads
    // the staged text; it does not parse or normalise chords (the bridge does
    // that through ferrous_hotkeys_format).
    function chordModifierLit(chord, modifier) {
        var parts = ("" + chord).split("+")
        for (var i = 0; i < parts.length; ++i) {
            var token = parts[i].trim().toLowerCase()
            if (modifier === "Win") {
                if (token === "meta" || token === "win" || token === "super")
                    return true
            } else if (token === modifier.toLowerCase()) {
                return true
            }
        }
        return false
    }

    function beginRowCapture(index) {
        if (!hotkeysBridge.available)
            return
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
            // A rejection from earlier in the same capture session must not
            // linger once the bridge accepted a chord.
            if (!root.addCapture && root.captureMessageRow === row) {
                root.captureMessage = ""
                root.captureMessageRow = -1
            }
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
                anchors.margins: Theme.space3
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
                        enabled: hotkeysBridge.available
                        Accessible.name: "Record a chord for binding " + (card.index + 1)
                        Accessible.description: "Captures the next chord. Escape cancels and "
                                                + "keeps the current chord. "
                                                + (hotkeysBridge.available ? ""
                                                                           : "Hotkey validation is unavailable.")
                        onClicked: {
                            chordSurface.forceActiveFocus()
                            root.beginRowCapture(card.index)
                        }
                    }

                    FerrousButton {
                        compact: true
                        visible: card.listening
                        text: "Cancel"
                        Accessible.name: "Cancel capturing the chord for binding "
                                         + (card.index + 1)
                        Accessible.description: "Escape does the same. The previous chord is kept."
                        onClicked: hotkeysBridge.cancelCapture()
                    }

                    FerrousButton {
                        compact: true
                        text: "Clear"
                        enabled: card.modelData.keys !== undefined
                                 && card.modelData.keys !== ""
                        Accessible.name: "Clear binding " + (card.index + 1)
                        Accessible.description: "Removes the row. settings.hotkeys has no "
                                                + "binding without a chord, so this is the unbind."
                        onClicked: root.removeRow(card.index)
                    }

                    FerrousButton {
                        compact: true
                        danger: true
                        text: "Delete"
                        Accessible.name: "Delete binding " + (card.index + 1)
                        Accessible.description: "Removes the row and its chord."
                        onClicked: root.removeRow(card.index)
                    }
                }

                // The chord field. Record (or Enter/Space while this item has
                // focus) starts HotkeysBridge's capture; while it listens this
                // surface is the whole state: a static accent border, the
                // "Press the chord…" label and the four modifier chips. No
                // pulse and no animation: the border is the capture cue
                // (Theme.reduceMotion is irrelevant because nothing moves).
                //
                // The chips read the staged chord text, so they light once the
                // bridge has accepted a chord. They cannot light while a key is
                // still held: the bridge must consume KeyPress application-wide
                // (that is how the chord reaches it before a field or shortcut),
                // and QML only ever sees the matching KeyRelease. A live
                // held-modifier feed needs a bridge signal; see
                // docs/wip/ui-tail/HOTKEY-CAPTURE.md.
                Rectangle {
                    id: chordSurface
                    objectName: "hotkeyCaptureSurface"

                    readonly property string chord: root.keysFor(card.index)
                    readonly property bool bound: chord !== ""

                    width: parent.width
                    implicitHeight: chordColumn.implicitHeight + Theme.space3 * 2
                    height: implicitHeight
                    radius: Theme.radiusSm
                    color: card.listening ? Theme.accentSoft : Theme.surface
                    // Static state cue; the second border is the keyboard focus
                    // ring, drawn inside the same edge instead of outside so the
                    // card layout does not move when focus arrives.
                    border.width: card.listening ? Theme.focusWidth : Theme.borderWidth
                    border.color: card.listening ? Theme.accent
                                  : (chordSurface.activeFocus ? Theme.selectedEdge
                                                              : Theme.fieldEdge)
                    activeFocusOnTab: true

                    Accessible.role: Accessible.Grouping
                    Accessible.name: card.listening
                                     ? "Capturing the chord for binding "
                                       + (card.index + 1) + ". Press the chord. Escape cancels."
                                     : "Chord for binding " + (card.index + 1) + ": "
                                       + (chordSurface.bound ? chordSurface.chord : "not set")
                    Accessible.description: "Enter or Space starts capture. Escape cancels and "
                                            + "keeps the previous chord. Backspace is recorded "
                                            + "as the Backspace key; a binding always needs a "
                                            + "chord, so use Clear to unbind the row."

                    function startCapture() {
                        chordSurface.forceActiveFocus()
                        root.beginRowCapture(card.index)
                    }

                    Keys.onPressed: function (event) {
                        // Outside capture this item can own the keyboard; while
                        // the bridge listens it consumes KeyPress first, so this
                        // handler never sees a chord key.
                        if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter
                                || event.key === Qt.Key_Space) {
                            event.accepted = true
                            if (hotkeysBridge.available && !card.listening)
                                chordSurface.startCapture()
                            return
                        }
                        // Backspace is deliberately not an unset here:
                        // settings.hotkeys has no row without a chord
                        // (ferrous-config-ffi rejects empty keys as
                        // keys_required), so Clear/Delete are the honest unbind.
                    }

                    Column {
                        id: chordColumn
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space3
                        spacing: Theme.space2

                        Text {
                            width: parent.width
                            text: card.listening
                                  ? "Press the chord…"
                                  : (chordSurface.bound
                                     ? chordSurface.chord
                                     : "No chord — press Record, then the keys.")
                            color: card.listening ? Theme.text
                                                  : (chordSurface.bound ? Theme.text
                                                                        : Theme.faint)
                            font.family: card.listening ? Theme.uiFont : Theme.monoFont
                            font.pixelSize: card.listening ? Theme.fontBody : Theme.fontMeta
                            font.weight: card.listening ? Font.DemiBold : Font.Normal
                            elide: Text.ElideRight
                        }

                        Row {
                            spacing: Theme.space2

                            Repeater {
                                // Canonical modifier order (keys.rs::canonical).
                                // `Win` is the user-facing name for the `Meta`
                                // token, so both spellings light this chip.
                                model: ["Ctrl", "Alt", "Shift", "Win"]

                                Rectangle {
                                    id: modifierChip
                                    required property string modelData

                                    readonly property bool lit: !card.listening
                                                              && root.chordModifierLit(
                                                                     chordSurface.chord,
                                                                     modifierChip.modelData)

                                    implicitWidth: modifierChipLabel.implicitWidth
                                                   + Theme.space3 * 2
                                    implicitHeight: 18
                                    width: implicitWidth
                                    height: implicitHeight
                                    radius: Theme.pill(height)
                                    color: modifierChip.lit ? Theme.accentSoft : "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: modifierChip.lit
                                                  ? Theme.selectedEdge
                                                  : (card.listening ? Theme.accentDim
                                                                    : Theme.lineSoft)

                                    Text {
                                        id: modifierChipLabel
                                        anchors.centerIn: parent
                                        text: modifierChip.modelData
                                        color: modifierChip.lit
                                               ? Theme.text
                                               : (card.listening ? Theme.muted
                                                                 : Theme.faint)
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.weight: Font.DemiBold
                                    }
                                }
                            }
                        }

                        Text {
                            width: parent.width
                            visible: card.listening
                            text: "Escape cancels · Backspace is a key"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }

                        // The bridge's own rejection/conflict text, verbatim.
                        // Capture stays active after a rejection, so this sits
                        // inside the capture state instead of replacing it.
                        Text {
                            width: parent.width
                            visible: root.captureMessageRow === card.index
                                     && root.captureMessage !== ""
                            text: root.captureMessage
                            color: Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                            Accessible.role: Accessible.AlertMessage
                            Accessible.name: root.captureMessage
                        }
                    }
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

                    FerrousField {
                        id: padField
                        Layout.fillWidth: true
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMono
                        compact: true
                        text: card.modelData.pad !== undefined ? card.modelData.pad : ""
                        placeholderText: "Soundboard pad id"
                        onEditingFinished: root.setField(card.index, "pad", text)
                    }

                    FerrousCombo {
                        compact: true
                        implicitWidth: 140
                        model: root.padChoices()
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

                FerrousCombo {
                    id: actionCombo
                    Layout.fillWidth: true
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

                    FerrousField {
                        id: paramField
                        Layout.fillWidth: true
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMono
                        compact: true
                        text: addPopup.params[modelData.name] !== undefined
                              ? addPopup.params[modelData.name] : ""
                        placeholderText: modelData.kind === "soundboard_pad"
                                         ? "Soundboard pad id" : modelData.name
                        onTextEdited: addPopup.params[modelData.name] = text
                    }

                    FerrousCombo {
                        compact: true
                        visible: modelData.kind === "scene"
                                 || modelData.kind === "source"
                                 || modelData.kind === "soundboard_pad"
                        implicitWidth: 120
                        model: root.choicesFor(modelData.kind)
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
                    border.width: hotkeysBridge.capturing && root.addCapture
                                  ? Theme.focusWidth : Theme.borderWidth
                    border.color: hotkeysBridge.capturing && root.addCapture
                                  ? Theme.accent : Theme.fieldEdge

                    Accessible.role: Accessible.Grouping
                    Accessible.name: hotkeysBridge.capturing && root.addCapture
                                     ? "Capturing a chord for the new binding. Press the chord. "
                                       + "Escape cancels."
                                     : "Chord for the new binding: "
                                       + (addPopup.capturedKeys !== ""
                                          ? addPopup.capturedKeys : "not recorded")
                    Accessible.description: "Record starts capture. Escape cancels. Backspace "
                                            + "is recorded as a key; a binding always needs a chord."

                    Text {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space3
                        text: hotkeysBridge.capturing && root.addCapture
                              ? "Press the chord… Escape cancels."
                              : (addPopup.capturedKeys !== "" ? addPopup.capturedKeys
                                                              : "Not recorded yet")
                        color: hotkeysBridge.capturing && root.addCapture
                               ? Theme.text
                               : (addPopup.capturedKeys !== "" ? Theme.text : Theme.faint)
                        font.family: hotkeysBridge.capturing && root.addCapture
                                     ? Theme.uiFont : Theme.monoFont
                        font.pixelSize: hotkeysBridge.capturing && root.addCapture
                                        ? Theme.fontMeta : Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }

                FerrousButton {
                    compact: true
                    visible: !(hotkeysBridge.capturing && root.addCapture)
                    text: "Record"
                    enabled: hotkeysBridge.available
                    Accessible.name: "Record a chord for the new binding"
                    Accessible.description: "Captures the next chord. Escape cancels."
                    onClicked: addPopup.beginCapture()
                }

                FerrousButton {
                    compact: true
                    visible: hotkeysBridge.capturing && root.addCapture
                    text: "Cancel"
                    Accessible.name: "Cancel recording the new binding's chord"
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
                Accessible.role: Accessible.AlertMessage
                Accessible.name: addPopup.message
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
