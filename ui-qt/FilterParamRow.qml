import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// One schema parameter of one filter row, on the mockup's parameter grid
// (docs/mockups/ui-editing-docks.html §1 `.param`: `62px 1fr 52px`, 7 px gap).
//
//   62 px  the parameter name, elided, with the "@default" reset glyph when the
//          staged value differs from the schema default
//   rail   the range: a FerrousSlider on its 4 px well, or — for kinds with no
//          range (bool, enum, text, path, color, rgb) — the same cell holds the
//          editor, so every row in the block shares one left edge
//   52 px  the value: a right-aligned mono value cell (the mockup's `.v`, the
//          same border as a field) that also takes a typed number
//
// The schema entry still decides the editor: bool -> check box, int/float ->
// rail + value, text -> field, path -> field + picker, color -> hex field +
// swatch, enum -> combo, rgb -> three channels. Nothing is hard-coded per
// filter: `param` comes from `ferrous.filters.schema/1`, including label, help,
// min/max/step, unit, default and `advanced`. The crate validates every edit,
// so an out-of-range value comes back as an error for this exact parameter.
//
// Writes are staged, not streamed: the rail commits once on release (and on a
// keyboard/wheel change), the value box on release or Return, exactly as the
// previous full-width spin did with `commitOnRelease`. A per-pixel write would
// rebuild `filtersBridge.rows` under the drag.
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
    readonly property bool numeric: root.kind === "int" || root.kind === "float"

    // The mockup's measured parameter columns.
    readonly property int labelWidth: 62
    readonly property int valueWidth: 52

    readonly property real rangeFrom: root.param.min !== undefined ? Number(root.param.min) : 0
    readonly property real rangeTo: root.param.max !== undefined ? Number(root.param.max) : 100
    readonly property real rangeStep: root.param.step !== undefined ? Number(root.param.step) : 1
    readonly property int rangeDecimals: root.param.decimals !== undefined
                                         ? Number(root.param.decimals) : 0

    implicitHeight: Math.max(Theme.controlSm, content.implicitHeight)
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
            if (valueField !== null)
                valueField.text = root.formatValue(valueNow())
            if (rail !== null && !rail.pressed) {
                const numeric = Number(valueNow())
                rail.value = isFinite(numeric) ? numeric : root.rangeFrom
            }
            if (root.valueNow() !== null && isFinite(Number(root.valueNow())))
                root.lastCommitted = Number(root.valueNow())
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

    // ------------------------------------------------------------ formatting
    // The value cell is 52 px (mockup `.param .v`): the number, right-aligned
    // mono, with the schema's unit suffix flush against it (`0°`). At 52 px a
    // 4-5 glyph number is the budget, which is what the mockup shows.
    function formatValue(v) {
        const n = Number(v)
        if (!isFinite(n))
            return ""
        const text = root.rangeDecimals > 0
                     ? n.toFixed(root.rangeDecimals)
                     : String(Math.round(n))
        const unit = root.param.unitSuffix !== undefined ? String(root.param.unitSuffix) : ""
        return unit !== "" ? text + unit : text
    }

    // The rail mirrors the value box while a drag is in flight, so the 52 px
    // cell is the number the user is looking at.
    function previewRail(v) {
        if (valueField !== null && !root.loading)
            valueField.text = root.formatValue(v)
    }

    // What the bridge already holds. `sync()` re-points it on every model
    // refresh, so a reload never stages an edit that nobody made.
    property real lastCommitted: NaN

    function commitRail(v) {
        if (root.loading || !root.ready)
            return
        if (isFinite(root.lastCommitted) && Math.abs(v - root.lastCommitted) < 1e-9)
            return
        root.lastCommitted = v
        root.edited(root.paramId, v)
    }

    // Typing into the 52 px cell: parse, clamp to the schema range, normalise
    // the display, then stage. A value the validator rejects snaps back to the
    // current one instead of staging a NaN.
    function commitTyped(text) {
        if (root.loading || !root.ready)
            return
        const parsed = parseFloat(String(text).replace(/[^0-9eE+.\-]/g, ""))
        if (!isFinite(parsed)) {
            valueField.text = root.formatValue(root.valueNow())
            return
        }
        const clamped = Math.max(root.rangeFrom, Math.min(root.rangeTo, parsed))
        root.lastCommitted = clamped
        valueField.text = root.formatValue(clamped)
        root.edited(root.paramId, clamped)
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

        // The measured grid: 62 px name / rail / 52 px value.
        RowLayout {
            id: grid

            Layout.fillWidth: true
            spacing: Theme.space3

            // ------------------------------------------------- 62 px name column
            Item {
                id: labelCell

                Layout.preferredWidth: root.labelWidth
                Layout.minimumWidth: root.labelWidth
                Layout.fillHeight: true
                implicitHeight: Math.max(labelText.implicitHeight, Theme.controlSm)

                Text {
                    id: labelText
                    anchors.left: parent.left
                    anchors.right: resetGlyphHost.visible ? resetGlyphHost.left : parent.right
                    anchors.rightMargin: resetGlyphHost.visible ? Theme.space1 : 0
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.param.label !== undefined ? root.param.label : ""
                    color: root.marked ? Theme.warn : Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight

                    HoverHandler { id: helpHover }
                }

                // "@default": the one-parameter reset the full-width row used to
                // carry. A glyph, not a button. It is a real key: a 24 px target
                // (WCAG 2.5.8), a focus ring, Return/Space; the label keeps its
                // width and elides, the reset only appears when the value differs.
                Item {
                    id: resetGlyphHost

                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    width: Theme.controlSm
                    height: Theme.controlSm
                    visible: root.differs()
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("Reset %1 to the schema default")
                                     .arg(root.param.label !== undefined ? root.param.label : "")
                    Accessible.description: qsTr("Sets the field back to %1.")
                                             .arg(JSON.stringify(root.defaultNow()))
                    Keys.onReturnPressed: {
                        if (!root.loading)
                            root.edited(root.paramId, root.defaultNow())
                    }
                    Keys.onEnterPressed: {
                        if (!root.loading)
                            root.edited(root.paramId, root.defaultNow())
                    }
                    Keys.onSpacePressed: {
                        if (!root.loading)
                            root.edited(root.paramId, root.defaultNow())
                    }

                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: -Theme.space1
                        radius: Theme.radiusXs
                        color: "transparent"
                        border.width: Theme.focusWidth
                        border.color: Theme.focusRing
                        visible: resetGlyphHost.activeFocus
                    }

                    Text {
                        anchors.centerIn: parent
                        text: "\u21BA"
                        color: resetGlyphHost.activeFocus ? Theme.text
                                                          : resetHover.hovered ? Theme.text
                                                                               : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        Accessible.ignored: true
                    }

                    HoverHandler {
                        id: resetHover
                        cursorShape: Qt.PointingHandCursor
                    }

                    TapHandler {
                        onTapped: {
                            if (!root.loading)
                                root.edited(root.paramId, root.defaultNow())
                        }
                    }

                    FerrousToolTip {
                        text: qsTr("Reset to the schema default (")
                                      + JSON.stringify(root.defaultNow()) + ")"
                        shown: resetHover.hovered
                    }
                }
            }

            // ------------------------------------------------------ the rail cell
            FerrousSlider {
                id: rail

                visible: root.numeric
                Layout.fillWidth: true
                Layout.minimumWidth: 40
                Layout.alignment: Qt.AlignVCenter
                implicitHeight: Theme.controlSm
                from: root.rangeFrom
                to: root.rangeTo > root.rangeFrom ? root.rangeTo : root.rangeFrom + 1
                stepSize: root.rangeStep > 0 ? root.rangeStep : 1
                snapMode: root.rangeStep >= 1 ? Slider.SnapAlways : Slider.NoSnap
                enabled: !root.loading
                Accessible.name: root.param.label !== undefined ? root.param.label : ""

                // Drag: preview every move, write once when the cap is released.
                onMoved: root.previewRail(value)
                onPressedChanged: {
                    if (!pressed)
                        root.commitRail(value)
                }
                // A key or a wheel moves the value without ever pressing the cap:
                // commit the settled value, not one write per notch.
                onValueChanged: {
                    if (!root.loading && !pressed)
                        railCommit.restart()
                }
            }

            // ----------------------------------------------------- 52 px value cell
            // The mockup's `.v`: a bordered readout you can also type into.
            // The rail is the drag; the cell spends no width on a grip, so a
            // 4-5 glyph number (the mockup's own `1.05` / `0°`) fits.
            FerrousField {
                id: valueField

                visible: root.numeric
                Layout.preferredWidth: root.valueWidth
                Layout.minimumWidth: root.valueWidth
                Layout.alignment: Qt.AlignVCenter
                implicitHeight: Theme.controlSm
                compact: true
                leftPadding: Theme.space2
                rightPadding: Theme.space2
                horizontalAlignment: Text.AlignRight
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMono
                readOnly: root.loading
                invalid: root.marked
                Accessible.name: root.param.label !== undefined ? root.param.label : ""
                Accessible.description: valueField.text
                                       + (root.param.unit !== undefined
                                          && String(root.param.unit) !== ""
                                          ? " " + root.param.unit : "")
                validator: DoubleValidator {
                    bottom: root.rangeFrom
                    top: root.rangeTo
                    decimals: root.rangeDecimals
                    notation: DoubleValidator.StandardNotation
                }
                onEditingFinished: root.commitTyped(text)
                onAccepted: root.commitTyped(text)
            }

            // ------------------------------------- kinds with no range share the cell
            FerrousField {
                id: textField

                visible: root.kind === "text" || root.kind === "path" || root.kind === "color"
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMono
                compact: true
                invalid: root.marked
                placeholderText: root.param.nonEmpty === true ? "required" : ""
                Accessible.name: root.param.label !== undefined ? root.param.label : ""
                Accessible.description: root.kind === "color"
                                        ? qsTr("Colour value; the swatch beside it opens the picker.")
                                        : (root.kind === "path" ? qsTr("File path; Browse opens a picker.")
                                                                : qsTr("Text value."))
                onEditingFinished: {
                    if (!root.loading)
                        root.edited(root.paramId, text)
                }
            }

            FerrousButton {
                visible: root.kind === "path"
                text: "Browse\u2026"
                compact: true
                onClicked: fileDialog.open()
            }

            Rectangle {
                visible: root.kind === "color"
                Layout.preferredWidth: Theme.controlSm
                Layout.preferredHeight: Theme.controlSm
                Layout.alignment: Qt.AlignVCenter
                radius: Theme.radiusBadge
                color: root.param.swatch !== undefined ? root.param.swatch : "#000000"
                border.width: Theme.borderWidth
                border.color: Theme.border

                // The swatch is the only colour picker for a filter parameter, so
                // it is a key (Return/Space) with a name, not a bare tap target.
                activeFocusOnTab: true
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("Choose %1")
                                  .arg(root.param.label !== undefined ? root.param.label : "")
                Accessible.description: qsTr("Opens the colour picker for this parameter.")
                Keys.onReturnPressed: colorDialog.open()
                Keys.onEnterPressed: colorDialog.open()
                Keys.onSpacePressed: colorDialog.open()

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: -Theme.focusWidth
                    radius: parent.radius + Theme.focusWidth
                    color: "transparent"
                    border.width: Theme.focusWidth
                    border.color: Theme.focusRing
                    visible: parent.activeFocus
                }

                HoverHandler { cursorShape: Qt.PointingHandCursor }
                TapHandler { onTapped: colorDialog.open() }
            }

            FerrousCheck {
                id: boolCheck

                visible: root.kind === "bool"
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                implicitHeight: Theme.controlSm
                text: checked ? "On" : "Off"
                // The row's visible name is the label cell; "On"/"Off" alone does
                // not say which parameter it belongs to.
                Accessible.name: root.param.label !== undefined ? root.param.label : ""
                onToggled: {
                    if (!root.loading)
                        root.edited(root.paramId, checked)
                }
            }

            FerrousCombo {
                id: enumCombo

                visible: root.kind === "enum" && root.hasOptions
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                compact: true
                model: root.param.options
                textRole: "label"
                onActivated: function (index) {
                    if (!root.loading && index >= 0 && index < root.param.options.length)
                        root.edited(root.paramId, root.param.options[index].value)
                }
            }

            // ---------------------------------------------------------------- rgb
            RowLayout {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                spacing: Theme.space2
                visible: root.kind === "rgb"

                Rectangle {
                    Layout.preferredWidth: 52
                    Layout.preferredHeight: Theme.controlSm
                    radius: Theme.radiusControl
                    color: Theme.surface
                    border.width: redField.activeFocus || root.marked ? Theme.focusWidth : Theme.borderWidth
                    border.color: root.marked ? Theme.warn
                                              : redField.activeFocus ? Theme.accent : Theme.border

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

                        FerrousField {
                            id: redField
                            Layout.fillWidth: true
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMono
                            bare: true
                            horizontalAlignment: Text.AlignRight
                            padding: 0
                            // No placeholder on a channel cell, so the component's
                            // placeholder fallback named it "" (docs/A11Y-GAPS.md §1).
                            Accessible.name: qsTr("Red")
                            validator: IntValidator { bottom: 0; top: 255 }
                            onEditingFinished: root.commitChannel(0, text)
                        }
                    }
                }

                Rectangle {
                    Layout.preferredWidth: 52
                    Layout.preferredHeight: Theme.controlSm
                    radius: Theme.radiusControl
                    color: Theme.surface
                    border.width: greenField.activeFocus || root.marked ? Theme.focusWidth : Theme.borderWidth
                    border.color: root.marked ? Theme.warn
                                              : greenField.activeFocus ? Theme.accent : Theme.border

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

                        FerrousField {
                            id: greenField
                            Layout.fillWidth: true
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMono
                            bare: true
                            horizontalAlignment: Text.AlignRight
                            padding: 0
                            Accessible.name: qsTr("Green")
                            validator: IntValidator { bottom: 0; top: 255 }
                            onEditingFinished: root.commitChannel(1, text)
                        }
                    }
                }

                Rectangle {
                    Layout.preferredWidth: 52
                    Layout.preferredHeight: Theme.controlSm
                    radius: Theme.radiusControl
                    color: Theme.surface
                    border.width: blueField.activeFocus || root.marked ? Theme.focusWidth : Theme.borderWidth
                    border.color: root.marked ? Theme.warn
                                              : blueField.activeFocus ? Theme.accent : Theme.border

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

                        FerrousField {
                            id: blueField
                            Layout.fillWidth: true
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMono
                            bare: true
                            horizontalAlignment: Text.AlignRight
                            padding: 0
                            Accessible.name: qsTr("Blue")
                            validator: IntValidator { bottom: 0; top: 255 }
                            onEditingFinished: root.commitChannel(2, text)
                        }
                    }
                }

                Rectangle {
                    Layout.preferredWidth: Theme.controlSm
                    Layout.preferredHeight: Theme.controlSm
                    radius: Theme.radiusBadge
                    color: Qt.rgba(root.channelValue(0) / 255, root.channelValue(1) / 255,
                                   root.channelValue(2) / 255, 1)
                    border.width: Theme.borderWidth
                    border.color: Theme.border
                }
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
    }

    FerrousToolTip {
        text: root.param.help !== undefined ? root.param.help : ""
        shown: helpHover.hovered && root.param.help !== undefined
                         && root.param.help !== ""
        hoverDelay: 600
    }

    // Settles a keyboard/wheel change on the rail into one staged write.
    Timer {
        id: railCommit
        interval: 140
        repeat: false
        onTriggered: root.commitRail(rail.value)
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
