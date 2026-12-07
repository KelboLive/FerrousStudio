import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import FerrousShell

// Inline Soundboard pad editor (docs/mockups/ui-editing-docks.html, the "Edit
// pad" popover).
//
// Layout follows the mockup: a header with the pad being edited, a clip strip
// that shows the sound it is about to trigger, the fields, the two three-word
// gestures ("Hold" and "when pressed again"), volume with its dB readout, the
// colour swatches with the chosen one ringed, and a footer that separates the
// destructive action from Save.
//
// It stays an inline Rectangle rather than a QML Popup: the panel hosts it under
// the grid, the --verify migration cases audit it as a child of the panel
// (Main.qml case 358-359 find the "Pad label" field and the 0..2 volume slider
// through `verifyAudit.find(soundboardPanel, …)`), and a Popup's content is not
// in the panel's `data`, so a real popover would hide both controls from the
// audit. The mockup's own note says "a popover beside the grid, not a modal";
// this is that block, one row lower.
//
// It only edits local fields and emits a patch object; the panel decides how to
// store it (soundboardStore.persist). The same item works inline under the grid
// (the default) or inside a Dialog/Popup.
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

    readonly property bool hasFocus: labelField.activeFocus || soundField.activeFocus || hotkeyField.activeFocus || colorField.activeFocus || slotBox.activeFocus || volumeSlider.activeFocus || root.segmentHasFocus(holdSeg) || root.segmentHasFocus(retriggerSeg)

    // Pad identity colours: the kit's six (green, accent blue, live red, warn
    // amber, cyan, violet). Six keeps one unwrapped row at a 300 px editor; the
    // hex field still takes any other colour.
    readonly property var swatches: ["#46c97a", "#6aa7ff", "#e5484d", "#f2c04a", "#5eead4", "#a78bfa"]

    readonly property int holdIndex: root.holdMode === "momentary" ? 0 : (root.holdMode === "toggle" ? 2 : 1)
    readonly property int retriggerIndex: root.retrigger === "overlap" ? 1 : (root.retrigger === "stop" ? 2 : 0)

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

    // One segmented control can hold keyboard focus on any of its buttons.
    function segmentHasFocus(seg) {
        if (!seg)
            return false;
        for (let i = 0; i < seg.model.length; ++i) {
            const button = seg.buttonAt(i);
            if (button && button.visualFocus)
                return true;
        }
        return false;
    }

    // Placeholder clip shape, same generator as SoundboardPad: the model has no
    // samples and no duration, so this is a documented placeholder (see the
    // caption under the strip), not a waveform read from the file.
    function clipFactor(i, count) {
        const s = "" + root.soundName;
        let h = 2166136261;
        for (let c = 0; c < s.length; ++c) {
            h ^= s.charCodeAt(c);
            h = (h * 16777619) >>> 0;
        }
        let x = (h + i * 2654435761) >>> 0;
        x = (x * 1664525 + 1013904223) >>> 0;
        x = (x * 1664525 + 1013904223) >>> 0;
        const noise = (x % 1000) / 1000;
        const envelope = Math.sin(((i + 0.5) / Math.max(1, count)) * Math.PI);
        return 0.10 + noise * 0.62 + envelope * 0.28;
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

    // 9 px tracked mono eyebrow, the kit's field label (mockup `.fld .l`).
    component FieldLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1.0
    }

    color: Theme.surface
    radius: Theme.radiusSm
    border.width: Theme.borderWidth
    border.color: Theme.lineSoft
    implicitHeight: content.implicitHeight + Theme.space4 * 2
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

        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.controlSm
            spacing: Theme.space2

            Text {
                text: qsTr("Edit pad")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
            }

            Text {
                Layout.fillWidth: true
                text: root.padLabel
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }

            FerrousButton {
                iconOnly: true
                iconName: "play"
                onClicked: root.previewRequested(root.padId)
                Accessible.name: qsTr("Test this sound")
                FerrousToolTip {
                    text: qsTr("Play the sound without saving")
                    shown: parent.hovered
                }
            }

            FerrousButton {
                iconOnly: true
                iconName: "close"
                onClicked: root.closed()
                Accessible.name: qsTr("Close the pad editor")
                FerrousToolTip {
                    text: qsTr("Close the editor")
                    shown: parent.hovered
                }
            }
        }

        // Clip strip. Shape only: no trim handles and no timecodes, because the
        // pad model has neither a duration nor an offset to draw.
        Rectangle {
            id: clipBox
            Layout.fillWidth: true
            Layout.preferredHeight: 40
            radius: Theme.radiusXs
            color: Theme.panel
            border.width: Theme.borderWidth
            border.color: Theme.lineSoft

            readonly property int bars: Math.max(12, Math.min(64, Math.floor(width / 4)))

            Row {
                id: clipRow
                anchors.centerIn: parent
                width: parent.width - Theme.space4
                height: parent.height - Theme.space3 * 2
                spacing: 1
                clip: true

                readonly property real barWidth: Math.max(1, (width - (clipBox.bars - 1)) / clipBox.bars)

                Repeater {
                    model: clipBox.bars

                    Item {
                        required property int index
                        width: clipRow.barWidth
                        height: clipRow.height

                        Rectangle {
                            width: parent.width
                            height: Math.max(2, Math.round(parent.height * root.clipFactor(index, clipBox.bars)))
                            y: Math.round((parent.height - height) / 2)
                            radius: 2
                            color: Qt.rgba(Theme.faint.r, Theme.faint.g, Theme.faint.b, 0.55)
                        }
                    }
                }
            }

            FerrousToolTip {
                text: qsTr("Placeholder shape: the pad stores a sound name, not samples or a duration.")
                shown: clipHover.hovered
                hoverDelay: 500
            }

            HoverHandler {
                id: clipHover
            }
        }

        Text {
            Layout.fillWidth: true
            text: qsTr("The waveform is a placeholder — the sound has not been analysed.")
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
        }

        GridLayout {
            Layout.fillWidth: true
            columns: root.width >= 380 ? 2 : 1
            columnSpacing: Theme.space3
            rowSpacing: Theme.space3

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1

                FieldLabel {
                    text: qsTr("LABEL")
                }

                FerrousField {
                    id: labelField
                    Layout.fillWidth: true
                    fill: Theme.mockWell
                    compact: true
                    placeholderText: "Pad label"
                    onAccepted: root.applyCurrent()
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1

                FieldLabel {
                    text: qsTr("SOUND")
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    FerrousField {
                        id: soundField
                        Layout.fillWidth: true
                        fill: Theme.mockWell
                        compact: true
                        placeholderText: "e.g. applause.ogg"
                        onAccepted: root.applyCurrent()
                    }

                    FerrousButton {
                        text: qsTr("Browse…")
                        compact: true
                        onClicked: root.browseRequested(root.padId)
                        FerrousToolTip {
                            text: qsTr("Choose the sound file")
                            shown: parent.hovered
                        }
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1

                FieldLabel {
                    text: qsTr("HOTKEY")
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    FerrousField {
                        id: hotkeyField
                        Layout.fillWidth: true
                        fill: Theme.mockWell
                        compact: true
                        placeholderText: "Ctrl+Shift+1"
                    }

                    FerrousButton {
                        iconOnly: true
                        iconName: "close"           // clear the field
                        enabled: hotkeyField.text !== ""
                        onClicked: hotkeyField.text = ""
                        Accessible.name: qsTr("Clear the hotkey")
                        FerrousToolTip {
                            text: qsTr("Clear this pad's hotkey")
                            shown: parent.hovered
                        }
                    }
                }
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1

                FieldLabel {
                    text: qsTr("SLOT")
                }

                FerrousCombo {
                    id: slotBox
                    Layout.fillWidth: true
                    fill: Theme.mockWell
                    compact: true
                    model: ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16"]
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space1

            FieldLabel {
                text: qsTr("HOLD")
            }

            FerrousSegmented {
                id: holdSeg
                model: [
                    { label: qsTr("Momentary") },
                    { label: qsTr("Latch") },
                    { label: qsTr("Toggle") }
                ]
                currentIndex: root.holdIndex
                onActivated: function (index) {
                    root.holdMode = index === 0 ? "momentary" : (index === 2 ? "toggle" : "latch");
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space1

            FieldLabel {
                text: qsTr("WHEN PRESSED AGAIN")
            }

            FerrousSegmented {
                id: retriggerSeg
                enabled: root.holdMode !== "momentary"
                model: [
                    { label: qsTr("Restart") },
                    { label: qsTr("Overlay") },
                    { label: qsTr("Stop") }
                ]
                currentIndex: root.retriggerIndex
                onActivated: function (index) {
                    root.retrigger = index === 1 ? "overlap" : (index === 2 ? "stop" : "restart");
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space1

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                FieldLabel {
                    Layout.alignment: Qt.AlignBottom
                    text: qsTr("VOLUME")
                }

                FerrousSlider {
                    id: volumeSlider
                    Layout.fillWidth: true
                    from: 0
                    to: 2
                    stepSize: 0.01
                    value: 1
                }

                Text {
                    Layout.preferredWidth: 48
                    horizontalAlignment: Text.AlignRight
                    text: root.fmtDb(volumeSlider.value)
                    color: Theme.text
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space1

            FieldLabel {
                text: qsTr("COLOUR")
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Row {
                    spacing: Theme.space1

                    Repeater {
                        model: root.swatches

                        Rectangle {
                            required property var modelData
                            readonly property bool chosen: root.validHex(colorField.text) === modelData
                            width: 18
                            height: 18
                            radius: Theme.radiusXs
                            color: modelData
                            border.width: chosen ? Theme.focusWidth : Theme.borderWidth
                            border.color: chosen ? Theme.accent : Qt.rgba(0, 0, 0, 0.45)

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
                    Layout.preferredWidth: 76
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMono
                    fill: Theme.mockWell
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
                    text: qsTr("Default")
                    compact: true
                    onClicked: {
                        colorField.text = "";
                        root.padColor = "";
                    }
                    FerrousToolTip {
                        text: qsTr("Use the theme's pad colour")
                        shown: parent.hovered
                    }
                }

                Item {
                    Layout.fillWidth: true
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: Theme.space1
            spacing: Theme.space2

            FerrousButton {
                Layout.preferredWidth: root.confirmRemove ? 108 : 76
                text: root.confirmRemove ? qsTr("Confirm clear") : qsTr("Clear pad")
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
                FerrousToolTip {
                    text: root.confirmRemove ? qsTr("Click again to remove the pad")
                                                        : qsTr("Remove this pad from the board")
                    shown: parent.hovered
                }
            }

            Item {
                Layout.fillWidth: true
            }

            FerrousButton {
                text: qsTr("Revert")
                compact: true
                onClicked: root.revertCurrent()
            }

            FerrousButton {
                text: qsTr("Save")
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
