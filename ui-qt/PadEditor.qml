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
            columnSpacing: Theme.space4
            rowSpacing: Theme.space3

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
                FerrousField {
                    id: labelField
                    Layout.fillWidth: true
                    fill: Theme.panel
                    compact: true
                    placeholderText: "Pad label"
                    onAccepted: root.applyCurrent()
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
                    FerrousField {
                        id: soundField
                        Layout.fillWidth: true
                        fill: Theme.panel
                        compact: true
                        placeholderText: "e.g. applause.ogg"
                        onAccepted: root.applyCurrent()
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
                FerrousField {
                    id: hotkeyField
                    Layout.fillWidth: true
                    fill: Theme.panel
                    compact: true
                    placeholderText: "Ctrl+Shift+1"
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
                FerrousCombo {
                    id: slotBox
                    Layout.fillWidth: true
                    fill: Theme.panel
                    compact: true
                    // The label above is a sibling Text; the combo itself has to
                    // carry the name (docs/A11Y-GAPS.md §1).
                    Accessible.name: qsTr("Sound slot")
                    model: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16"]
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
                FerrousCombo {
                    id: retriggerBox
                    Layout.fillWidth: true
                    fill: Theme.panel
                    compact: true
                    Accessible.name: qsTr("Pressed again")
                    enabled: root.holdMode !== "momentary"
                    model: ["Restarts it", "Plays another copy", "Stops it"]
                    onActivated: root.retrigger = index === 1 ? "overlap" : index === 2 ? "stop" : "restart"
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
            FerrousSlider {
                id: volumeSlider
                Layout.fillWidth: true
                from: 0
                to: 2
                stepSize: 0.01
                value: 1
                // Same shape as TransformRow.qml:116-120: Qt 6.8's Slider has no
                // value interface for the screen reader, so the value rides in
                // the description ("Volume"), not in the "Volume" Text beside it.
                Accessible.role: Accessible.Slider
                Accessible.name: qsTr("Volume")
                Accessible.description: root.fmtDb(volumeSlider.value)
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

            FerrousField {
                id: colorField
                Layout.preferredWidth: 78
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMono
                fill: Theme.panel
                compact: true
                text: root.padColor
                placeholderText: "#rrggbb"
                property bool hexValid: true
                invalid: !hexValid
                onTextChanged: {
                    if (text.trim() === "") {
                        hexValid = true;
                        return;
                    }
                    hexValid = validHex(text) !== "";
                    if (hexValid)
                        root.padColor = validHex(text);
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
            Layout.topMargin: Theme.space1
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
