import QtQuick
import QtQuick.Controls
import QtQuick.Effects
import QtQuick.Layouts

// Centre canvas dock: the program monitor.
//
// The production path is a shared D3D11 texture imported into the Qt Quick
// scene graph by TextureItem, so normal QML overlays, popups and rounded
// clipping compose over the video. The native child-HWND preview remains
// available as a diagnostic fallback (root.nativeFallback).
//
// Refreshed against docs/mockups/ui-studio-v4.html (Studio/Program/Vertical
// segment, PGM screen + 9:16 wedge, Safe area / Grid / Snapshot bar) and
// docs/mockups/ui-vertical-studio.html (the 9:16 target and the TikTok zone
// bands). The frame switch and the two guide toggles are panel-local
// presentation state: they change the chrome drawn around the ONE texture,
// never how it is acquired. The shared ring keeps publishing one composition
// at the output aspect; guides are plain scene-graph quads above the texture
// item (no shader, no second texture, no readback, nothing while off).
Rectangle {
    id: root

    property string sceneName: "Main Scene"
    property real measuredFps: 0
    // The footer reports the program rate, not the UI present rate. With the
    // shared-ring binds the shell presents twice per engine frame (documented
    // in docs/wip/ui-tail/QSG-DOUBLE-PRESENT.md), so frameSwapped reads ~127
    // while the engine is producing 60. The toolbar already prefers the
    // engine's own sample; the preview footer now does too.
    readonly property real displayFps: statsBridge.engineFps >= 0
                                       ? statsBridge.engineFps
                                       : (sharedPreview.active && sharedPreview.fps > 0.5
                                          ? sharedPreview.fps : -1)
    property bool nativeFallback: false
    property alias previewItem: previewArea
    // The approved vertical studio: the same program shown as a 9:16 canvas, fed by the engine's
    // "vertical" shared ring (published only while this pane asks for it). First use enables the
    // vertical canvas in Settings if it is off, so switching does not land on a blank pane.
    // Main.qml demands the vertical ring from `previewPanel.verticalCanvas`.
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

    // ------------------------------------------------------------ view state
    // Panel-local only; deliberately NOT part of the panel's public surface.
    // The shell has no runtime canvas switch (the vertical canvas is the
    // Vertical dock plus verticalBridge), so this switch re-frames the one
    // program picture and cannot change what the engine publishes. Read the
    // numbers for the vertical target from the plan rather than inventing
    // them: when the bridge is down only the 9:16 aspect is claimed.
    QtObject {
        id: view

        // 0 Studio (program + vertical target), 1 Program only, 2 Vertical.
        property int mode: 0

        readonly property bool verticalKnown: typeof verticalBridge !== "undefined"
                                              && verticalBridge.available
        readonly property int verticalWidth: verticalKnown ? verticalBridge.canvasWidth : 0
        readonly property int verticalHeight: verticalKnown ? verticalBridge.canvasHeight : 0
        // Platform chrome bands in canvas pixels. The plan's figures win; the
        // fallback is the published TikTok LIVE frame (0-220 top, 1460-1920
        // bottom) so the guide is never blank.
        readonly property int safeTopPx: verticalKnown && verticalBridge.safeTop > 0
                                         ? verticalBridge.safeTop : 220
        readonly property int safeBottomPx: verticalKnown && verticalBridge.safeBottom > 0
                                            ? verticalBridge.safeBottom : 460
        readonly property int canvasPx: verticalKnown && verticalBridge.canvasHeight > 0
                                        ? verticalBridge.canvasHeight : 1920
    }

    // ------------------------------------------------------------------ frame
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
            Layout.topMargin: Theme.space3
            Layout.bottomMargin: Theme.space4
            spacing: Theme.space3

            // ---------------------------------------------------------- header
            // Two different switches, in two rows so neither is cryptic:
            //   * Horizontal | Vertical picks the SOURCE canvas — which engine
            //     ring this pane demands (16:9 program, or the 9:16 vertical
            //     canvas). It is the only switch here that changes the picture.
            //   * Studio | Program | Vertical (below) only changes the guides
            //     drawn around that one picture.
            // The mockup puts the frame switch and the resolution chip in the
            // dock header; KDDW owns the 30 px title bar and DockRail is the
            // one header a dock guest has, so the strip lives in the body.
            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                FerrousSegmented {
                    id: canvasSwitch
                    segmentHeight: Theme.controlSm
                    model: [
                        {
                            label: qsTr("Horizontal"), width: 96,
                            accessibleName: qsTr("Horizontal canvas")
                        },
                        {
                            label: qsTr("Vertical"), width: 84,
                            accessibleName: qsTr("Vertical canvas")
                        }
                    ]
                    currentIndex: root.verticalCanvas ? 1 : 0
                    onActivated: function (index) { root.setCanvasMode(index === 1) }

                    HoverHandler { id: canvasHover }
                    ToolTip.visible: canvasHover.hovered && !verifyMode
                    ToolTip.text: qsTr("Which canvas the engine publishes here: 16:9 program or the 9:16 vertical canvas")
                }

                Item { Layout.fillWidth: true }

                Text {
                    text: root.verticalCanvas ? "9:16" : "16:9"
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    Accessible.role: Accessible.StaticText
                    Accessible.name: root.verticalCanvas
                                     ? qsTr("Vertical canvas, 9 by 16")
                                     : qsTr("Horizontal canvas, 16 by 9")
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                FerrousSegmented {
                    id: frameSwitch
                    segmentHeight: Theme.controlSm
                    currentIndex: view.mode
                    model: [
                        {
                            label: qsTr("Studio"), width: 60,
                            accessibleName: qsTr("Studio frame: program and the vertical target")
                        },
                        {
                            label: qsTr("Program"), width: 66,
                            accessibleName: qsTr("Program frame only")
                        },
                        {
                            label: qsTr("Vertical"), width: 64,
                            accessibleName: qsTr("Vertical guide over the program")
                        }
                    ]
                    onActivated: function (index) { view.mode = index }

                    HoverHandler { id: frameHover }
                    ToolTip.visible: frameHover.hovered && !verifyMode
                    ToolTip.text: qsTr("Frame only: the program picture is the same in all three")
                }

                Item { Layout.fillWidth: true }

                // Header fact, as in the mockup (the app bar's profile string).
                Rectangle {
                    Layout.preferredHeight: 20
                    Layout.alignment: Qt.AlignVCenter
                    implicitWidth: resolutionLabel.implicitWidth + Theme.space4 * 2
                    radius: Theme.pill(height)
                    color: "transparent"
                    border.width: Theme.borderWidth
                    border.color: Theme.lineSoft

                    Text {
                        id: resolutionLabel
                        anchors.centerIn: parent
                        text: root.verticalCanvas ? "1080p \u00b7 9:16" : "1080p"
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        Accessible.role: Accessible.StaticText
                        Accessible.name: root.verticalCanvas
                                         ? qsTr("Vertical canvas resolution 1080 by 1920")
                                         : qsTr("Output resolution 1920 by 1080, 60 frames per second target")
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // ----------------------------------------------------------- stage
            Item {
                id: stage
                Layout.fillWidth: true
                Layout.fillHeight: true

                RowLayout {
                    anchors.fill: parent
                    spacing: Theme.space4

                    Item {
                        id: screenSlot
                        Layout.fillWidth: true
                        Layout.fillHeight: true

                        Rectangle {
                            id: previewArea
                            objectName: "previewArea"
                            anchors.centerIn: parent
                            // 16:9 program by default; the 9:16 vertical canvas once the H|V
                            // switch asks the engine for that ring. Same slot, same texture
                            // protocol — only the aspect and the producer change.
                            width: Math.max(0, Math.min(parent.width,
                                                        root.verticalCanvas ? parent.height * 9 / 16
                                                                            : parent.height * 16 / 9))
                            height: root.verticalCanvas ? width * 16 / 9 : width * 9 / 16
                            color: Theme.bg
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: Theme.border
                            clip: true

                            // The program canvas is the one element a screen reader must be
                            // able to find and identify: it has no text of its own.
                            Accessible.role: Accessible.Graphic
                            Accessible.name: qsTr("Program preview")
                            Accessible.description: (root.textureLive
                                                      ? qsTr("Live, %1 fps.").arg(root.displayFps.toFixed(0))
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

                            // The vertical program ring: the engine's "vertical" shared target,
                            // imported with the same zero-copy protocol as the horizontal one. It
                            // draws nothing until the ring delivers, which reveals the notice
                            // beneath instead of a black pane.
                            VerticalTextureItem {
                                anchors.fill: parent
                                visible: root.verticalCanvas && !root.nativeFallback
                                controller: verticalPreview
                            }
                            Text {
                                anchors.centerIn: parent
                                width: Math.min(parent.width - 24, 280)
                                visible: root.verticalCanvas && !root.nativeFallback
                                         && !verticalPreview.live
                                text: verticalPreview.reasonText !== ""
                                      ? verticalPreview.reasonText
                                      : qsTr("Starting the vertical canvas\u2026")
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

                            // ------------------------------------------------- guides
                            // Drawn ABOVE the shared texture and below the badges: a handful of
                            // Rectangles, i.e. extra quads in the same scene graph, never a
                            // second pass over the video and never a copy of it.
                            Item {
                                id: guideLayer
                                anchors.fill: parent
                                visible: !root.nativeFallback

                                // Horizontal canvas: action safe (90 %) and title safe (80 %)
                                // of the program frame, the two rules a horizontal output is
                                // checked against.
                                Rectangle {
                                    visible: view.mode !== 2 && !root.verticalCanvas
                                             && safeAreaChip.checked
                                    x: Math.round(guideLayer.width * 0.05)
                                    y: Math.round(guideLayer.height * 0.05)
                                    width: Math.max(0, guideLayer.width - x * 2)
                                    height: Math.max(0, guideLayer.height - y * 2)
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                          Theme.text.b, 0.28)
                                }

                                Rectangle {
                                    visible: view.mode !== 2 && !root.verticalCanvas
                                             && safeAreaChip.checked
                                    x: Math.round(guideLayer.width * 0.10)
                                    y: Math.round(guideLayer.height * 0.10)
                                    width: Math.max(0, guideLayer.width - x * 2)
                                    height: Math.max(0, guideLayer.height - y * 2)
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                          Theme.text.b, 0.16)
                                }

                                // Rule-of-thirds grid: two verticals, two horizontals.
                                Repeater {
                                    model: 4

                                    Rectangle {
                                        visible: gridChip.checked
                                        width: index < 2 ? Theme.borderWidth : guideLayer.width
                                        height: index < 2 ? guideLayer.height : Theme.borderWidth
                                        x: index < 2 ? Math.round(guideLayer.width * (index + 1) / 3) : 0
                                        y: index < 2 ? 0 : Math.round(guideLayer.height * (index - 1) / 3)
                                        color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                       Theme.text.b, 0.24)
                                    }
                                }

                                // Vertical frame: dim what a 9:16 frame would not keep, then
                                // outline the window. Fractional sizes are fine (they are
                                // geometry, not type); every font below stays an int.
                                Rectangle {
                                    visible: view.mode === 2
                                    x: 0
                                    y: 0
                                    width: Math.max(0, (guideLayer.width - guideLayer.height * 9 / 16) / 2)
                                    height: guideLayer.height
                                    color: Theme.scrim
                                }

                                Rectangle {
                                    visible: view.mode === 2
                                    x: guideLayer.width - width
                                    y: 0
                                    width: Math.max(0, (guideLayer.width - guideLayer.height * 9 / 16) / 2)
                                    height: guideLayer.height
                                    color: Theme.scrim
                                }

                                Rectangle {
                                    id: verticalFrame
                                    visible: view.mode === 2
                                    anchors.centerIn: parent
                                    width: Math.min(guideLayer.width, guideLayer.height * 9 / 16)
                                    height: Math.min(guideLayer.height, guideLayer.width * 16 / 9)
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                          Theme.text.b, 0.40)

                                    Text {
                                        anchors.left: parent.left
                                        anchors.top: parent.top
                                        anchors.margins: Theme.space2
                                        text: qsTr("9:16")
                                        color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                       Theme.text.b, 0.65)
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 1
                                    }

                                    // TikTok LIVE zones, where the platform covers a 9:16
                                    // frame. Platform chrome from verticalBridge when the plan
                                    // knows it, otherwise the published 220 / 1460-1920 rows.
                                    Rectangle {
                                        id: zoneTop
                                        visible: safeAreaChip.checked
                                        x: 0
                                        y: 0
                                        width: parent.width
                                        height: parent.height * view.safeTopPx / view.canvasPx
                                        color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                       Theme.warn.b, 0.10)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                              Theme.warn.b, 0.34)

                                        Text {
                                            visible: zoneTop.height > Theme.controlSm
                                            anchors.right: parent.right
                                            anchors.bottom: parent.bottom
                                            anchors.margins: Theme.space1
                                            text: "0\u2013" + view.safeTopPx
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Rectangle {
                                        id: zoneBottom
                                        visible: safeAreaChip.checked
                                        x: 0
                                        y: parent.height - height
                                        width: parent.width
                                        height: parent.height * view.safeBottomPx / view.canvasPx
                                        color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                       Theme.warn.b, 0.10)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                              Theme.warn.b, 0.34)

                                        Text {
                                            visible: zoneBottom.height > Theme.controlSm
                                            anchors.left: parent.left
                                            anchors.top: parent.top
                                            anchors.margins: Theme.space1
                                            text: (view.canvasPx - view.safeBottomPx)
                                                  + "\u2013" + view.canvasPx
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Rectangle {
                                        id: zoneRail
                                        visible: safeAreaChip.checked
                                        x: parent.width - width
                                        y: parent.height * 0.31
                                        width: parent.width * 0.11
                                        height: parent.height * 0.41
                                        color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                       Theme.warn.b, 0.10)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                              Theme.warn.b, 0.34)

                                        Text {
                                            visible: zoneRail.height > Theme.controlSm
                                            anchors.horizontalCenter: parent.horizontalCenter
                                            anchors.bottom: parent.bottom
                                            anchors.bottomMargin: Theme.space1
                                            text: qsTr("RAIL")
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Rectangle {
                                        id: zoneComments
                                        visible: safeAreaChip.checked
                                        x: 0
                                        y: parent.height * 0.57
                                        width: parent.width * 0.62
                                        height: parent.height * 0.195
                                        color: Qt.rgba(Theme.muted.r, Theme.muted.g,
                                                       Theme.muted.b, 0.03)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.muted.r, Theme.muted.g,
                                                              Theme.muted.b, 0.20)

                                        Text {
                                            visible: zoneComments.height > Theme.controlSm
                                            anchors.left: parent.left
                                            anchors.top: parent.top
                                            anchors.margins: Theme.space1
                                            text: qsTr("comments")
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }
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
                                busy: engineBridge.busy
                                title: engineBridge.state === "failed"
                                       ? qsTr("The engine could not start")
                                     : engineBridge.state === "starting"
                                       ? qsTr("Starting the engine…")
                                     : engineBridge.state === "applying"
                                       ? qsTr("Applying settings…")
                                       : qsTr("No preview yet")
                                body: engineBridge.state === "failed"
                                      ? qsTr("There is nothing to preview until the engine starts.")
                                    : engineBridge.state === "starting"
                                      ? qsTr("The preview appears when the engine publishes its first frame.")
                                    : engineBridge.state === "applying"
                                      ? qsTr("The preview returns when the new settings land.")
                                      : qsTr("The engine is not publishing frames to the preview.")
                                primaryText: engineBridge.busy ? "" : qsTr("Diagnostics")
                                onPrimaryClicked: root.dockCommand("diagnostics")
                            }

                            // Frame tag. A 0.55 scrim keeps a 9 px label legible over a
                            // bright capture; it is the only fill painted over the video.
                            Rectangle {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.margins: Theme.space4
                                visible: !root.nativeFallback
                                width: programTag.implicitWidth + Theme.space3 * 2
                                height: 18
                                radius: Theme.radiusXs
                                color: Theme.scrim

                                Row {
                                    anchors.centerIn: parent
                                    spacing: Theme.space2

                                    Rectangle {
                                        width: 6
                                        height: 6
                                        radius: 3
                                        anchors.verticalCenter: parent.verticalCenter
                                        color: root.textureLive ? Theme.live : Theme.faint
                                    }

                                    Text {
                                        id: programTag
                                        text: qsTr("PGM")
                                        color: root.textureLive ? Theme.live : Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 1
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

                    // --------------------------------------------------- vertical wedge
                    // The mockup's PVW screen cannot exist here: there is no second
                    // feed and a second TextureItem would be a second consumer of the
                    // programme texture. So the wedge is a vector schematic of the
                    // vertical target (9:16 outline with the 16:9 program band), sized
                    // from the plan's canvas when verticalBridge is up.
                    Item {
                        id: wedge
                        // The wedge is a schematic of the vertical target beside the 16:9
                        // program. On the real vertical canvas the program IS that frame,
                        // so the schematic would be a drawing of the thing next to it.
                        visible: view.mode === 0 && !root.verticalCanvas
                        Layout.preferredWidth: 72
                        Layout.fillHeight: true

                        readonly property bool showCaption: height >= 96
                        readonly property int captionHeight: showCaption ? 24 : 0
                        readonly property real frameHeight: Math.max(0, Math.min(width * 16 / 9,
                                                                                  height - captionHeight
                                                                                  - Theme.space2))
                        readonly property real frameWidth: frameHeight * 9 / 16

                        HoverHandler { id: wedgeHover }

                        ToolTip.visible: wedgeHover.hovered && !verifyMode
                        ToolTip.text: view.verticalKnown ? qsTr("Vertical target %1 × %2. The program is 16:9; the Vertical canvas places sources for this frame.").arg(view.verticalWidth).arg(view.verticalHeight) : qsTr("Vertical target, 9:16. The program is 16:9; the Vertical canvas places sources for this frame.")

                        Column {
                            anchors.centerIn: parent
                            width: wedge.width
                            spacing: Theme.space1

                            Rectangle {
                                width: wedge.frameWidth
                                height: wedge.frameHeight
                                x: (parent.width - width) / 2
                                radius: Theme.radiusXs
                                color: Theme.bg
                                border.width: Theme.borderWidth
                                border.color: Theme.lineSoft
                                clip: true

                                // Where the 16:9 program sits inside a 9:16 frame.
                                Rectangle {
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: parent.width
                                    height: width * 9 / 16
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Theme.border
                                }
                            }

                            Text {
                                visible: wedge.showCaption
                                width: parent.width
                                horizontalAlignment: Text.AlignHCenter
                                text: qsTr("9:16 target")
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                visible: wedge.showCaption && view.verticalKnown
                                width: parent.width
                                horizontalAlignment: Text.AlignHCenter
                                text: view.verticalWidth + "\u00d7" + view.verticalHeight
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }
                    }
                }
            }

            // ------------------------------------------------------------- bar
            // Mockup bar: Safe area / Grid / Snapshot, then the rate. Snapshot is
            // absent on purpose: the panel has no snapshot path (the only capture
            // entry point writes verify evidence into the shots folder), and a dead
            // action is worse than none.
            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                // The button owns `checked`: a two-way `checked: <state>` binding would be
                // clobbered by the first click (the VerticalPanel comment's trap). The
                // guides bind to the button's own state instead.
                FerrousButton {
                    id: safeAreaChip
                    text: view.mode === 2 ? qsTr("Safe area \u00b7 TikTok") : qsTr("Safe area")
                    compact: true
                    checkable: true
                    checked: false
                    implicitHeight: Theme.controlSm
                    radius: Theme.pill(Theme.controlSm)
                    Accessible.name: qsTr("Safe area guides")
                    Accessible.description: view.mode === 2
                                            ? qsTr("Shows the TikTok LIVE zones over the 9:16 frame.")
                                            : qsTr("Shows the action-safe and title-safe rules.")
                    ToolTip.visible: hovered && !verifyMode
                    ToolTip.text: view.mode === 2
                                  ? qsTr("TikTok LIVE zones: top chrome, bottom chrome, rail, comments")
                                  : qsTr("Action safe 90 % and title safe 80 %")
                }

                FerrousButton {
                    id: gridChip
                    text: qsTr("Grid")
                    compact: true
                    checkable: true
                    checked: false
                    implicitHeight: Theme.controlSm
                    radius: Theme.pill(Theme.controlSm)
                    Accessible.name: qsTr("Rule-of-thirds grid")
                    ToolTip.visible: hovered && !verifyMode
                    ToolTip.text: qsTr("Rule-of-thirds grid over the program")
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
                    Layout.maximumWidth: 260
                }

                Rectangle {
                    Layout.preferredHeight: 20
                    Layout.alignment: Qt.AlignVCenter
                    implicitWidth: rateLabel.implicitWidth + Theme.space4 * 2
                    radius: Theme.pill(height)
                    color: "transparent"
                    border.width: Theme.borderWidth
                    border.color: Theme.lineSoft

                    Text {
                        id: rateLabel
                        anchors.centerIn: parent
                        text: root.displayFps > 0.5
                              ? root.displayFps.toFixed(1) + " fps"
                              : qsTr("compositor idle")
                        color: root.displayFps > 0.5 ? Theme.text : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        Accessible.role: Accessible.StaticText
                        Accessible.name: root.displayFps > 0.5
                                         ? qsTr("Program %1 frames per second").arg(root.displayFps.toFixed(1))
                                         : qsTr("Compositor idle")
                    }
                }
            }
        }
    }
}
