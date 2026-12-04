import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// One schema parameter of one filter row. The schema entry decides the editor:
// bool -> check box, int/float -> SettingsDragSpin, text -> field, path -> field
// + picker, color -> hex field + swatch, enum -> combo, rgb -> three channels.
//
// Nothing is hard-coded per filter: `param` comes from
// `ferrous.filters.schema/1`, including label, help, min/max/step, unit,
// default and `advanced`. The crate validates every edit, so an out-of-range
// value comes back as an error for this exact parameter (shown here).
Item {
    id: root

    property int filterIndex: -1
    property var param: ({ "kind": "" })
    property bool loading: false
    property bool ready: false

    signal edited(string paramId, var value)

    readonly property string kind: root.param.kind !== undefined ? root.param.kind : ""
    readonly property string paramId: root.param.id !== undefined ? root.param.id : ""
    readonly property string paramError: root.param.error !== undefined ? root.param.error : ""
    readonly property bool marked: root.paramError !== ""
    readonly property bool hasOptions: root.param.options !== undefined
                                       && root.param.options !== null
                                       && root.param.options.length > 0

    implicitHeight: content.implicitHeight
    implicitWidth: 120

    function valueNow() {
        return root.param.value !== undefined ? root.param.value : null
    }

    function defaultNow() {
        return root.param.default !== undefined ? root.param.default : null
    }

    function differs() {
        if (root.param.set !== true)
            return false
        return JSON.stringify(root.valueNow()) !== JSON.stringify(root.defaultNow())
    }

    function sync() {
        if (!root.ready)
            return
        loading = true
        if (kind === "int" || kind === "float") {
            if (numberSpin !== null) {
                numberSpin.value = Number(valueNow())
                numberSpin.refreshText()
            }
        } else if (kind === "text" || kind === "path" || kind === "color") {
            if (textField !== null)
                textField.text = valueNow() === null ? "" : ("" + valueNow())
        } else if (kind === "bool") {
            if (boolCheck !== null)
                boolCheck.checked = valueNow() === true
        } else if (kind === "enum") {
            if (enumCombo !== null) {
                var index = -1
                for (var i = 0; i < root.param.options.length; ++i) {
                    if (String(root.param.options[i].value) === String(root.valueNow())) {
                        index = i
                        break
                    }
                }
                enumCombo.currentIndex = index
            }
        } else if (kind === "rgb") {
            if (redField !== null) {
                redField.text = String(root.channelValue(0))
                greenField.text = String(root.channelValue(1))
                blueField.text = String(root.channelValue(2))
            }
        }
        loading = false
    }

    function channelValue(channel) {
        var value = root.valueNow()
        if (value === null || value === undefined || value.length < 3)
            return 0
        return Math.round(Number(value[channel]))
    }

    function commitChannel(channel, text) {
        if (root.loading)
            return
        var number = Number(text)
        if (!isFinite(number))
            return
        var channels = [root.channelValue(0), root.channelValue(1), root.channelValue(2)]
        channels[channel] = Math.max(0, Math.min(255, Math.round(number)))
        redField.text = String(channels[0])
        greenField.text = String(channels[1])
        blueField.text = String(channels[2])
        root.edited(root.paramId, channels)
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

    onParamChanged: sync()
    Component.onCompleted: {
        ready = true
        sync()
    }

    ColumnLayout {
        id: content

        width: parent.width
        spacing: Theme.space1

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Text {
                id: paramLabel
                Layout.fillWidth: true
                text: root.param.label !== undefined ? root.param.label : ""
                color: root.marked ? Theme.warn : Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight

                HoverHandler { id: helpHover }
            }

            Text {
                visible: root.param.advanced === true
                text: "ADV"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 0.6
            }

            FerrousButton {
                visible: root.differs()
                text: "↺"
                compact: true
                implicitWidth: 24
                implicitHeight: Theme.controlSm
                font.pixelSize: Theme.fontMicro
                Accessible.name: qsTr("Reset to the schema default")
                onClicked: {
                    if (!root.loading)
                        root.edited(root.paramId, root.defaultNow())
                }

                ToolTip.visible: hovered
                ToolTip.text: "Reset to the schema default ("
                              + JSON.stringify(root.defaultNow()) + ")"
            }
        }

        // ------------------------------------------------------ int / float
        SettingsDragSpin {
            id: numberSpin
            visible: root.kind === "int" || root.kind === "float"
            Layout.fillWidth: true
            implicitHeight: 24
            from: root.param.min !== undefined ? Number(root.param.min) : 0
            to: root.param.max !== undefined ? Number(root.param.max) : 100
            step: root.param.step !== undefined ? Number(root.param.step) : 1
            decimals: root.param.decimals !== undefined ? Number(root.param.decimals) : 0
            unit: root.param.unitSuffix !== undefined ? root.param.unitSuffix : ""
            commitOnRelease: true
            readOnly: root.loading
            onCommitted: function (value) {
                if (!root.loading)
                    root.edited(root.paramId, value)
            }
        }

        // ------------------------------------------------- text / path/color
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2
            visible: root.kind === "text" || root.kind === "path" || root.kind === "color"

            TextField {
                id: textField
                Layout.fillWidth: true
                implicitHeight: 24
                selectByMouse: true
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                color: Theme.text
                leftPadding: 6
                rightPadding: 6
                topPadding: 0
                bottomPadding: 0
                placeholderText: root.param.nonEmpty === true ? "required" : ""
                background: Rectangle {
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: root.marked ? Theme.warn
                                              : (textField.activeFocus ? Theme.accent
                                                                       : Theme.border)
                }
                onEditingFinished: {
                    if (!root.loading)
                        root.edited(root.paramId, text)
                }
            }

            FerrousButton {
                visible: root.kind === "path"
                text: "Browse…"
                compact: true
                onClicked: fileDialog.open()
            }

            Rectangle {
                visible: root.kind === "color"
                width: 24
                height: 22
                radius: Theme.radiusSm
                color: root.param.swatch !== undefined ? root.param.swatch : "#000000"
                border.width: 1
                border.color: Theme.border
                HoverHandler { cursorShape: Qt.PointingHandCursor }
                TapHandler { onTapped: colorDialog.open() }
            }
        }

        // ---------------------------------------------------------------- bool
        CheckBox {
            id: boolCheck
            visible: root.kind === "bool"
            Layout.fillWidth: true
            implicitHeight: Theme.controlSm
            text: checked ? "On" : "Off"
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            onToggled: {
                if (!root.loading)
                    root.edited(root.paramId, checked)
            }
        }

        // ---------------------------------------------------------------- enum
        ComboBox {
            id: enumCombo
            visible: root.kind === "enum" && root.hasOptions
            Layout.fillWidth: true
            implicitHeight: 26
            leftPadding: 8
            rightPadding: 8
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            model: root.param.options
            textRole: "label"
            onActivated: function (index) {
                if (!root.loading && index >= 0 && index < root.param.options.length)
                    root.edited(root.paramId, root.param.options[index].value)
            }
        }

        // ----------------------------------------------------------------- rgb
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2
            visible: root.kind === "rgb"

            Item { Layout.fillWidth: true }

            Rectangle {
                Layout.preferredWidth: 58
                implicitHeight: 24
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: root.marked ? Theme.warn : Theme.border

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 5
                    anchors.rightMargin: 3
                    spacing: Theme.space1

                    Text {
                        text: "R"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    TextField {
                        id: redField
                        Layout.fillWidth: true
                        selectByMouse: true
                        horizontalAlignment: Text.AlignRight
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        color: Theme.text
                        padding: 0
                        validator: IntValidator { bottom: 0; top: 255 }
                        background: Rectangle { color: "transparent" }
                        onEditingFinished: root.commitChannel(0, text)
                    }
                }
            }

            Rectangle {
                Layout.preferredWidth: 58
                implicitHeight: 24
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: root.marked ? Theme.warn : Theme.border

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 5
                    anchors.rightMargin: 3
                    spacing: Theme.space1

                    Text {
                        text: "G"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    TextField {
                        id: greenField
                        Layout.fillWidth: true
                        selectByMouse: true
                        horizontalAlignment: Text.AlignRight
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        color: Theme.text
                        padding: 0
                        validator: IntValidator { bottom: 0; top: 255 }
                        background: Rectangle { color: "transparent" }
                        onEditingFinished: root.commitChannel(1, text)
                    }
                }
            }

            Rectangle {
                Layout.preferredWidth: 58
                implicitHeight: 24
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: root.marked ? Theme.warn : Theme.border

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 5
                    anchors.rightMargin: 3
                    spacing: Theme.space1

                    Text {
                        text: "B"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    TextField {
                        id: blueField
                        Layout.fillWidth: true
                        selectByMouse: true
                        horizontalAlignment: Text.AlignRight
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        color: Theme.text
                        padding: 0
                        validator: IntValidator { bottom: 0; top: 255 }
                        background: Rectangle { color: "transparent" }
                        onEditingFinished: root.commitChannel(2, text)
                    }
                }
            }

            Rectangle {
                width: 24
                height: 24
                radius: Theme.radiusSm
                color: Qt.rgba(root.channelValue(0) / 255, root.channelValue(1) / 255,
                               root.channelValue(2) / 255, 1)
                border.width: 1
                border.color: Theme.border
            }
        }

        // ------------------------------------------------------------- error
        Text {
            Layout.fillWidth: true
            visible: root.marked
            text: root.marked ? root.paramError : ""
            color: Theme.warn
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            wrapMode: Text.WordWrap
        }

        ToolTip.visible: helpHover.hovered && root.param.help !== undefined
                         && root.param.help !== ""
        ToolTip.text: root.param.help !== undefined ? root.param.help : ""
        ToolTip.delay: 600
    }

    FileDialog {
        id: fileDialog
        title: "Choose a file"
        fileMode: FileDialog.OpenFile
        onAccepted: {
            var path = root.urlToPath(selectedFile)
            textField.text = path
            root.edited(root.paramId, path)
        }
    }

    ColorDialog {
        id: colorDialog
        title: "Choose a colour"
        selectedColor: root.param.swatch !== undefined ? root.param.swatch : "#000000"
        onAccepted: {
            var hex = selectedColor.toString()
            if (hex.length === 9)
                hex = "#" + hex.slice(3)
            textField.text = hex
            root.edited(root.paramId, hex)
        }
    }
}
