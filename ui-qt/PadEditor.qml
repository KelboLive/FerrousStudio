import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import FerrousShell

// Inline Soundboard pad editor.
//
// Mirrors the egui pad editor in app.rs:4638-4792: name, sound file, hotkey,
// play/hold mode, retrigger policy, volume and colour. It only edits local
// fields and emits a patch object; the panel decides how to store it. The same
// item works inline under the grid (the default) or inside a Dialog/Popup.
Rectangle {
    id: root

    property string padId: ""
    property string padLabel: "Pad"
    property string soundName: ""
    property string soundSlot: "1"
    property string hotkey: ""
    property string padColor: ""
    // momentary | latch | toggle
    property string holdMode: "latch"
    // restart | overlap | stop
    property string retrigger: "restart"
    property real volume: 1.0
    property bool confirmRemove: false
    property var original: null

    readonly property bool hasFocus: labelField.activeFocus || soundField.activeFocus || hotkeyField.activeFocus || colorField.activeFocus || slotBox.activeFocus || retriggerBox.activeFocus || volumeSlider.activeFocus

    readonly property var swatches: ["#6aa7ff", "#a78bfa", "#c084fc", "#5eead4", "#46c97a", "#f2c04a", "#ff8a3d", "#e5484d"]

    signal patchApplied(var patch)
    signal removeRequested(string padId)
    signal previewRequested(string padId)
    signal browseRequested(string padId)
    signal closed

    function validHex(text) {
        const t = ("" + text).trim();
        if (t === "")
            return "";
        if (/^#?[0-9a-fA-F]{6}$/.test(t))
            return t.charAt(0) === "#" ? t.toLowerCase() : "#" + t.toLowerCase();
        return "";
    }

    function fmtDb(v) {
        if (v <= 0.0001)
            return "−∞ dB";
        return (20 * Math.log(v) / Math.LN10).toFixed(1) + " dB";
    }

    function loadPad(pad) {
        if (!pad)
            return;
        root.padId = pad.padId !== undefined ? pad.padId : (pad.id || "");
        root.padLabel = pad.label !== undefined ? pad.label : "";
        root.soundName = pad.soundName !== undefined ? pad.soundName : (pad.file || "");
        root.soundSlot = pad.soundSlot !== undefined ? ("" + pad.soundSlot) : "1";
        root.hotkey = pad.hotkey !== undefined ? pad.hotkey : "";
        root.padColor = pad.color !== undefined ? ("" + pad.color) : "";
        root.holdMode = pad.holdMode !== undefined ? pad.holdMode : "latch";
        root.retrigger = pad.retrigger !== undefined ? pad.retrigger : "restart";
        root.volume = pad.volume !== undefined ? pad.volume : 1.0;

        labelField.text = root.padLabel;
        soundField.text = root.soundName;
        hotkeyField.text = root.hotkey;
        const slotNumber = parseInt(root.soundSlot, 10);
        slotBox.currentIndex = isNaN(slotNumber) ? 0 : Math.max(0, Math.min(15, slotNumber - 1));
        retriggerBox.currentIndex = root.retrigger === "overlap" ? 1 : root.retrigger === "stop" ? 2 : 0;
        volumeSlider.value = root.volume;
        colorField.text = root.padColor;
        colorField.hexValid = true;
        confirmRemove = false;
        original = {
            padId: root.padId,
            label: root.padLabel,
            soundName: root.soundName,
            soundSlot: root.soundSlot,
            hotkey: root.hotkey,
            color: root.padColor,
            holdMode: root.holdMode,
            retrigger: root.retrigger,
            volume: root.volume
        };
    }

    function currentPatch() {
        const typed = validHex(colorField.text);
        const color = typed !== "" ? typed : (colorField.text.trim() === "" ? "" : root.padColor);
        return {
            padId: root.padId,
            label: labelField.text.trim() !== "" ? labelField.text.trim() : "Untitled pad",
            soundName: soundField.text.trim(),
            soundSlot: slotBox.currentText,
            hotkey: hotkeyField.text.trim(),
            color: color,
            holdMode: root.holdMode,
            retrigger: root.retrigger,
            volume: Math.round(volumeSlider.value * 100) / 100
        };
    }

    function applyCurrent() {
        const patch = currentPatch();
        root.original = patch;
        root.patchApplied(patch);
    }

    function revertCurrent() {
        if (root.original)
            root.loadPad(root.original);
    }

    color: Theme.panelFill
    radius: Theme.radiusSm
    border.width: 1
    border.color: Theme.accentDim
    implicitHeight: content.height + Theme.space4 * 2
    height: implicitHeight

    palette.window: Theme.surface
    palette.windowText: Theme.text
    palette.base: Theme.panel
    palette.alternateBase: Theme.surface
    palette.text: Theme.text
    palette.button: Theme.surface
    palette.buttonText: Theme.text
    palette.highlight: Theme.accent
    palette.highlightedText: Theme.accentInk

    ColumnLayout {
        id: content
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.margins: Theme.space4
        spacing: Theme.space3
        height: implicitHeight

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                text: "EDIT PAD"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Text {
                Layout.fillWidth: true
                text: root.original && root.original.label ? root.original.label : ""
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "▶"
                compact: true
                onClicked: root.previewRequested(root.padId)
                ToolTip.visible: hovered
                ToolTip.text: "Preview this sound"
            }

            FerrousButton {
                Layout.preferredWidth: 24
                text: "✖"
                compact: true
                onClicked: root.closed()
                ToolTip.visible: hovered
                ToolTip.text: "Close editor"
            }
        }

        GridLayout {
            Layout.fillWidth: true
            columns: 2
            columnSpacing: 10
            rowSpacing: 6

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                Text {
                    text: "Label"
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.letterSpacing: 0.3
                }
                TextField {
                    id: labelField
                    Layout.fillWidth: true
                    implicitHeight: 24
                    color: Theme.text
                    placeholderText: "Pad label"
                    placeholderTextColor: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    selectByMouse: true
                    leftPadding: 7
                    rightPadding: 7
                    onAccepted: root.applyCurrent()
                    background: Rectangle {
                        color: Theme.panel
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: labelField.activeFocus ? Theme.accent : Theme.border
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                Text {
                    text: "Sound name"
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.letterSpacing: 0.3
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2
                    TextField {
                        id: soundField
                        Layout.fillWidth: true
                        implicitHeight: 24
                        color: Theme.text
                        placeholderText: "e.g. applause.ogg"
                        placeholderTextColor: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        selectByMouse: true
                        leftPadding: 7
                        rightPadding: 7
                        onAccepted: root.applyCurrent()
                        background: Rectangle {
                            color: Theme.panel
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: soundField.activeFocus ? Theme.accent : Theme.border
                        }
                    }
                    FerrousButton {
                        Layout.preferredWidth: 54
                        text: "Browse…"
                        compact: true
                        onClicked: root.browseRequested(root.padId)
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                Text {
                    text: "Hotkey"
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.letterSpacing: 0.3
                }
                TextField {
                    id: hotkeyField
                    Layout.fillWidth: true
                    implicitHeight: 24
                    color: Theme.text
                    placeholderText: "Ctrl+Shift+1"
                    placeholderTextColor: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    selectByMouse: true
                    leftPadding: 7
                    rightPadding: 7
                    background: Rectangle {
                        color: Theme.panel
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: hotkeyField.activeFocus ? Theme.accent : Theme.border
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                Text {
                    text: "Sound slot"
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.letterSpacing: 0.3
                }
                ComboBox {
                    id: slotBox
                    Layout.fillWidth: true
                    implicitHeight: 24
                    model: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16"]
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    palette.window: Theme.surface
                    palette.windowText: Theme.text
                    palette.base: Theme.panel
                    palette.text: Theme.text
                    palette.button: Theme.surface
                    palette.buttonText: Theme.text
                    palette.highlight: Theme.accent
                    palette.highlightedText: Theme.accentInk
                    contentItem: Text {
                        leftPadding: 7
                        rightPadding: 18
                        text: slotBox.displayText
                        color: Theme.text
                        font: slotBox.font
                        verticalAlignment: Text.AlignVCenter
                        elide: Text.ElideRight
                    }
                    background: Rectangle {
                        color: Theme.panel
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: slotBox.activeFocus ? Theme.accent : Theme.border
                    }
                    indicator: Text {
                        x: slotBox.width - width - 6
                        y: (slotBox.height - height) / 2
                        text: "▾"
                        color: Theme.muted
                        font.pixelSize: Theme.fontMeta
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                Text {
                    text: "Hold mode"
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.letterSpacing: 0.3
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    FerrousButton {
                        Layout.fillWidth: true
                        text: "Momentary"
                        compact: true
                        selected: root.holdMode === "momentary"
                        onClicked: root.holdMode = "momentary"
                        ToolTip.visible: hovered
                        ToolTip.text: "Plays only while the pad is held"
                    }
                    FerrousButton {
                        Layout.fillWidth: true
                        text: "Latch"
                        compact: true
                        selected: root.holdMode === "latch"
                        onClicked: root.holdMode = "latch"
                        ToolTip.visible: hovered
                        ToolTip.text: "One-shot: press triggers, release is ignored"
                    }
                    FerrousButton {
                        Layout.fillWidth: true
                        text: "Toggle"
                        compact: true
                        selected: root.holdMode === "toggle"
                        onClicked: root.holdMode = "toggle"
                        ToolTip.visible: hovered
                        ToolTip.text: "Loop: press starts, press again stops"
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                Text {
                    text: "Pressed again"
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.letterSpacing: 0.3
                }
                ComboBox {
                    id: retriggerBox
                    Layout.fillWidth: true
                    implicitHeight: 24
                    enabled: root.holdMode !== "momentary"
                    model: ["Restarts it", "Plays another copy", "Stops it"]
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    palette.window: Theme.surface
                    palette.windowText: Theme.text
                    palette.base: Theme.panel
                    palette.text: Theme.text
                    palette.button: Theme.surface
                    palette.buttonText: Theme.text
                    palette.highlight: Theme.accent
                    palette.highlightedText: Theme.accentInk
                    onActivated: root.retrigger = index === 1 ? "overlap" : index === 2 ? "stop" : "restart"
                    contentItem: Text {
                        leftPadding: 7
                        rightPadding: 18
                        text: retriggerBox.displayText
                        color: retriggerBox.enabled ? Theme.text : Theme.faint
                        font: retriggerBox.font
                        verticalAlignment: Text.AlignVCenter
                        elide: Text.ElideRight
                    }
                    background: Rectangle {
                        color: Theme.panel
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: retriggerBox.activeFocus ? Theme.accent : Theme.border
                    }
                    indicator: Text {
                        x: retriggerBox.width - width - 6
                        y: (retriggerBox.height - height) / 2
                        text: "▾"
                        color: Theme.muted
                        font.pixelSize: Theme.fontMeta
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3
            Text {
                Layout.preferredWidth: 44
                text: "Volume"
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }
            Slider {
                id: volumeSlider
                Layout.fillWidth: true
                from: 0
                to: 2
                stepSize: 0.01
                value: 1
                palette.highlight: Theme.accent
                background: Rectangle {
                    x: 0
                    y: (parent.height - height) / 2
                    width: parent.width
                    height: 3
                    radius: 1.5
                    color: Theme.surface
                    Rectangle {
                        width: parent.width * volumeSlider.visualPosition
                        height: parent.height
                        radius: parent.radius
                        color: Theme.accent
                    }
                }
                handle: Rectangle {
                    x: volumeSlider.leftPadding + volumeSlider.visualPosition * (volumeSlider.availableWidth - width)
                    y: (volumeSlider.height - height) / 2
                    width: 12
                    height: 12
                    radius: 6
                    color: Theme.text
                    border.width: 1
                    border.color: Theme.accent
                }
            }
            Text {
                Layout.preferredWidth: 54
                horizontalAlignment: Text.AlignRight
                text: root.fmtDb(volumeSlider.value)
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2
            Text {
                Layout.preferredWidth: 44
                text: "Colour"
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }

            Flow {
                Layout.fillWidth: true
                Layout.preferredHeight: 18
                spacing: Theme.space2

                Repeater {
                    model: root.swatches

                    Rectangle {
                        width: 18
                        height: 18
                        radius: 4
                        color: modelData
                        border.width: root.validHex(colorField.text) === modelData ? 2 : 1
                        border.color: root.validHex(colorField.text) === modelData ? Theme.text : Qt.rgba(0, 0, 0, 0.45)

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                colorField.text = modelData;
                                root.padColor = modelData;
                            }
                        }
                    }
                }
            }

            TextField {
                id: colorField
                Layout.preferredWidth: 78
                implicitHeight: 24
                text: root.padColor
                placeholderText: "#rrggbb"
                color: Theme.text
                placeholderTextColor: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
                selectByMouse: true
                leftPadding: 6
                rightPadding: 6
                property bool hexValid: true
                onTextChanged: {
                    if (text.trim() === "") {
                        hexValid = true;
                        return;
                    }
                    hexValid = validHex(text) !== "";
                    if (hexValid)
                        root.padColor = validHex(text);
                }
                background: Rectangle {
                    color: Theme.panel
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: colorField.activeFocus ? (colorField.hexValid ? Theme.accent : Theme.rec) : (colorField.hexValid ? Theme.border : Theme.rec)
                }
            }

            FerrousButton {
                Layout.preferredWidth: 52
                text: "Default"
                compact: true
                onClicked: {
                    colorField.text = "";
                    root.padColor = "";
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 2
            spacing: Theme.space2

            FerrousButton {
                Layout.preferredWidth: root.confirmRemove ? 104 : 62
                text: root.confirmRemove ? "Confirm remove" : "Remove"
                compact: true
                danger: root.confirmRemove
                onClicked: {
                    if (root.confirmRemove) {
                        root.removeRequested(root.padId);
                        root.confirmRemove = false;
                    } else {
                        root.confirmRemove = true;
                    }
                }
            }

            Item {
                Layout.fillWidth: true
            }

            FerrousButton {
                text: "Revert"
                compact: true
                onClicked: root.revertCurrent()
            }

            FerrousButton {
                text: "Apply"
                compact: true
                accent: true
                onClicked: root.applyCurrent()
            }
        }
    }

    Keys.onEscapePressed: {
        if (root.confirmRemove)
            root.confirmRemove = false;
        else
            root.closed();
    }
}
