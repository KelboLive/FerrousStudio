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
    // The approved vertical studio: the same program shown as a 9:16 canvas, fed by the engine's
    // "vertical" shared ring (published only while this pane asks for it). First use enables the
    // vertical canvas in Settings if it is off, so switching does not land on a blank pane.
    property bool verticalCanvas: false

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

    function setCanvasMode(vertical) {
        if (root.verticalCanvas === vertical)
            return
        root.verticalCanvas = vertical
        if (!vertical)
            return
        // Switching to the vertical canvas is a request for it to exist: apply a 1080x1920 canvas
        // to the engine when Settings has none. An existing size is never overwritten.
        try {
            const s = JSON.parse(engineBridge.settingsJson())
            if (!s.video)
                s.video = {}
            const v = s.video.vertical
            if (!v || v.length !== 2 || v[0] <= 0 || v[1] <= 0) {
                s.video.vertical = [1080, 1920]
                engineBridge.applySettingsAsync(JSON.stringify(s))
                console.log("[preview] enabled the 1080x1920 vertical canvas for the V pane")
            }
        } catch (e) {
            console.warn("[preview] could not enable the vertical canvas:", e)
        }
    }

    // --verify a11y case: the placeholder's font size must be an integer
    // (Qt 6.8.3 drops fractional sizes silently).
    function placeholderPixelSize() { return previewEmpty.titleItem.font.pixelSize }
    function placeholderVisible() { return previewEmpty.visible }

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)

    // The overlay ComboBox/Popup are verify fixtures, not product controls
    // (C15). --verify keeps them for cases 3-6; the product screenshots turn
    // them off explicitly.
    property bool verifyFixtures: verifyMode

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
        spacing: 0

        DockRail {
            Layout.fillWidth: true
            active: root.dockActive
            label: root.textureLive ? qsTr("Live") : qsTr("No signal")
            detail: root.sceneName
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space4
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space4
            spacing: Theme.space3

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            FerrousSegmented {
                id: canvasSwitch
                model: [
                    { label: qsTr("Horizontal"), width: 96,
                      accessibleName: qsTr("Horizontal canvas") },
                    { label: qsTr("Vertical"), width: 84,
                      accessibleName: qsTr("Vertical canvas") }
                ]
                currentIndex: root.verticalCanvas ? 1 : 0
                onActivated: function (index) { root.setCanvasMode(index === 1) }
            }

            Item { Layout.fillWidth: true }

            Text {
                text: root.verticalCanvas ? "9:16" : "16:9"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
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
                width: Math.max(0, Math.min(parent.width,
                                            root.verticalCanvas ? parent.height * 9 / 16
                                                                : parent.height * 16 / 9))
                height: root.verticalCanvas ? width * 16 / 9 : width * 9 / 16
                color: "#05070a"
                radius: Theme.radiusSm
                border.width: 1
                border.color: Theme.border
                clip: true

                // The program canvas is the one element a screen reader must be
                // able to find and identify: it has no text of its own.
                Accessible.role: Accessible.Graphic
                Accessible.name: qsTr("Program preview")
                Accessible.description: (root.textureLive
                                          ? qsTr("Live, %1 fps.").arg(root.measuredFps.toFixed(0))
                                          : qsTr("No signal."))
                                         + qsTr(" Scene %1.").arg(root.sceneName)
                                         + (root.nativeFallback ? qsTr(" Native child fallback.") : "")

                // Shared-texture layer. The MultiEffect mask gives the same
                // rounded corners as the old SetWindowRgn path, but in QML and
                // with normal scene-graph composition.
                Item {
                    id: textureLayer
                    anchors.fill: parent
                    visible: !root.nativeFallback && !root.verticalCanvas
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

                // The vertical program ring: the engine's "vertical" shared target, imported with
                // the same zero-copy protocol as the horizontal one. It draws nothing until the
                // ring delivers, which reveals the notice beneath instead of a black pane.
                VerticalTextureItem {
                    anchors.fill: parent
                    visible: root.verticalCanvas && !root.nativeFallback
                    controller: verticalPreview
                }
                Text {
                    anchors.centerIn: parent
                    width: Math.min(parent.width - 24, 280)
                    visible: root.verticalCanvas && !root.nativeFallback && !verticalPreview.live
                    text: verticalPreview.reasonText !== ""
                          ? verticalPreview.reasonText
                          : qsTr("Starting the vertical canvas…")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                    horizontalAlignment: Text.AlignHCenter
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

                // Empty stage (C07): 24 px icon, 13/600 title, 12/16 body and
                // one 28 px action, 280 px max, at 40 % height.
                FerrousEmptyState {
                    id: previewEmpty
                    anchors.fill: parent
                    visible: root.nativeFallback ? !previewBridge.active
                                                 : !sharedPreview.active
                    glyph: "\uE7B3"
                    title: qsTr("No preview yet")
                    body: qsTr("The engine is not publishing frames to the preview.")
                    primaryText: qsTr("Diagnostics")
                    onPrimaryClicked: root.dockCommand("diagnostics")
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.top: parent.top
                    anchors.margins: Theme.space4
                    visible: !root.nativeFallback
                    width: programLabel.implicitWidth + Theme.space3 * 2
                    height: 20
                    radius: Theme.radiusBadge
                    color: Qt.rgba(0, 0, 0, 0.55)
                    border.width: Theme.borderWidth
                    border.color: Theme.border

                    Row {
                        anchors.centerIn: parent
                        spacing: Theme.space2

                        Rectangle {
                            width: 6
                            height: 6
                            radius: 3
                            color: Theme.live
                            anchors.verticalCenter: parent.verticalCenter
                        }

                        Text {
                            id: programLabel
                            text: qsTr("PROGRAM")
                            color: Theme.live
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            font.weight: Font.DemiBold
                        }
                    }
                }

                // Abnormal transport state only: the normal run says nothing (the
                // old "ENGINE SHARED TEXTURE" chip was the loudest element here).
                Rectangle {
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.margins: Theme.space4
                    visible: root.nativeFallback || sharedPreview.gpuCpuFallback
                    width: fallbackLabel.implicitWidth + Theme.space3 * 2
                    height: 20
                    radius: Theme.radiusBadge
                    color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.16)
                    border.width: Theme.borderWidth
                    border.color: Theme.warn

                    Text {
                        id: fallbackLabel
                        anchors.centerIn: parent
                        text: root.nativeFallback ? qsTr("Native child fallback")
                                                  : qsTr("CPU fallback")
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        font.weight: Font.DemiBold
                    }
                }

                // Demo controls are verify fixtures, not product UI (C15):
                // they stay in the tree for the --verify popup/combo cases but
                // never render in a normal run.
                Row {
                    anchors.top: parent.top
                    anchors.right: parent.right
                    anchors.margins: Theme.space4
                    spacing: Theme.space2
                    visible: root.verifyFixtures && !root.nativeFallback
                    z: 20

                    FerrousCombo {
                        id: overlayCombo
                        // Low-opacity fill so the texture stays visible under
                        // the closed control.
                        fill: Qt.rgba(0, 0, 0, 0.55)
                        width: 168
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
                        spacing: Theme.space3
                        anchors.fill: parent
                        anchors.margins: Theme.space5
                        // Verify fixture only (C15): name it so the object is not
                        // an anonymous focus stop in the evidence walk. Popup is
                        // not an Item, so the role/name live on its content.
                        Accessible.role: Accessible.Dialog
                        Accessible.name: qsTr("Preview overlay proof")
                        Accessible.description: qsTr("Verify fixture; not product UI.")

                        Text {
                            text: "QML Popup over shared texture"
                            color: "#111111"
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontHeading
                            font.bold: true
                        }
                        Text {
                            width: parent.width
                            text: "Same Qt Quick scene graph as the imported "
                                  + "BGRA8 D3D11 texture. No child-HWND airspace hole."
                            color: "#1b1b1b"
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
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
                                font.pixelSize: Theme.fontMeta
                                font.bold: true
                            }
                        }
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space4

            Text {
                text: "1920 × 1080"
                Accessible.role: Accessible.StaticText
                Accessible.name: qsTr("Output resolution 1920 by 1080")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }

            Text {
                text: qsTr("60 fps target")
                Accessible.role: Accessible.StaticText
                Accessible.name: qsTr("Target 60 frames per second")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }

            Text {
                text: root.measuredFps > 0.5
                      ? root.measuredFps.toFixed(0) + " fps compositor"
                      : qsTr("compositor idle")
                Accessible.role: Accessible.StaticText
                Accessible.name: root.measuredFps > 0.5
                                 ? qsTr("Compositor %1 frames per second")
                                   .arg(root.measuredFps.toFixed(0))
                                 : qsTr("Compositor idle")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }

            Item { Layout.fillWidth: true }

            // Right-aligned status only when the transport is abnormal.
            Text {
                visible: !(root.nativeFallback ? previewBridge.active
                                               : sharedPreview.active)
                text: root.nativeFallback ? previewBridge.statusText
                                          : sharedPreview.statusText
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
                Layout.maximumWidth: 280
            }
        }
        }
    }
}
