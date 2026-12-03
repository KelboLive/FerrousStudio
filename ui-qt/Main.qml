import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Ferrous Studio Qt shell — connected vertical slice.
//
// Layout: 54 px toolbar / 240 px Scenes / split Preview + Controls / 178 px
// mixer / 26 px status bar. The Preview dock hosts a native child HWND
// (PreviewController) anchored to `previewArea`.
ApplicationWindow {
    id: root

    width: 1440
    height: 860
    minimumWidth: 1100
    minimumHeight: 700
    visible: true
    title: "Ferrous Studio — Qt Shell"
    color: Theme.bg

    property string sceneName: "Main Scene"
    property int framesThisSecond: 0
    property real measuredFps: 0
    property int verifyStep: 0

    background: Item {
        Rectangle {
            anchors.fill: parent
            color: Theme.bg
        }

        // Static Studio Glass backdrop (bg + three radial blobs). Hidden on the
        // flat shells, where the Rectangle above is the exact palette bg.
        GlassBackdrop {
            anchors.fill: parent
        }
    }

    // 1/2/3 switch the three palettes, matching the theme spike.
    Shortcut {
        sequence: "1"
        context: Qt.ApplicationShortcut
        onActivated: Theme.style = Theme.Style.Graphite
    }
    Shortcut {
        sequence: "2"
        context: Qt.ApplicationShortcut
        onActivated: Theme.style = Theme.Style.Glass
    }
    Shortcut {
        sequence: "3"
        context: Qt.ApplicationShortcut
        onActivated: Theme.style = Theme.Style.Broadcast
    }

    // Real compositor readout for the toolbar chip. The shell is event-driven,
    // so the value falls back to "UI idle" when nothing is repainting.
    Connections {
        target: root
        function onFrameSwapped() { root.framesThisSecond += 1 }
    }

    Timer {
        interval: 1000
        repeat: true
        running: true
        onTriggered: {
            root.measuredFps = root.framesThisSecond;
            root.framesThisSecond = 0;
        }
    }

    Component.onCompleted: {
        // Attach the native preview once the QML tree (and previewArea) exists.
        // The controller stays optional: failures only change preview text.
        previewBridge.attach(root, previewPanel.previewItem)
        if (verifyMode)
            root.requestActivate()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Toolbar {
            Layout.fillWidth: true
            sceneName: root.sceneName
            measuredFps: root.measuredFps
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: 10
            Layout.rightMargin: 10
            Layout.topMargin: 10
            Layout.bottomMargin: 0
            spacing: 10

            ScenesPanel {
                Layout.preferredWidth: 240
                Layout.minimumWidth: 220
                Layout.fillHeight: true

                onSceneActivated: function (name) { root.sceneName = name }
            }

            // SplitView gives the preview a real splitter: PreviewController
            // tracks the resulting item geometry through width/height signals.
            SplitView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                orientation: Qt.Horizontal

                handle: Rectangle {
                    implicitWidth: 6
                    color: SplitHandle.pressed ? Theme.accent
                           : (SplitHandle.hovered ? Theme.hoverBorder : Theme.lineSoft)
                }

                PreviewPanel {
                    id: previewPanel
                    SplitView.fillWidth: true
                    SplitView.minimumWidth: 420
                    sceneName: root.sceneName
                    measuredFps: root.measuredFps
                }

                ControlsPanel {
                    id: controlsPanel
                    SplitView.preferredWidth: 330
                    SplitView.minimumWidth: 300
                    SplitView.maximumWidth: 480
                    sceneName: root.sceneName
                }
            }
        }

        MixerPanel {
            Layout.fillWidth: true
            Layout.preferredHeight: 178
            Layout.leftMargin: 10
            Layout.rightMargin: 10
            Layout.topMargin: 10
            Layout.bottomMargin: 10
        }

        StatusBar {
            Layout.fillWidth: true
        }
    }

    // Automated evidence run: wait for the engine and the first preview
    // present, then capture the three palettes, the gradient and the loaded
    // engine with PrintWindow. Invoked with --verify.
    Timer {
        id: verifyTimer
        interval: 1400
        repeat: true
        running: verifyMode
        onTriggered: {
            switch (root.verifyStep) {
            case 0:
            case 1:
                break
            case 2:
                previewBridge.capture("01-default-graphite")
                break
            case 3:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 4:
                previewBridge.capture("02-studio-glass")
                break
            case 5:
                Theme.style = Theme.Style.Broadcast
                break
            case 6:
                previewBridge.capture("03-broadcast")
                break
            case 7:
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                // Window resize: PreviewController follows the new scene rect.
                root.width = 1280
                root.height = 760
                break
            case 8:
                previewBridge.capture("04-preview-window-resize")
                break
            case 9:
                // Splitter resize: widen the Controls dock, shrinking Preview.
                controlsPanel.SplitView.preferredWidth = 420
                break
            case 10:
                previewBridge.capture("05-preview-splitter")
                break
            case 11:
                controlsPanel.SplitView.preferredWidth = 330
                root.width = 1440
                root.height = 860
                break
            case 12:
                previewBridge.capture("06-preview-gradient")
                break
            case 13:
                previewBridge.captureChild("07-preview-child")
                break
            case 14:
                previewBridge.capture("08-engine-loaded")
                break
            case 15:
                verifyTimer.stop()
                Qt.quit()
                break
            }
            root.verifyStep += 1
        }
    }
}
