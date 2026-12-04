import QtQuick
import QtQuick.Controls
import QtQuick.Effects
import QtQuick.Layouts

// Centre canvas dock. The production path is a shared D3D11 texture imported
// into the Qt Quick scene graph by TextureItem, so normal QML overlays, popups
// and rounded clipping compose over the video. The native child-HWND preview
// remains available as a diagnostic fallback (root.nativeFallback).
Rectangle {
    id: root

    property string sceneName: "Main Scene"
    property real measuredFps: 0
    property bool nativeFallback: false
    property alias previewItem: previewArea

    readonly property bool textureLive: !nativeFallback && sharedPreview.active
    // True only for in-scene Item popups; native Popup.Window menus/dialogs can
    // composite over the native WebView2 child and do not need the guard.
    readonly property bool overlayItemOpen: overlayProof.opened
                                             || (overlayCombo.popup !== null
                                                 && overlayCombo.popup.opened)

    function openOverlayPopup() { overlayProof.open() }
    function closeOverlayPopup() { overlayProof.close() }
    function openOverlayCombo() { overlayCombo.popup.open() }
    function closeOverlayCombo() { overlayCombo.popup.close() }

    // --verify a11y case: the placeholder's computed pixelSize must be an
    // integer (Qt 6.8.3 drops fractional sizes silently).
    function placeholderPixelSize() { return placeholderText.font.pixelSize }
    function placeholderVisible() { return placeholderText.visible }

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    // The native child's rounded clip follows the active palette radius.
    Binding {
        target: previewBridge
        property: "cornerRadius"
        value: Theme.radiusSm
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Text {
                text: "PROGRAM PREVIEW"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Rectangle {
                width: 5
                height: 5
                radius: 3
                color: Theme.live
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                implicitWidth: pathLabel.implicitWidth + 14
                implicitHeight: 18
                radius: Theme.radiusSm
                color: root.nativeFallback || sharedPreview.gpuCpuFallback
                       ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.16)
                       : Theme.accentSoft
                border.width: 1
                border.color: root.nativeFallback || sharedPreview.gpuCpuFallback
                              ? Theme.warn : Theme.accentDim

                Text {
                    id: pathLabel
                    anchors.centerIn: parent
                    // M2 stage 5: after a recovery that fell back to the CPU
                    // compositor, the same notice slot says so (otherwise the
                    // existing path chip is unchanged).
                    text: root.nativeFallback ? "NATIVE CHILD (FALLBACK)"
                          : sharedPreview.gpuCpuFallback ? "CPU COMPOSITOR (FALLBACK)"
                          : (sharedPreview.enginePath ? "ENGINE SHARED TEXTURE"
                                                      : "LOCAL GRADIENT (FALLBACK)")
                    color: root.nativeFallback || sharedPreview.gpuCpuFallback
                           ? Theme.warn
                           : (sharedPreview.enginePath ? Theme.accent : Theme.muted)
                    font.family: Theme.uiFont
                    font.pixelSize: 8
                    font.bold: true
                    font.letterSpacing: 0.8
                }
            }

            Text {
                text: root.sceneName
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 11
            }
        }

        Item {
            id: stage
            Layout.fillWidth: true
            Layout.fillHeight: true

            Rectangle {
                id: previewArea
                objectName: "previewArea"
                anchors.centerIn: parent
                width: Math.max(0, Math.min(parent.width, parent.height * 16 / 9))
                height: width * 9 / 16
                color: "#05070a"
                radius: Theme.radiusSm
                border.width: 1
                border.color: Theme.border
                clip: true

                // Shared-texture layer. The MultiEffect mask gives the same
                // rounded corners as the old SetWindowRgn path, but in QML and
                // with normal scene-graph composition.
                Item {
                    id: textureLayer
                    anchors.fill: parent
                    visible: !root.nativeFallback
                    layer.enabled: visible
                    layer.smooth: true
                    layer.effect: MultiEffect {
                        maskEnabled: true
                        maskSource: textureMask
                    }

                    TextureItem {
                        id: texturePreview
                        anchors.fill: parent
                        // The item tries the engine ring first and falls back to
                        // the local gradient per frame, so the first paint is
                        // never black while the engine starts or resizes.
                        producer: sharedPreview.localProducer
                        engineProducer: sharedPreview.engineProducer
                    }
                }

                Rectangle {
                    id: textureMask
                    anchors.fill: parent
                    radius: previewArea.radius
                    color: "white"
                    visible: false
                    layer.enabled: true
                }

                // Corner ticks read as a canvas without painting a full grid.
                Repeater {
                    model: 4
                    Rectangle {
                        width: 18
                        height: 1
                        color: Theme.faint
                        opacity: 0.45
                        visible: !root.nativeFallback
                        x: index % 2 === 0 ? 12 : previewArea.width - 30
                        y: index < 2 ? 12 : previewArea.height - 13
                    }
                }

                Text {
                    id: placeholderText
                    anchors.centerIn: parent
                    visible: root.nativeFallback ? !previewBridge.active
                                                 : !sharedPreview.active
                    text: root.nativeFallback ? "Native child preview"
                                              : sharedPreview.pathText
                    color: Theme.faint
                    font.family: Theme.uiFont
                    // Qt 6.8.3 silently drops fractional `font.pixelSize`; the
                    // dock width makes this value fractional, so round it (the
                    // a11y lint in CMakeLists.txt guards the class).
                    font.pixelSize: Math.round(Math.max(20, Math.min(38,
                                                                     previewArea.width / 18)))
                    font.bold: true
                    font.letterSpacing: 4
                    opacity: 0.7
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.top: parent.top
                    anchors.margins: 12
                    visible: !root.nativeFallback
                    width: programLabel.implicitWidth + 14
                    height: 20
                    radius: Theme.radiusSm
                    color: Qt.rgba(0, 0, 0, 0.55)
                    border.width: 1
                    border.color: Theme.border

                    Text {
                        id: programLabel
                        anchors.centerIn: parent
                        text: "PROGRAM"
                        color: Theme.live
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                        font.bold: true
                        font.letterSpacing: 1.1
                    }
                }

                // QML controls over the GPU texture. The ComboBox dropdown is
                // an in-scene Popup.Item, and the proof popup is a normal QML
                // Popup, so both paint above the imported texture.
                Row {
                    anchors.top: parent.top
                    anchors.right: parent.right
                    anchors.margins: 12
                    spacing: 6
                    visible: !root.nativeFallback
                    z: 20

                    ComboBox {
                        id: overlayCombo
                        width: 168
                        height: 28
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        // Basic style reads buttonText for the closed value
                        // and dark for the drop-down arrow. Keep the popup
                        // delegates on the default palette (dark on light).
                        palette.buttonText: Theme.text
                        palette.dark: Theme.muted
                        model: [
                            "Overlay: take 01",
                            "Overlay: take 02",
                            "Overlay: take 03"
                        ]

                        Component.onCompleted: {
                            // In-scene dropdown: it must overlap the texture,
                            // not open as a separate top-level window.
                            overlayCombo.popup.popupType = Popup.Item
                            overlayCombo.popup.width = overlayCombo.width
                        }

                        // Low-opacity style so the texture stays visible under
                        // the closed control.
                        background: Rectangle {
                            radius: Theme.radiusSm
                            color: Qt.rgba(0, 0, 0, 0.55)
                            border.width: 1
                            border.color: overlayCombo.hovered ? Theme.accent
                                                               : Theme.border
                        }
                    }

                    FerrousButton {
                        text: "Popup"
                        compact: true
                        implicitHeight: 28
                        onClicked: overlayProof.open()
                    }
                }

                Popup {
                    id: overlayProof
                    parent: previewArea
                    width: Math.min(390, parent.width - 32)
                    height: 172
                    x: Math.max(16, (parent.width - width) / 2)
                    y: Math.max(52, (parent.height - height) / 2)
                    padding: 0
                    modal: false
                    focus: true
                    closePolicy: Popup.NoAutoClose
                    popupType: Popup.Item

                    background: Rectangle {
                        color: "#f2ffd84d"
                        radius: 12
                        border.color: "#ffe066"
                        border.width: 2
                    }

                    contentItem: Column {
                        spacing: 8
                        anchors.fill: parent
                        anchors.margins: 16

                        Text {
                            text: "QML Popup over shared texture"
                            color: "#111111"
                            font.family: Theme.uiFont
                            font.pixelSize: 17
                            font.bold: true
                        }
                        Text {
                            width: parent.width
                            text: "Same Qt Quick scene graph as the imported "
                                  + "BGRA8 D3D11 texture. No child-HWND airspace hole."
                            color: "#1b1b1b"
                            font.family: Theme.uiFont
                            font.pixelSize: 11
                            wrapMode: Text.WordWrap
                        }
                        Rectangle {
                            width: 146
                            height: 32
                            radius: 8
                            color: "#1b5e20"
                            Text {
                                anchors.centerIn: parent
                                text: "INSIDE QML"
                                color: "#ffffff"
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                                font.bold: true
                            }
                        }
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            Text {
                text: "1920 × 1080"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Text {
                text: "60 fps target"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Text {
                text: root.nativeFallback
                      ? (previewBridge.active
                         ? (previewBridge.fps > 0.5
                            ? "native child · " + previewBridge.fps.toFixed(0) + " fps"
                            : "native child · live")
                         : previewBridge.statusText)
                      : (sharedPreview.active
                         ? sharedPreview.pathText + " · "
                           + sharedPreview.fps.toFixed(0) + " fps"
                         : sharedPreview.pathText + " · " + sharedPreview.statusText)
                color: (root.nativeFallback ? previewBridge.active : sharedPreview.active)
                       ? Theme.ok : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Item { Layout.fillWidth: true }

            // The "using CPU" notice after a GPU reset that fell back to the
            // CPU compositor. It persists for the session (the engine does not
            // return to the GPU) and sits in the same footer row as the path
            // and compositor readouts.
            Text {
                visible: sharedPreview.gpuCpuFallback && !root.nativeFallback
                text: "using CPU compositor"
                color: Theme.warn
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Text {
                text: root.measuredFps > 0.5
                      ? root.measuredFps.toFixed(0) + " fps compositor"
                      : "compositor idle"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 10
            }
        }
    }
}
