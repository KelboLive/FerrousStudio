import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// One generated row of the source editor, drawn to the source-editor mockup
// (docs/mockups/ui-source-editor.html §1): a 10 px muted label with an
// "optional"/"address" 9 px mono tag, the control, then the engine's own note.
// The widget is chosen by the catalog field's `type` and its values by
// `source`/`options`; this file knows no source kind. Edits update the editor's
// draft (no write to the engine); a picker pick hands the whole ready `source`
// object back instead, so the stable id and the legacy mirror are written
// together.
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
    // `choice` picks from a named list; `id` (clone.source) is the same pick and stores a
    // collection item id, so both are the one combo row (DESIGN-SOURCE-EDITOR §3.2).
    readonly property bool choiceLike: root.fieldType === "choice" || root.fieldType === "id"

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

    function currentText() {
        return root.value === undefined || root.value === null ? "" : String(root.value)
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

    function minValue() {
        return root.field.min !== undefined ? Number(root.field.min) : -999999
    }

    function maxValue() {
        return root.field.max !== undefined ? Number(root.field.max) : 999999
    }

    // The kit puts the range in the number field's tooltip (ui-kit "Number field").
    function rangeText() {
        if (root.field.min === undefined && root.field.max === undefined)
            return ""
        return qsTr("Range ") + root.minValue() + "–" + root.maxValue()
                + (root.unit !== "" ? " " + root.unit : "")
    }

    function bgraLabel() {
        if (root.fieldType === "color" && root.value !== undefined && root.value !== null)
            return "BGRA " + root.value.join(", ")
        return ""
    }

    function requiredMissing() {
        if (root.optional)
            return false
        const v = root.value
        return v === undefined || v === null || (String(v).trim() === "")
    }

    // The note under the row: the engine's own sentence, else the validation line, else the
    // path hint the field has no other place to say.
    function noteText() {
        if (root.requiredMissing())
            return qsTr("Required before the source can be created.")
        if (root.note !== "")
            return root.note
        if (root.fieldType === "path")
            return root.field.url === true ? qsTr("a file or a stream URL") : qsTr("a file")
        return ""
    }

    function knownType() {
        const t = root.fieldType
        return t === "bool" || t === "int" || t === "float" || t === "string" || t === "path"
                || t === "text" || root.choiceLike || t === "color" || t === "size"
                || t === "outline" || t === "json"
    }

    onValueChanged: root.syncFromValue()
    Component.onCompleted: root.syncFromValue()

    Connections {
        target: engineBridge
        function onDeviceListsChanged() { root.rebuildEntries() }
        function onCollectionChanged() { root.rebuildEntries() }
    }

    component Tag: Rectangle {
        id: tag

        property string label: ""
        property string tip: ""

        implicitWidth: tagText.implicitWidth + Theme.space2 * 2
        implicitHeight: Theme.fontMicro + Theme.space3
        radius: Theme.radiusBadge
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.lineSoft

        Text {
            id: tagText
            anchors.centerIn: parent
            text: tag.label
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }

        HoverHandler { id: tagHover; enabled: tag.tip !== "" }

        FerrousToolTip {
            text: tag.tip
            shown: tagHover.hovered
        }
    }

    // ---- label row ---------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        spacing: Theme.space2

        Text {
            Layout.fillWidth: true
            text: root.label
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
        }

        Tag {
            visible: root.optional
            label: "optional"
        }

        Tag {
            visible: root.isAddress
            label: "address"
            tip: root.hasIdentity
                 ? qsTr("Changing this clears the stored id and re-opens the capture")
                 : qsTr("Changing this re-opens the capture")
        }
    }

    // ---- bool --------------------------------------------------------------------------------
    FerrousCheck {
        Layout.fillWidth: true
        visible: root.fieldType === "bool"
        checked: root.boolValue
        text: root.boolValue ? "On" : "Off"
        Accessible.name: root.label
        Accessible.description: root.note
        onToggled: {
            root.boolValue = checked
            root.commit(checked)
        }
    }

    // ---- int / float -------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "int" || root.fieldType === "float"
        spacing: Theme.space2

        FerrousButton {
            text: "−"
            compact: true
            Layout.preferredWidth: Theme.controlSm
            Accessible.name: qsTr("Decrease") + " " + root.label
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
            fill: Theme.mockWell
            text: root.fieldType === "int" ? String(Math.round(root.numberValue))
                                           : String(Number(root.numberValue).toFixed(2))
            horizontalAlignment: TextInput.AlignRight
            Accessible.name: root.label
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

            FerrousToolTip {
                text: root.rangeText()
                shown: numberHover.hovered && root.rangeText() !== ""
            }

            HoverHandler { id: numberHover }
        }

        FerrousButton {
            text: "+"
            compact: true
            Layout.preferredWidth: Theme.controlSm
            Accessible.name: qsTr("Increase") + " " + root.label
            onClicked: {
                const step = root.field.step !== undefined ? Number(root.field.step)
                                                           : (root.fieldType === "int" ? 1 : 0.5)
                root.numberValue = Math.min(root.maxValue(), root.numberValue + step)
                root.commit(root.fieldType === "int" ? Math.round(root.numberValue)
                                                     : root.numberValue)
            }
        }

        // The unit is a label beside the box, never part of the value (mockup "numbers").
        Text {
            visible: root.unit !== ""
            text: root.unit
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }
    }

    // ---- string / path -----------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "string" || root.fieldType === "path"
        spacing: Theme.space2

        FerrousField {
            id: textField
            Layout.fillWidth: true
            fill: Theme.mockWell
            font.family: root.fieldType === "path" ? Theme.monoFont : Theme.uiFont
            font.pixelSize: root.fieldType === "path" ? Theme.fontMono : Theme.fontBody
            text: root.textValue
            placeholderText: root.optional ? qsTr("optional") : ""
            echoMode: root.secret ? TextInput.Password : TextInput.Normal
            Accessible.name: root.label
            onTextEdited: root.textValue = text
            onActiveFocusChanged: if (!activeFocus && root.textValue !== root.currentText())
                                      root.commit(root.textValue)
        }

        FerrousButton {
            visible: root.fieldType === "path"
            text: qsTr("Browse…")
            compact: true
            Accessible.name: qsTr("Browse for") + " " + root.label
            onClicked: fileDialog.open()
        }
    }

    // ---- multi-line text ---------------------------------------------------------------------
    FerrousArea {
        Layout.fillWidth: true
        fill: Theme.mockWell
        visible: root.fieldType === "text"
        text: root.textValue
        placeholderText: root.optional ? qsTr("optional") : ""
        wrapMode: TextEdit.Wrap
        implicitHeight: 64
        Accessible.name: root.label
        onTextChanged: {
            if (text === root.textValue)
                return
            root.textValue = text
            root.commit(text)
        }
    }

    // ---- choice / id -------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.choiceLike
        spacing: Theme.space2

        FerrousCombo {
            id: choiceBox
            Layout.fillWidth: true
            fill: Theme.mockWell
            // The closed box shows the stored choice (or a hint), not whatever
            // currentIndex happens to name.
            displayText: root.choiceText !== "" ? root.choiceText : qsTr("Choose…")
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
            text: qsTr("Select…")
            compact: true
            visible: root.sourceName !== ""
            enabled: root.sourceName !== ""
            Accessible.name: qsTr("Pick") + " " + root.label
            onClicked: root.openPicker()
        }

        FerrousButton {
            iconOnly: true
            iconName: "refresh"
            visible: root.sourceName !== ""
            Accessible.name: qsTr("Refresh the list")
            onClicked: {
                engineBridge.refreshChoices(root.sourceName)
                root.rebuildEntries()
            }

            FerrousToolTip {
                text: qsTr("Re-read the list; the stored value is kept")
                shown: parent.hovered
            }
        }
    }

    // ---- color -------------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "color"
        spacing: Theme.space3

        Rectangle {
            implicitWidth: 44
            implicitHeight: Theme.rowTable
            radius: Theme.radiusXs
            color: root.colourValue
            border.width: Theme.borderWidth
            border.color: Theme.fieldEdge

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("Choose") + " " + root.label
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
            font.pixelSize: Theme.fontTable
            elide: Text.ElideRight
        }

        FerrousButton {
            text: qsTr("Choose…")
            compact: true
            onClicked: {
                colourDialog.selectedColor = root.colourValue
                colourDialog.open()
            }
        }
    }

    // ---- size --------------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "size"
        spacing: Theme.space2

        FerrousCheck {
            text: qsTr("Auto")
            checked: root.sizeAuto
            Accessible.name: root.label + " " + qsTr("automatic")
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
            fill: Theme.mockWell
            enabled: !root.sizeAuto
            text: String(root.sizeWidth)
            horizontalAlignment: TextInput.AlignRight
            Accessible.name: root.label + " " + qsTr("width")
            validator: IntValidator { bottom: 1; top: 16384 }
            onEditingFinished: {
                root.sizeWidth = Number(text)
                root.commit([root.sizeWidth, root.sizeHeight])
            }
        }

        Text {
            text: "×"
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }

        FerrousField {
            Layout.preferredWidth: 64
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMono
            fill: Theme.mockWell
            enabled: !root.sizeAuto
            text: String(root.sizeHeight)
            horizontalAlignment: TextInput.AlignRight
            Accessible.name: root.label + " " + qsTr("height")
            validator: IntValidator { bottom: 1; top: 16384 }
            onEditingFinished: {
                root.sizeHeight = Number(text)
                root.commit([root.sizeWidth, root.sizeHeight])
            }
        }

        Item { Layout.fillWidth: true }
    }

    // ---- outline -----------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        visible: root.fieldType === "outline"
        spacing: Theme.space3

        Rectangle {
            implicitWidth: 44
            implicitHeight: Theme.rowTable
            radius: Theme.radiusXs
            color: root.colourValue
            border.width: Theme.borderWidth
            border.color: Theme.fieldEdge

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("Choose the outline colour")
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
            fill: Theme.mockWell
            text: String(Math.round(root.outlineWidth))
            horizontalAlignment: TextInput.AlignRight
            Accessible.name: qsTr("Outline width")
            validator: IntValidator { bottom: 0; top: 64 }
            onEditingFinished: {
                root.outlineWidth = Number(text)
                root.commit([root.colourValue, root.outlineWidth])
            }
        }

        Text {
            text: "px"
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }

        Item { Layout.fillWidth: true }
    }

    // ---- json --------------------------------------------------------------------------------
    FerrousArea {
        Layout.fillWidth: true
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMono
        fill: Theme.mockWell
        visible: root.fieldType === "json"
        text: root.jsonValue
        wrapMode: TextEdit.Wrap
        implicitHeight: 72
        Accessible.name: root.label
        onTextChanged: {
            if (text === root.jsonValue)
                return
            root.jsonValue = text
            root.commit(text)
        }
    }

    // ---- a type this build has no widget for: show the stored value, never hide it -----------
    Text {
        Layout.fillWidth: true
        visible: !root.knownType()
        text: root.currentText()
        color: Theme.muted
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        wrapMode: Text.WordWrap
        maximumLineCount: 3
        elide: Text.ElideRight
    }

    // ---- note / local validation -------------------------------------------------------------
    Text {
        Layout.fillWidth: true
        visible: root.noteText() !== ""
        text: root.noteText()
        color: root.requiredMissing() ? Theme.warn : Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        lineHeight: Theme.fontMeta + Theme.space1
        lineHeightMode: Text.FixedHeight
        wrapMode: Text.WordWrap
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
