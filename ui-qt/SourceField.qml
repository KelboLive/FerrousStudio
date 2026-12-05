import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// One generated row of the source editor. The widget is chosen by the catalog field's `type` and
// its values by `source`/`options`; this file knows no source kind. Edits update the editor's draft
// (no write to the engine); a picker pick hands the whole ready `source` object back instead, so
// the stable id and the legacy mirror are written together.
ColumnLayout {
    id: root

    property var field: ({})
    property var value: undefined
    property int valueWidth: 0

    signal edited(string name, var value)
    signal pickedSource(string sourceText)

    spacing: Theme.space2

    readonly property string fieldType: field.type !== undefined ? String(field.type) : "string"
    readonly property string sourceName: field.source !== undefined ? String(field.source) : ""
    readonly property bool isAddress: field.address === true
    readonly property bool hasIdentity: field.id_field !== undefined
                                     && String(field.id_field) !== ""
    readonly property string label: field.label !== undefined ? String(field.label) : ""
    readonly property string note: field.note !== undefined ? String(field.note) : ""
    readonly property string unit: field.unit !== undefined ? String(field.unit) : ""
    readonly property bool optional: field.optional === true
    readonly property bool secret: field.secret === true

    Layout.fillWidth: true

    // Local widget state, synced from the draft value. The draft is the authority; the widgets
    // never write the config directly.
    property string textValue: ""
    property real numberValue: 0
    property bool boolValue: false
    property color colourValue: "transparent"
    property real outlineWidth: 0
    property bool sizeAuto: true
    property int sizeWidth: 0
    property int sizeHeight: 0
    property string jsonValue: "{}"
    property var entries: []
    property int currentIndex: -1
    property string choiceText: ""

    function bgraToColor(bgra) {
        if (bgra === undefined || bgra === null || bgra.length < 4)
            return "transparent"
        return Qt.rgba(bgra[2] / 255, bgra[1] / 255, bgra[0] / 255, bgra[3] / 255)
    }

    function syncFromValue() {
        const v = root.value
        root.textValue = (v === undefined || v === null) ? "" : String(v)
        root.numberValue = (v === undefined || v === null) ? 0 : Number(v)
        root.boolValue = v === true
        root.jsonValue = v === undefined || v === null ? "{}" : String(v)
        if (root.fieldType === "color") {
            root.colourValue = root.bgraToColor(v)
        } else if (root.fieldType === "outline") {
            const bgra = (v !== undefined && v !== null && v.length >= 2) ? v[0] : [0, 0, 0, 255]
            root.colourValue = root.bgraToColor(bgra)
            root.outlineWidth = (v !== undefined && v !== null && v.length >= 2) ? Number(v[1]) : 0
        } else if (root.fieldType === "size") {
            root.sizeAuto = v === undefined || v === null || v.length !== 2
            root.sizeWidth = root.sizeAuto ? 0 : Number(v[0])
            root.sizeHeight = root.sizeAuto ? 0 : Number(v[1])
        }
        root.rebuildEntries()
    }

    function rebuildEntries() {
        let list = []
        if (root.sourceName !== "") {
            // A grouped list (the OBS type list) carries section rows: the popup shows them, a
            // ComboBox must not.
            const choices = engineBridge.choicesFor(root.sourceName)
            for (let i = 0; i < choices.length; ++i) {
                if (choices[i].section === true)
                    continue
                list.push(choices[i])
            }
        } else if (root.field.options !== undefined) {
            for (let i = 0; i < root.field.options.length; ++i) {
                list.push({ key: root.field.options[i], label: String(root.field.options[i]),
                            detail: "", value: root.field.options[i], sourceText: "" })
            }
        }
        root.entries = list
        let found = -1
        for (let i = 0; i < list.length; ++i) {
            if (String(list[i].value) === String(root.value))
                found = i
        }
        root.currentIndex = found
        root.choiceText = found >= 0 ? String(list[found].label)
                                     : (root.value === undefined || root.value === null
                                        ? "" : String(root.value))
    }

    function commit(valueToWrite) {
        root.edited(String(root.field.name), valueToWrite)
    }

    function openPicker() {
        if (root.sourceName === "")
            return
        picker.subject = root.label
        picker.currentValue = root.value
        picker.sourceName = root.sourceName
        picker.open()
    }

    onValueChanged: root.syncFromValue()
    Component.onCompleted: root.syncFromValue()

    Connections {
        target: engineBridge
        function onDeviceListsChanged() { root.rebuildEntries() }
        function onCollectionChanged() { root.rebuildEntries() }
    }

    RowLayout {
        Layout.fillWidth: true
        spacing: Theme.space3

        Text {
            text: root.label
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            Layout.fillWidth: true
            elide: Text.ElideRight
        }

        Rectangle {
            visible: root.isAddress
            implicitWidth: root.isAddress ? addressTag.implicitWidth + 8 : 0
            height: 14
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: Theme.border

            Text {
                id: addressTag
                anchors.centerIn: parent
                text: "address"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.scaled(8)
            }

            ToolTip.visible: addressHover.hovered
            ToolTip.text: "Changing this re-opens the capture"
            HoverHandler { id: addressHover }
        }
    }

    // ---- bool -------------------------------------------------------------------------------
    FerrousCheck {
        Layout.fillWidth: true
        visible: root.fieldType === "bool"
        checked: root.boolValue
        text: root.boolValue ? "On" : "Off"
        onToggled: {
            root.boolValue = checked
            root.commit(checked)
        }
    }

    // ---- int / float ------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "int" || root.fieldType === "float"
        spacing: Theme.space2

        FerrousButton {
            text: "−"
            compact: true
            Layout.preferredWidth: 24
            onClicked: {
                const step = root.field.step !== undefined ? Number(root.field.step)
                                                           : (root.fieldType === "int" ? 1 : 0.5)
                root.numberValue = Math.max(root.minValue(), root.numberValue - step)
                root.commit(root.fieldType === "int" ? Math.round(root.numberValue)
                                                     : root.numberValue)
            }
        }

        FerrousField {
            id: numberField
            Layout.fillWidth: true
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMono
            fill: Theme.panelFill
            text: root.fieldType === "int" ? String(Math.round(root.numberValue))
                                           : String(Number(root.numberValue).toFixed(2))
            horizontalAlignment: TextInput.AlignRight
            validator: DoubleValidator {
                bottom: root.minValue()
                top: root.maxValue()
                decimals: root.fieldType === "int" ? 0 : 2
            }
            onEditingFinished: {
                const parsed = Number(text)
                if (!isNaN(parsed)) {
                    root.numberValue = parsed
                    root.commit(root.fieldType === "int" ? Math.round(parsed) : parsed)
                } else {
                    root.syncFromValue()
                }
            }
        }

        FerrousButton {
            text: "+"
            compact: true
            Layout.preferredWidth: 24
            onClicked: {
                const step = root.field.step !== undefined ? Number(root.field.step)
                                                           : (root.fieldType === "int" ? 1 : 0.5)
                root.numberValue = Math.min(root.maxValue(), root.numberValue + step)
                root.commit(root.fieldType === "int" ? Math.round(root.numberValue)
                                                     : root.numberValue)
            }
        }

        Text {
            visible: root.unit !== ""
            text: root.unit
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }
    }

    function minValue() {
        return root.field.min !== undefined ? Number(root.field.min) : -999999
    }

    function maxValue() {
        return root.field.max !== undefined ? Number(root.field.max) : 999999
    }

    // ---- string / text / path ---------------------------------------------------------------
    FerrousField {
        Layout.fillWidth: true
        fill: Theme.panelFill
        visible: root.fieldType === "string" || root.fieldType === "path" || root.fieldType === "text"
        text: root.textValue
        placeholderText: root.optional ? "optional" : "required"
        echoMode: root.secret ? TextInput.Password : TextInput.Normal
        onTextEdited: root.textValue = text
        onActiveFocusChanged: if (!activeFocus && root.textValue !== String(
                                  root.value === undefined || root.value === null
                                  ? "" : root.value))
                                  root.commit(root.textValue)
    }

    FerrousArea {
        Layout.fillWidth: true
        fill: Theme.panelFill
        visible: root.fieldType === "text"
        text: root.textValue
        placeholderText: root.optional ? "optional" : "required"
        wrapMode: TextEdit.Wrap
        implicitHeight: 64
        onTextChanged: {
            if (text === root.textValue)
                return
            root.textValue = text
            root.commit(text)
        }
    }

    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "path"
        spacing: Theme.space2

        FerrousButton {
            text: "Browse…"
            compact: true
            onClicked: fileDialog.open()
        }

        Text {
            Layout.fillWidth: true
            text: root.field.url === true ? "a file or a stream URL" : "a file"
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.scaled(8)
            elide: Text.ElideRight
        }
    }

    // ---- choice -----------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "choice"
        spacing: Theme.space2

        FerrousCombo {
            id: choiceBox
            Layout.fillWidth: true
            fill: Theme.panelFill
            // The closed box shows the stored choice (or a hint), not whatever
            // currentIndex happens to name.
            displayText: root.choiceText !== "" ? root.choiceText : "Choose…"
            placeholder: root.choiceText === ""
            model: root.entries
            textRole: "label"
            currentIndex: root.currentIndex
            Accessible.name: root.label
            onActivated: function (index) {
                if (index < 0 || index >= root.entries.length)
                    return
                const entry = root.entries[index]
                root.currentIndex = index
                root.choiceText = String(entry.label)
                if (entry.sourceText !== undefined && String(entry.sourceText) !== "")
                    root.pickedSource(String(entry.sourceText))
                else
                    root.commit(entry.value)
            }
        }

        FerrousButton {
            text: "Select…"
            compact: true
            visible: root.sourceName !== ""
            enabled: root.sourceName !== ""
            onClicked: root.openPicker()
        }

        FerrousButton {
            text: "⟳"
            compact: true
            Layout.preferredWidth: 24
            visible: root.sourceName !== ""
            onClicked: {
                engineBridge.refreshChoices(root.sourceName)
                root.rebuildEntries()
            }
        }
    }

    // ---- color ------------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "color"
        spacing: Theme.space3

        Rectangle {
            implicitWidth: 44
            height: 22
            radius: Theme.radiusSm
            color: root.colourValue
            border.width: 1
            border.color: Theme.border
            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    colourDialog.selectedColor = root.colourValue
                    colourDialog.open()
                }
            }
        }

        Text {
            Layout.fillWidth: true
            text: root.bgraLabel()
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }

        FerrousButton {
            text: "Choose…"
            compact: true
            onClicked: {
                colourDialog.selectedColor = root.colourValue
                colourDialog.open()
            }
        }
    }

    function bgraLabel() {
        if (root.fieldType === "color" && root.value !== undefined && root.value !== null)
            return "BGRA " + root.value.join(", ")
        return ""
    }

    // ---- size -------------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "size"
        spacing: Theme.space3

        FerrousCheck {
            text: "Auto"
            checked: root.sizeAuto
            onToggled: {
                root.sizeAuto = checked
                root.commit(checked ? null : [root.sizeWidth > 0 ? root.sizeWidth : 1280,
                                              root.sizeHeight > 0 ? root.sizeHeight : 720])
            }
        }

        FerrousField {
            Layout.preferredWidth: 64
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMono
            fill: Theme.panelFill
            enabled: !root.sizeAuto
            text: String(root.sizeWidth)
            horizontalAlignment: TextInput.AlignRight
            validator: IntValidator { bottom: 1; top: 16384 }
            onEditingFinished: {
                root.sizeWidth = Number(text)
                root.commit([root.sizeWidth, root.sizeHeight])
            }
        }

        Text { text: "×"; color: Theme.faint; font.pixelSize: Theme.scaled(10) }

        FerrousField {
            Layout.preferredWidth: 64
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMono
            fill: Theme.panelFill
            enabled: !root.sizeAuto
            text: String(root.sizeHeight)
            horizontalAlignment: TextInput.AlignRight
            validator: IntValidator { bottom: 1; top: 16384 }
            onEditingFinished: {
                root.sizeHeight = Number(text)
                root.commit([root.sizeWidth, root.sizeHeight])
            }
        }
    }

    // ---- outline ----------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "outline"
        spacing: Theme.space3

        Rectangle {
            implicitWidth: 44
            height: 22
            radius: Theme.radiusSm
            color: root.colourValue
            border.width: 1
            border.color: Theme.border
            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    colourDialog.selectedColor = root.colourValue
                    colourDialog.open()
                }
            }
        }

        FerrousField {
            Layout.preferredWidth: 56
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMono
            fill: Theme.panelFill
            text: String(Math.round(root.outlineWidth))
            horizontalAlignment: TextInput.AlignRight
            validator: IntValidator { bottom: 0; top: 64 }
            onEditingFinished: {
                root.outlineWidth = Number(text)
                root.commit([root.colourValue, root.outlineWidth])
            }
        }

        Text { text: "px"; color: Theme.faint; font.family: Theme.monoFont; font.pixelSize: Theme.scaled(9) }
        Item { Layout.fillWidth: true }
    }

    // ---- json -------------------------------------------------------------------------------
    FerrousArea {
        Layout.fillWidth: true
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMono
        fill: Theme.panelFill
        visible: root.fieldType === "json"
        text: root.jsonValue
        wrapMode: TextEdit.Wrap
        implicitHeight: 72
        onTextChanged: {
            if (text === root.jsonValue)
                return
            root.jsonValue = text
            root.commit(text)
        }
    }

    // ---- note / local validation ------------------------------------------------------------
    Text {
        Layout.fillWidth: true
        visible: root.note !== "" || root.requiredMissing()
        text: root.requiredMissing() ? "Required before the source can be created."
                                     : root.note
        color: root.requiredMissing() ? Theme.warn : Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        wrapMode: Text.WordWrap
    }

    function requiredMissing() {
        if (root.optional)
            return false
        const v = root.value
        return v === undefined || v === null || (String(v).trim() === "")
    }

    FileDialog {
        id: fileDialog
        title: root.label
        fileMode: FileDialog.OpenFile
        nameFilters: {
            const accept = root.field.accept
            if (accept === undefined || accept === null || accept.length === 0)
                return ["All files (*)"]
            return ["Files (" + accept.map(function (e) { return "*." + e }).join(" ") + ")",
                    "All files (*)"]
        }
        onAccepted: {
            let path = String(selectedFile)
            if (path.startsWith("file:///"))
                path = path.substring(8)
            else if (path.startsWith("file://"))
                path = path.substring(7)
            root.textValue = decodeURIComponent(path)
            root.commit(root.textValue)
        }
    }

    ColorDialog {
        id: colourDialog
        title: root.label
        onAccepted: {
            if (root.fieldType === "outline")
                root.commit([selectedColor, root.outlineWidth])
            else
                root.commit(selectedColor)
            root.colourValue = selectedColor
        }
    }

    SourcePicker {
        id: picker
        onPicked: function (entry) {
            if (entry.sourceText !== undefined && String(entry.sourceText) !== "")
                root.pickedSource(String(entry.sourceText))
            else
                root.commit(entry.value)
        }
    }
}
