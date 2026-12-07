import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import FerrousShell

// Standalone Soundboard preview / verification harness.
//
// Run from ui-qt:
//   qml -I build/verify/soundboard/FerrousShell SoundboardPreview.qml
//
// Automated evidence (screenshots written by grabToImage, then quit):
//   qml -I build/verify/soundboard/FerrousShell SoundboardPreview.qml \
//       -- --verify --verify-dir ui-qt/build/verify/soundboard
//
// The window is deliberately 900x600: a real Soundboard float is 640 px wide,
// and the extra height leaves the inline PadEditor fully visible.
//
// This harness runs under plain `qml.exe`, so there is no SoundboardStore and no
// audio engine: the pads exercise the component's own state machine through the
// same padTriggered/padReleased/previewPad path the shipping shell binds to the
// engine. The editor's Test button therefore takes the real component path (the
// panel calls the store's previewPad when one exists); here the side panel says
// "component preview" instead of pretending a clip decoded. In a real run the
// store owns the clip's lifetime and the 4 Hz playing list drives the lamps.
//
// The verify run seeds all three pad states at once (green playing, amber
// held, grey idle) so 01-grid.png is the three-state evidence, not just an idle
// grid; the interactive demo leaves the board in the green state plus the open
// editor. Each state change gets its own tick before the capture: grabToImage
// renders after the tick returns, so a capture in the same tick as a change
// would photograph the previous frame.
ApplicationWindow {
    id: root

    width: 900
    height: 600
    minimumWidth: 760
    minimumHeight: 540
    visible: true
    title: "Ferrous Studio — Soundboard Preview"
    color: Theme.bg

    property bool verifying: false
    property string verifyDir: ""
    property int verifyStep: 0
    property string lastEvent: "Ready"
    property var verifyResults: ({})
    property bool editorWasOpen: false
    property bool stopAllClean: true

    function defaultVerifyDir() {
        let p = decodeURIComponent(Qt.resolvedUrl(".").toString());
        if (p.indexOf("file:///") === 0)
            p = p.substring(8);
        return p + "build/verify/soundboard";
    }

    function argAfter(name) {
        const args = Qt.application.arguments;
        const i = args.indexOf(name);
        return (i >= 0 && i + 1 < args.length) ? args[i + 1] : "";
    }

    // Interactive demo: Air Horn sounding (green) and the Applause editor open.
    // The amber state needs a real gate, so the verify run presses one at step 0
    // instead of leaving a pad stuck "held" in the interactive preview.
    function initDemo() {
        board.setPadPlaying("pad-1", true);
        board.openEditor("pad-2");
        root.lastEvent = "Demo: Air Horn playing, Applause editor open";
    }

    function capture(name) {
        const path = root.verifyDir + "/" + name;
        screen.grabToImage(function (result) {
            const ok = result.saveToFile(path);
            console.log("[soundboard-verify] capture", name, ok ? "ok" : "FAILED", path);
        });
    }

    function runVerification(dir) {
        root.verifyDir = (dir !== "" ? dir : root.defaultVerifyDir()).replace(/\/+$/, "");
        root.verifying = true;
        root.verifyStep = 0;
        root.lastEvent = "Verifying → " + root.verifyDir;
        board.stopAll();
        board.releasePad("pad-7");
        board.closeEditor();
        board.editMode = false;
        verifyTimer.start();
    }

    // One step to change state, the next to capture it: grabToImage renders after
    // the tick returns, so mutating again in the same step (and an animated
    // border) would photograph the wrong frame.
    function verifyTick() {
        switch (root.verifyStep) {
        case 0:
            // Three states in one frame: Air Horn sounding (green, through the
            // documented setPadPlaying path), Victory gated down (amber), the
            // rest idle (grey).
            board.setPadPlaying("pad-1", true);
            board.pressPad("pad-7");
            root.verifyStep = 1;
            break;
        case 1:
            root.capture("01-grid.png");
            root.verifyStep = 2;
            break;
        case 2:
            board.setPadPlaying("pad-1", false);
            board.releasePad("pad-7");
            board.pressPad("pad-1");
            root.verifyStep = 3;
            break;
        case 3:
            root.capture("02-pressed-pad.png");
            root.verifyStep = 4;
            break;
        case 4:
            board.releasePad("pad-1");
            board.openEditor("pad-2");
            root.verifyStep = 5;
            break;
        case 5:
            root.capture("03-editor-open.png");
            root.verifyStep = 6;
            break;
        case 6:
            board.applyPatch({
                padId: "pad-2",
                label: "Applause (Big)",
                soundName: "applause-big.ogg",
                soundSlot: "2",
                hotkey: "Ctrl+2",
                color: "#e5484d",
                holdMode: "toggle",
                retrigger: "stop",
                volume: 1.25
            });
            root.editorWasOpen = board.editorOpen;
            root.verifyStep = 7;
            break;
        case 7:
            root.capture("04-editor-applied.png");
            root.verifyStep = 8;
            break;
        case 8:
            board.stopAll();
            root.stopAllClean = board.playingCount === 0;
            root.verifyStep = 9;
            break;
        case 9:
            root.capture("05-stopped.png");
            root.verifyStep = 10;
            break;
        case 10:
            verifyTimer.stop();
            root.finishVerification();
            break;
        }
    }

    function finishVerification() {
        board.closeEditor();

        board.pressPad("pad-1");
        const momentaryDown = board.padById("pad-1").playing === true;
        board.releasePad("pad-1");
        const momentaryUp = board.padById("pad-1").playing === false;

        board.pressPad("pad-4");
        const latchDown = board.padById("pad-4").playing === true;
        board.releasePad("pad-4");
        const latchHeld = board.padById("pad-4").playing === true;
        board.stopPad("pad-4");

        board.pressPad("pad-3");
        const toggleDown = board.padById("pad-3").playing === true;
        board.releasePad("pad-3");
        const toggleHeld = board.padById("pad-3").playing === true;
        board.pressPad("pad-3");
        const toggleStopped = board.padById("pad-3").playing === false;
        board.releasePad("pad-3");
        board.stopAll();

        const edited = board.padById("pad-2");
        root.verifyResults = {
            padsRender: board.padCount === 8,
            gridColumns: board.effectiveColumns === 4,
            editorWasOpen: root.editorWasOpen === true,
            editedLabel: edited.label === "Applause (Big)",
            editedColor: edited.color === "#e5484d",
            editedHoldMode: edited.holdMode === "toggle",
            editedRetrigger: edited.retrigger === "stop",
            stopAll: root.stopAllClean === true && board.playingCount === 0,
            momentaryPress: momentaryDown,
            momentaryRelease: momentaryUp,
            latchPress: latchDown,
            latchReleaseKeepsPlaying: latchHeld,
            togglePress: toggleDown,
            toggleReleaseKeepsPlaying: toggleHeld,
            toggleSecondPressStops: toggleStopped
        };

        let passed = true;
        for (const key in root.verifyResults) {
            if (!root.verifyResults[key]) {
                passed = false;
                console.log("[soundboard-verify] FAIL", key);
            }
        }
        console.log("[soundboard-verify] RESULTS " + (passed ? "PASS" : "FAIL") + " " + JSON.stringify(root.verifyResults));
        console.log("[soundboard-verify] screenshots in " + Qt.resolvedUrl(root.verifyDir).toString());
        root.lastEvent = passed ? "Verification PASS" : "Verification FAIL";
        exitTimer.start();
    }

    Item {
        id: screen
        anchors.fill: parent

        Rectangle {
            anchors.fill: parent
            color: Theme.bg
        }
        GlassBackdrop {
            anchors.fill: parent
        }

        ColumnLayout {
            id: mainLayout
            anchors.fill: parent
            anchors.margins: Theme.space5
            spacing: Theme.space3

            RowLayout {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.controlSm
                spacing: Theme.space3

                Rectangle {
                    implicitWidth: 6
                    implicitHeight: 6
                    radius: 3
                    color: Theme.accent
                    Layout.alignment: Qt.AlignVCenter
                }

                Text {
                    text: "FERROUS STUDIO"
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    font.weight: Font.DemiBold
                    font.letterSpacing: 0.6
                }

                Text {
                    text: "SOUNDBOARD COMPONENT PREVIEW"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 1.0
                }

                Item {
                    Layout.fillWidth: true
                }

                Text {
                    text: "THEME"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 0.8
                }

                FerrousButton {
                    text: "Graphite"
                    compact: true
                    selected: Theme.style === Theme.Style.Graphite
                    onClicked: Theme.style = Theme.Style.Graphite
                }
                FerrousButton {
                    text: "Glass"
                    compact: true
                    selected: Theme.style === Theme.Style.Glass
                    onClicked: Theme.style = Theme.Style.Glass
                }
                FerrousButton {
                    text: "Broadcast"
                    compact: true
                    selected: Theme.style === Theme.Style.Broadcast
                    onClicked: Theme.style = Theme.Style.Broadcast
                }
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: Theme.space3

                ColumnLayout {
                    Layout.fillHeight: true
                    Layout.fillWidth: true
                    Layout.preferredWidth: 640
                    Layout.minimumWidth: 340
                    spacing: Theme.space2

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Text {
                            text: "SOUNDBOARD DOCK · 640 FLOAT WIDTH (DEFAULT FLOAT 640×380)"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.8
                            elide: Text.ElideRight
                            Layout.fillWidth: true
                        }

                        Text {
                            text: root.verifying ? "AUTOMATED VERIFY" : "INTERACTIVE"
                            color: root.verifying ? Theme.warn : Theme.ok
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    SoundboardPanel {
                        id: board
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        Layout.preferredWidth: 640
                        columns: 4
                        rows: 4
                        seedDemoPads: true
                        // No SoundboardStore exists in this harness: explicitly keep the
                        // component-preview state machine that the verify run drives.
                        playbackAvailable: true

                        onStopAllRequested: {
                            root.lastEvent = "stopAllRequested()";
                        }
                        onPadPatched: function (patch) {
                            root.lastEvent = "patched " + (patch.label !== undefined ? patch.label : patch.padId);
                        }
                    }
                }

                Rectangle {
                    Layout.preferredWidth: 208
                    Layout.fillHeight: true
                    radius: Theme.radius
                    color: Theme.panelFill
                    border.width: Theme.borderWidth
                    border.color: Theme.lineSoft

                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: Theme.space4
                        spacing: Theme.space3

                        Text {
                            text: "PAD STATES"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.bold: true
                            font.letterSpacing: 1.1
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Rectangle {
                                implicitWidth: 6
                                implicitHeight: 6
                                radius: 3
                                color: Theme.ok
                                Layout.alignment: Qt.AlignVCenter
                            }
                            Text {
                                Layout.fillWidth: true
                                text: "playing — ring, lit waveform, activity line"
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Rectangle {
                                implicitWidth: 6
                                implicitHeight: 6
                                radius: 3
                                color: Theme.warn
                                Layout.alignment: Qt.AlignVCenter
                            }
                            Text {
                                Layout.fillWidth: true
                                text: "held — amber ring while a momentary pad is down"
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Rectangle {
                                implicitWidth: 6
                                implicitHeight: 6
                                radius: 3
                                color: Theme.faint
                                opacity: 0.6
                                Layout.alignment: Qt.AlignVCenter
                            }
                            Text {
                                Layout.fillWidth: true
                                text: "idle — hairline ring, faint waveform"
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                            }
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredHeight: 1
                            color: Theme.lineSoft
                        }

                        Text {
                            text: "DEMO CONTROLS"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.bold: true
                            font.letterSpacing: 1.1
                        }

                        Text {
                            Layout.fillWidth: true
                            text: "Exercise the same public pad API the audio bridge will call."
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            wrapMode: Text.WordWrap
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: "Press momentary pad"
                            compact: true
                            onClicked: {
                                board.pressPad("pad-7");
                                root.lastEvent = "Victory held (momentary)";
                                demoRelease.restart();
                            }
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: "Toggle loop pad"
                            compact: true
                            onClicked: {
                                board.pressPad("pad-3");
                                board.releasePad("pad-3");
                                root.lastEvent = "Rimshot toggled";
                            }
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: "Open editor"
                            compact: true
                            onClicked: {
                                board.openEditor("pad-2");
                                root.lastEvent = "Editor opened for Applause";
                            }
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: "Apply sample edit"
                            compact: true
                            onClicked: {
                                board.applyPatch({
                                    padId: "pad-2",
                                    label: "Applause (Big)",
                                    color: "#e5484d"
                                });
                                root.lastEvent = "Label + colour patched";
                            }
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: "Stop all"
                            compact: true
                            enabled: board.playingCount > 0
                            onClicked: {
                                board.stopAll();
                                root.lastEvent = "All sounds stopped";
                            }
                        }

                        FerrousButton {
                            Layout.fillWidth: true
                            text: "Reset demo"
                            compact: true
                            onClicked: {
                                board.loadDemoPads();
                                board.closeEditor();
                                board.openEditor("pad-2");
                                root.lastEvent = "Demo pads restored";
                            }
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredHeight: 1
                            color: Theme.lineSoft
                        }

                        Text {
                            text: "STATE"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.bold: true
                            font.letterSpacing: 0.9
                        }

                        Text {
                            Layout.fillWidth: true
                            text: "pads      " + board.padCount
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                        Text {
                            Layout.fillWidth: true
                            text: "playing   " + board.playingCount
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                        Text {
                            Layout.fillWidth: true
                            text: "editor    " + (board.editorOpen ? board.selectedPadId : "closed")
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                        Text {
                            Layout.fillWidth: true
                            text: "mode      " + (board.editMode ? "edit" : "play")
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredHeight: 1
                            color: Theme.lineSoft
                        }

                        Text {
                            text: "HOLD MODES"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.bold: true
                            font.letterSpacing: 0.9
                        }
                        Text {
                            Layout.fillWidth: true
                            text: "Momentary — plays while held\nLatch — one-shot, release ignored\nToggle — loop on/off"
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            lineHeight: 1.2
                            wrapMode: Text.WordWrap
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredHeight: 1
                            color: Theme.lineSoft
                        }

                        Text {
                            text: "PLAYBACK"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.bold: true
                            font.letterSpacing: 0.9
                        }

                        // The panel is fed by soundboardStore.playingIds in the shipping
                        // shell; this harness has neither the store nor an engine, so the
                        // line says so instead of inventing a level or a decode result.
                        Text {
                            Layout.fillWidth: true
                            text: board.playbackAvailable
                                  ? "component preview — no engine\nTest plays through the panel path"
                                  : board.playbackStatus
                            color: board.playbackAvailable ? Theme.muted : Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            lineHeight: 1.2
                            wrapMode: Text.WordWrap
                        }

                        Item {
                            Layout.fillHeight: true
                        }

                        Text {
                            Layout.fillWidth: true
                            text: root.lastEvent
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                            maximumLineCount: 2
                            elide: Text.ElideRight
                        }
                    }
                }
            }
        }
    }

    Timer {
        id: demoRelease
        interval: 750
        repeat: false
        onTriggered: board.releasePad("pad-7")
    }

    Timer {
        id: verifyTimer
        interval: 500
        repeat: true
        onTriggered: root.verifyTick()
    }

    Timer {
        id: exitTimer
        interval: 350
        repeat: false
        onTriggered: Qt.quit()
    }

    Component.onCompleted: {
        const args = Qt.application.arguments;
        const wantsVerify = args.indexOf("--verify") >= 0 || args.indexOf("--verify-dir") >= 0;
        if (wantsVerify) {
            const dir = root.argAfter("--verify-dir");
            Qt.callLater(function () {
                root.runVerification(dir);
            });
        } else {
            Qt.callLater(root.initDemo);
        }
    }
}
