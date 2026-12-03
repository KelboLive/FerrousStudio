import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Ferrous Studio Qt shell — connected vertical slice.
//
// Layout: 54 px toolbar / 240 px Scenes / split Preview + Controls / 178 px
// mixer / 26 px status bar. The Preview dock hosts the production shared-texture
// QSG preview (TextureItem) by default; the native child-HWND preview
// (PreviewController) is a diagnostic fallback.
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
    // false = shared texture + QSG item (default); true = child-HWND fallback.
    property bool nativeFallback: false

    onNativeFallbackChanged: {
        sharedPreview.enabled = !nativeFallback
        previewBridge.enabled = nativeFallback
    }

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
            if (verifyMode || benchMode)
                console.log("[qml] compositor fps", root.measuredFps)
        }
    }

    // No-capture cadence run: log for 8 s, then exit. `--bench` (see main.cpp).
    Timer {
        interval: 8000
        repeat: false
        running: benchMode
        onTriggered: Qt.quit()
    }

    Component.onCompleted: {
        // Attach the optional native fallback once the QML tree (and
        // previewArea) exists. It starts disabled: the shared texture is the
        // default path.
        previewBridge.enabled = root.nativeFallback
        previewBridge.attach(root, previewPanel.previewItem)
        sharedPreview.enabled = !root.nativeFallback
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
            nativeFallback: root.nativeFallback
            onNativeFallbackToggled: function (value) {
                root.nativeFallback = value
            }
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
                    nativeFallback: root.nativeFallback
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
            nativeFallback: root.nativeFallback
        }
    }

    // Automated evidence run: wait for the engine and the first shared-texture
    // frame, then capture the default QSG path, overlays over the texture, the
    // palettes, resize/SplitView tracking, the native fallback, and the loaded
    // engine with PrintWindow. Invoked with --verify [--verify-dir <path>].
    Timer {
        id: verifyTimer
        interval: 1200
        repeat: true
        running: verifyMode
        onTriggered: {
            switch (root.verifyStep) {
            case 0:
            case 1:
                break
            case 2:
                previewBridge.capture("01-default-texture")
                break
            case 3:
                previewPanel.openOverlayPopup()
                break
            case 4:
                previewBridge.capture("02-popup-over-texture")
                previewPanel.closeOverlayPopup()
                break
            case 5:
                previewPanel.openOverlayCombo()
                break
            case 6:
                previewBridge.capture("03-combobox-over-texture")
                previewPanel.closeOverlayCombo()
                break
            case 7:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 8:
                previewBridge.capture("04-studio-glass-texture")
                break
            case 9:
                Theme.style = Theme.Style.Broadcast
                break
            case 10:
                previewBridge.capture("05-broadcast-texture")
                break
            case 11:
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                // Window resize: TextureItem re-sizes the shared texture.
                root.width = 1280
                root.height = 760
                break
            case 12:
                previewBridge.capture("06-window-resize")
                break
            case 13:
                // Splitter resize: widen the Controls dock, shrinking Preview.
                controlsPanel.SplitView.preferredWidth = 420
                break
            case 14:
                previewBridge.capture("07-splitter")
                break
            case 15:
                controlsPanel.SplitView.preferredWidth = 330
                root.width = 1440
                root.height = 860
                break
            case 16:
                previewBridge.capture("08-texture-restored")
                break
            case 17:
                // Diagnostic fallback: native child HWND + own swap chain.
                root.nativeFallback = true
                break
            case 18:
                previewBridge.capture("09-native-child-fallback")
                break
            case 19:
                previewBridge.captureChild("10-native-child-only")
                break
            case 20:
                root.nativeFallback = false
                break
            case 21:
                previewBridge.capture("11-engine-loaded")
                break
            case 22:
                verifyTimer.stop()
                Qt.quit()
                break
            }
            root.verifyStep += 1
        }
    }
}
