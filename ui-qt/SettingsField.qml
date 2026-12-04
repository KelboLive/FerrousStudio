import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

// One schema field row. Everything shown here comes from the schema document:
// label, help, kind, range, step, unit, enum options, visibility and the secret
// flag. The widget is chosen by `kind`; no range or option list is duplicated
// in QML.
//
// `record` is set when the row belongs to a list item (destinations/hotkeys/
// links). In that case the value is read from and written into the record object
// and `owner` persists the whole list through configBridge.setValue(listPath).
Item {
    id: root

    property var field: ({})
    property var record: null
    property var owner: null
    property string path: ""
    property int depth: 0
    property bool highlighted: false
    readonly property bool isSettingsField: true

    // Suppresses the control's own change signals while a value is loaded.
    property bool loading: false
    property string localError: ""

    readonly property bool nested: record !== null && record !== undefined
    // A dependency that changes when visibility conditions may have changed.
    readonly property var tick: nested && owner !== null ? owner.visibilityTick
                                                        : configBridge.revision
    readonly property bool isSecret: field.secret === true
    readonly property bool isAdvanced: field.advanced === true
    // Lists and JSON objects need the full row width; the 196 px label column
    // would leave too little room for a record card.
    readonly property bool wideKind: field.kind === "list" || field.kind === "object"
    readonly property string unit: field.unit !== undefined ? field.unit : ""
    readonly property var options: field.options !== undefined ? field.options : []
    readonly property bool hasOptions: options !== undefined && options.length > 0
    readonly property bool isEmpty: field === undefined || Object.keys(field).length === 0

    implicitHeight: isEmpty ? 0 : content.implicitHeight
    height: implicitHeight
    width: parent ? parent.width : 480
    visible: !isEmpty && visibleNow()

    function getPath(object, dotted) {
        var current = object
        var parts = ("" + dotted).split(".")
        for (var i = 0; i < parts.length; ++i) {
            if (current === null || current === undefined)
                return undefined
            current = current[parts[i]]
        }
        return current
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

    function rawValue() {
        if (nested)
            return getPath(record, field.path)
        return configBridge.value(path)
    }

    function writeValue(value) {
        if (loading)
            return
        localError = ""
        if (nested) {
            setPath(record, field.path, value)
            if (owner !== null)
                owner.noteEdited()
        } else {
            configBridge.setValue(path, value)
        }
    }

    function sameValue(a, b) {
        if (a === b)
            return true
        return JSON.stringify(a) === JSON.stringify(b)
    }

    function conditionValue(condition) {
        if (nested)
            return getPath(record, condition.path)
        return configBridge.value(condition.path)
    }

    function equalsAny(value, list) {
        if (list === undefined || list === null)
            return false
        for (var i = 0; i < list.length; ++i) {
            if (sameValue(value, list[i]))
                return true
            if (value !== undefined && value !== null && list[i] !== undefined
                    && list[i] !== null && ("" + value) === ("" + list[i]))
                return true
        }
        return false
    }

    function visibleNow() {
        // Read the dependency so a condition re-evaluates when the document or
        // the owning list changes.
        var dependency = tick
        if (dependency === undefined)
            return true
        var conditions = field.visible_when
        if (conditions === undefined || conditions === null)
            return true
        for (var i = 0; i < conditions.length; ++i) {
            if (!equalsAny(conditionValue(conditions[i]), conditions[i].equals_any))
                return false
        }
        return true
    }

    function optionIndexFor(value) {
        for (var i = 0; i < options.length; ++i) {
            if (sameValue(options[i].value, value)
                    || ("" + options[i].value) === ("" + value))
                return i
        }
        return -1
    }

    function optionValueAt(index) {
        if (index < 0 || index >= options.length)
            return null
        return options[index].value
    }

    function optionNameAt(index) {
        if (index < 0 || index >= options.length)
            return ""
        return options[index].name
    }

    function currentMask() {
        var value = rawValue()
        return value === undefined || value === null ? 0 : Number(value)
    }

    function toggleMask(bit, on) {
        var mask = currentMask()
        if (on)
            mask = mask | bit
        else
            mask = mask & ~bit
        writeValue(mask)
    }

    function maskHas(bit) {
        return (currentMask() & bit) !== 0
    }

    function sizeEnabled() {
        var value = rawValue()
        return value !== undefined && value !== null
    }

    function sizePart(index, fallback) {
        var value = rawValue()
        if (value === undefined || value === null)
            return fallback
        return Number(value[index])
    }

    function sizeMinimum(index) {
        var minimum = field.min
        return minimum !== undefined && minimum !== null ? Number(minimum[index]) : 0
    }

    function sizeMaximum(index) {
        var maximum = field.max
        return maximum !== undefined && maximum !== null ? Number(maximum[index]) : 7680
    }

    function commitSize() {
        if (loading)
            return
        if (!sizeSwitch.checked) {
            writeValue(null)
            return
        }
        writeValue([Math.round(sizeWidth.value), Math.round(sizeHeight.value)])
    }

    function isFolderPath() {
        var key = ("" + field.path).split(".").pop().toLowerCase()
        return key.indexOf("folder") >= 0 || key.indexOf("directory") >= 0
                || key.indexOf("dir") >= 0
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

    function browsePath() {
        if (isFolderPath()) {
            folderDialog.currentFolder = textField.text !== "" ? "file:///" + textField.text
                                                               : ""
            folderDialog.open()
        } else {
            fileDialog.currentFile = textField.text !== "" ? "file:///" + textField.text : ""
            fileDialog.open()
        }
    }

    function reload() {
        if (isEmpty)
            return
        loading = true
        localError = ""
        var value = rawValue()

        boolCheck.checked = value === true

        if (field.kind === "int" || field.kind === "float") {
            numberSpin.decimals = field.kind === "float"
                    ? Math.max(1, Math.min(3, decimalPlaces(field.step)))
                    : 0
            numberSpin.from = field.min !== undefined ? Number(field.min) : 0
            numberSpin.to = field.max !== undefined ? Number(field.max) : 100000
            numberSpin.step = field.step !== undefined ? Number(field.step)
                                                       : (field.kind === "int" ? 1 : 0.1)
            numberSpin.value = value === undefined || value === null ? 0 : Number(value)
        }

        textField.text = value === undefined || value === null ? "" : ("" + value)

        if (hasOptions) {
            var index = optionIndexFor(value)
            enumCombo.currentIndex = index
            enumCombo.editText = index >= 0 ? optionNameAt(index)
                                            : (value === undefined || value === null ? "" : ("" + value))
        } else {
            sourceCombo.editText = value === undefined || value === null ? "" : ("" + value)
        }

        var mask = value === undefined || value === null ? 0 : Number(value)
        maskRepeater.mask = mask

        if (field.kind === "size") {
            sizeSwitch.checked = value !== undefined && value !== null
            sizeWidth.value = sizePart(0, 1080)
            sizeHeight.value = sizePart(1, 1920)
            sizeWidth.from = sizeMinimum(0)
            sizeWidth.to = sizeMaximum(0)
            sizeHeight.from = sizeMinimum(1)
            sizeHeight.to = sizeMaximum(1)
            sizeWidth.unit = "px"
            sizeHeight.unit = "px"
        }

        if (field.kind === "object") {
            objectArea.text = value === undefined || value === null
                    ? "{}" : JSON.stringify(value)
        }

        loading = false
    }

    function decimalPlaces(step) {
        if (step === undefined || step === null)
            return 2
        var text = "" + step
        var dot = text.indexOf(".")
        if (dot < 0)
            return 0
        return text.length - dot - 1
    }

    Component.onCompleted: reload()

    Connections {
        target: configBridge
        function onDocumentChanged() {
            root.reload()
        }
        function onFieldChanged(changedPath) {
            if (changedPath === root.path)
                root.reload()
        }
    }

    Rectangle {
        anchors.fill: parent
        z: -1
        radius: Theme.radiusSm
        color: Theme.accentSoft
        visible: root.highlighted
    }

    Column {
        id: content
        width: parent.width
        spacing: Theme.space2

        RowLayout {
            width: parent.width
            spacing: Theme.space3

            Text {
                Layout.preferredWidth: root.wideKind ? 0 : 196
                visible: !root.wideKind
                Layout.alignment: Qt.AlignVCenter
                text: root.field.label !== undefined ? root.field.label : root.field.path
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                wrapMode: Text.WordWrap
                elide: Text.ElideRight
                maximumLineCount: 2
            }

            Rectangle {
                visible: root.field.affects === "restart" && !root.wideKind
                Layout.preferredWidth: 48
                Layout.preferredHeight: 12
                radius: 3
                color: Theme.accentSoft

                Text {
                    anchors.centerIn: parent
                    text: "RESTART"
                    color: Theme.accent
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 0.5
                }
            }

            // ---------------------------------------------------- bool
            CheckBox {
                id: boolCheck
                visible: root.field.kind === "bool"
                Layout.fillWidth: true
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                text: checked ? "On" : "Off"
                enabled: !root.loading
                onToggled: root.writeValue(checked)
            }

            // ---------------------------------------------- int / float
            SettingsDragSpin {
                id: numberSpin
                visible: root.field.kind === "int" || root.field.kind === "float"
                Layout.preferredWidth: 172
                unit: root.unit
                onCommitted: function (value) { root.writeValue(value) }
            }

            // ------------------------------------------- text / path / color
            RowLayout {
                visible: root.field.kind === "text" || root.field.kind === "path"
                Layout.fillWidth: true
                spacing: Theme.space3

                TextField {
                    id: textField
                    Layout.fillWidth: true
                    implicitHeight: 26
                    selectByMouse: true
                    echoMode: root.isSecret ? TextInput.Password : TextInput.Normal
                    placeholderText: root.isSecret ? "Secret value" : ""
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    color: Theme.text
                    leftPadding: 8
                    rightPadding: 8
                    topPadding: 0
                    bottomPadding: 0
                    background: Rectangle {
                        color: Theme.surface
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: textField.activeFocus ? Theme.accent : Theme.border
                    }
                    onEditingFinished: {
                        if (!root.loading)
                            root.writeValue(text)
                    }
                }

                FerrousButton {
                    visible: root.field.kind === "path"
                    text: "Browse…"
                    compact: true
                    onClicked: root.browsePath()
                }

                Rectangle {
                    visible: root.isSecret
                    width: 30
                    height: 20
                    radius: 4
                    color: Theme.accentSoft
                    border.width: 1
                    border.color: Theme.accentDim

                    Text {
                        anchors.centerIn: parent
                        text: "KEY"
                        color: Theme.accent
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }
                }
            }

            // ---------------------------------------------------- enum
            ComboBox {
                id: enumCombo
                visible: root.field.kind === "enum" && root.hasOptions
                Layout.fillWidth: true
                implicitHeight: 26
                leftPadding: 8
                rightPadding: 8
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                model: {
                    var names = []
                    for (var i = 0; i < root.options.length; ++i)
                        names.push(root.options[i].name)
                    return names
                }
                background: Rectangle {
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: enumCombo.activeFocus ? Theme.accent : Theme.border
                }
                contentItem: Text {
                    text: enumCombo.displayText
                    color: Theme.text
                    font: enumCombo.font
                    elide: Text.ElideRight
                    verticalAlignment: Text.AlignVCenter
                }
                onActivated: function (index) {
                    if (!root.loading)
                        root.writeValue(root.optionValueAt(index))
                }
            }

            // Enum whose choices only the shell knows (devices, encoders).
            // The schema names the source but the config service does not
            // enumerate it, so this is an editable field rather than an
            // invented list.
            ComboBox {
                id: sourceCombo
                visible: root.field.kind === "enum" && !root.hasOptions
                Layout.fillWidth: true
                implicitHeight: 26
                editable: true
                leftPadding: 8
                rightPadding: 8
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                model: [""]
                background: Rectangle {
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: sourceCombo.activeFocus ? Theme.accent : Theme.border
                }
                onAccepted: {
                    if (!root.loading)
                        root.writeValue(sourceCombo.editText)
                }
                onActivated: function (index) {
                    if (!root.loading)
                        root.writeValue(sourceCombo.editText)
                }
                onActiveFocusChanged: {
                    if (!activeFocus && !root.loading)
                        root.writeValue(sourceCombo.editText)
                }
            }

            // ------------------------------------------------ multiselect
            Flow {
                visible: root.field.kind === "multiselect"
                Layout.fillWidth: true
                Layout.preferredHeight: implicitHeight
                spacing: Theme.space3

                Repeater {
                    id: maskRepeater
                    property int mask: 0
                    model: root.options

                    CheckBox {
                        required property var modelData
                        text: modelData.name
                        checked: (maskRepeater.mask & Number(modelData.value)) !== 0
                        enabled: !root.loading
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        onToggled: root.toggleMask(Number(modelData.value), checked)
                    }
                }
            }

            // ----------------------------------------------------- size
            RowLayout {
                visible: root.field.kind === "size"
                Layout.fillWidth: true
                spacing: Theme.space3

                CheckBox {
                    id: sizeSwitch
                    text: "Enabled"
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    onToggled: root.commitSize()
                }

                SettingsDragSpin {
                    id: sizeWidth
                    Layout.preferredWidth: 130
                    visible: sizeSwitch.checked
                    onCommitted: root.commitSize()
                }

                Text {
                    visible: sizeSwitch.checked
                    text: "×"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                }

                SettingsDragSpin {
                    id: sizeHeight
                    Layout.preferredWidth: 130
                    visible: sizeSwitch.checked
                    onCommitted: root.commitSize()
                }
            }

            // ---------------------------------------------------- color
            RowLayout {
                visible: root.field.kind === "color"
                Layout.fillWidth: true
                spacing: Theme.space3

                Rectangle {
                    width: 42
                    height: 24
                    radius: Theme.radiusSm
                    color: {
                        root.tick
                        return root.rawValue() ? ("" + root.rawValue()) : "transparent"
                    }
                    border.width: 1
                    border.color: Theme.border

                    MouseArea {
                        anchors.fill: parent
                        onClicked: colorDialog.open()
                    }
                }

                FerrousButton {
                    text: "Pick…"
                    compact: true
                    onClicked: colorDialog.open()
                }

                TextField {
                    Layout.fillWidth: true
                    implicitHeight: 24
                    text: {
                        root.tick
                        return root.rawValue() ? ("" + root.rawValue()) : ""
                    }
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    color: Theme.text
                    background: Rectangle {
                        color: Theme.surface
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: Theme.border
                    }
                    onEditingFinished: root.writeValue(text)
                }
            }

            // ----------------------------------------------------- list
            // (Wide kinds are rendered below the label row; see wideKind.)

            // --------------------------------------------------- object
            // (Wide kinds are rendered below the label row; see wideKind.)
        }

        // Wide kinds get the full content width: label on its own line, then
        // the list/JSON editor. This keeps record cards and JSON readable.
        Column {
            width: parent.width
            visible: root.wideKind
            spacing: Theme.space2

            RowLayout {
                width: parent.width
                spacing: Theme.space3

                Text {
                    Layout.fillWidth: true
                    text: root.field.label !== undefined ? root.field.label : root.field.path
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.bold: true
                    wrapMode: Text.WordWrap
                }

                Rectangle {
                    visible: root.field.affects === "restart"
                    Layout.preferredWidth: 48
                    Layout.preferredHeight: 12
                    radius: 3
                    color: Theme.accentSoft

                    Text {
                        anchors.centerIn: parent
                        text: "RESTART"
                        color: Theme.accent
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 0.5
                    }
                }
            }

            Item {
                id: wideListContainer

                visible: root.field.kind === "list"
                width: parent.width
                implicitHeight: visible && wideListLoader.item ? wideListLoader.item.implicitHeight : 0
                height: implicitHeight

                Loader {
                    id: wideListLoader
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    active: root.field.kind === "list"
                    // `settings.hotkeys` gets the chord editor (Record / Clear /
                    // Add); every other list keeps the generic record cards.
                    source: active
                            ? (root.path === "hotkeys" ? "HotkeyListField.qml"
                                                       : "SettingsListField.qml")
                            : ""
                    onLoaded: {
                        item.field = root.field
                        item.path = root.path
                        item.width = wideListContainer.width
                    }
                    onWidthChanged: {
                        if (item !== null)
                            item.width = width
                    }
                }
            }

            Column {
                visible: root.field.kind === "object"
                width: parent.width
                spacing: Theme.space2

                TextArea {
                    id: objectArea
                    width: parent.width
                    implicitHeight: 54
                    selectByMouse: true
                    wrapMode: TextEdit.Wrap
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    color: Theme.text
                    background: Rectangle {
                        color: Theme.surface
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: Theme.border
                    }
                }

                RowLayout {
                    width: parent.width
                    spacing: Theme.space3

                    FerrousButton {
                        text: "Apply JSON"
                        compact: true
                        onClicked: {
                            try {
                                var parsed = JSON.parse(objectArea.text)
                                if (parsed === null || typeof parsed !== "object")
                                    throw new Error("expected a JSON object")
                                root.localError = ""
                                root.writeValue(parsed)
                            } catch (error) {
                                root.localError = "Not valid JSON: " + error
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: root.field.help !== undefined ? root.field.help : ""
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }
            }
        }

        // Help is part of the schema; show it under the control rather than
        // hiding it in a tooltip only.
        Text {
            width: parent.width
            visible: root.field.help !== undefined && root.field.help !== ""
                     && root.field.kind !== "object"
            text: root.field.help
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            wrapMode: Text.WordWrap
        }

        Text {
            width: parent.width
            visible: root.errorText() !== ""
            text: root.errorText()
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            wrapMode: Text.WordWrap
        }

        Text {
            width: parent.width
            visible: root.errorText() === "" && root.warningText() !== ""
            text: root.warningText()
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            wrapMode: Text.WordWrap
        }

        Rectangle {
            width: parent.width
            height: 1
            color: Theme.lineSoft
            opacity: 0.5
        }
    }

    function errorText() {
        // reading revision/errorCount makes the binding re-evaluate on edits
        var dependency = configBridge.revision + configBridge.errorCount
        return dependency >= 0 ? configBridge.errorAt(root.path) : ""
    }

    function warningText() {
        var dependency = configBridge.revision + configBridge.warningCount
        return dependency >= 0 ? configBridge.warningAt(root.path) : ""
    }

    FolderDialog {
        id: folderDialog
        title: "Choose a folder"
        onAccepted: root.writeValue(root.urlToPath(selectedFolder))
    }

    FileDialog {
        id: fileDialog
        title: "Choose a file"
        fileMode: FileDialog.OpenFile
        onAccepted: root.writeValue(root.urlToPath(selectedFile))
    }

    ColorDialog {
        id: colorDialog
        title: "Colour"
        selectedColor: root.rawValue() ? ("" + root.rawValue()) : "#ffffff"
        onAccepted: root.writeValue("" + selectedColor)
    }
}
