import QtQuick
import QtQuick.Controls
import QtQuick.Window

// The source projector window (docs/wip/ui-parity/SOURCE-PROJECTOR.md).
//
// One scene item on its own, in its own top-level window: the Qt counterpart of the egui shell's
// source projector (`app.rs::source_projector_window`). The picture comes from the engine's
// `watch_source` compose (one item alone, ~30 fps, RGBA on the CPU) through
// SourceProjectorController/SourceProjectorItem - there is no ring and no second compose, so QML
// can draw the no-signal notice and the black bars above the picture.
//
// Created by SourceProjectorController from the Component MultiviewPanel.qml registers, so an open
// projector survives the dock being closed. Geometry/fullscreen/screen are pushed in before
// Component.onCompleted runs.
Window {
    id: win

    // ---- set by the controller before Component.onCompleted ---------------
    property var controller: null
    property string sourceName: ""
    property string screenName: ""
    property bool wantFullscreen: false
    property int placementX: 0
    property int placementY: 0
    property int placementWidth: 960
    property int placementHeight: 540

    readonly property bool fullscreen: visibility === Window.FullScreen
    readonly property string displayName: sourceName !== ""
                                          ? sourceName
                                          : qsTr("Source %1").arg(controller !== null
                                                                 ? controller.sourceId : 0)
    readonly property bool live: controller !== null && controller.live
    readonly property string stateText: controller !== null ? controller.state : ""
    readonly property string reasonText: controller !== null ? controller.reason : ""

    width: Math.max(160, placementWidth)
    height: Math.max(90, placementHeight)
    color: "#000000"
    title: displayName + (live ? qsTr(" \u00b7 source projector")
                               : qsTr(" \u00b7 no signal"))
    visible: false
    // The controller is the only writer of `wantFullscreen`: Esc, the double click and the panel
    // all go through it, so this binding is one-way and never fights the window manager.
    visibility: wantFullscreen ? Window.FullScreen : Window.Windowed

    // A configured display that has gone away falls back to the primary screen with a reason on
    // the card (docs/DESIGN-PROJECTOR.md 4.1); it never silently fullscreens another display.
    function applyScreen() {
        if (screenName === "")
            return true
        const screens = Qt.application.screens
        for (let i = 0; i < screens.length; ++i) {
            if (String(screens[i].name) === screenName) {
                win.screen = screens[i]
                return true
            }
        }
        return false
    }

    Component.onCompleted: {
        // Placement before the first show, so the window never flashes at 0,0. Fullscreen is left
        // to the `visibility` binding, which the controller drives through wantFullscreen.
        if (screenName !== "")
            applyScreen()
        win.x = placementX
        win.y = placementY
        win.width = Math.max(160, placementWidth)
        win.height = Math.max(90, placementHeight)
        win.visible = true
    }

    onClosing: function (close) {
        // The panel card is the other way out: every close path goes through the controller so
        // the engine watch is cleared exactly once.
        close.accepted = false
        if (controller !== null)
            controller.close()
    }

    onVisibleChanged: {
        if (controller !== null)
            controller.noteWindowVisible(visible && visibility !== Window.Minimized)
    }

    onVisibilityChanged: {
        if (controller !== null)
            controller.noteWindowVisible(visible && visibility !== Window.Minimized
                                         && visibility !== Window.Hidden)
    }

    onScreenChanged: {
        if (controller !== null && !fullscreen)
            controller.noteWindowScreen(String(screen ? screen.name : ""))
    }

    // The controller remembers the rect for the rest of the session, so a moved projector reopens
    // where it was left. Debounced: dragging must not call back per pixel.
    onXChanged: geometryTimer.restart()
    onYChanged: geometryTimer.restart()
    onWidthChanged: geometryTimer.restart()
    onHeightChanged: geometryTimer.restart()

    Timer {
        id: geometryTimer
        interval: 400
        repeat: false
        onTriggered: {
            if (win.controller !== null && !win.fullscreen && win.visible)
                win.controller.noteWindowGeometry(Math.round(win.x), Math.round(win.y),
                                                  Math.round(win.width), Math.round(win.height))
        }
    }

    Rectangle {
        anchors.fill: parent
        color: "#000000"

        SourceProjectorItem {
            id: videoItem
            anchors.fill: parent
            controller: win.controller
            // Never hidden by QML: the item draws nothing until a frame exists, which is what
            // reveals the notice beneath, and hiding it would stop the 30 fps read loop.
            Accessible.role: Accessible.Pane
            Accessible.name: win.displayName + qsTr(" source projector")
            Accessible.description: win.live
                                    ? qsTr("Live, %1.").arg(win.stateText)
                                    : (win.stateText !== "" ? win.stateText
                                                            : qsTr("No source picture yet."))
        }

        // Esc leaves fullscreen (the egui behaviour) and closes the window when it is already
        // windowed. Window-scoped: the main shell keeps its own shortcuts.
        Shortcut {
            sequence: "Esc"
            context: Qt.WindowShortcut
            onActivated: {
                if (win.fullscreen) {
                    if (win.controller !== null)
                        win.controller.setFullscreen(false)
                } else if (win.controller !== null) {
                    win.controller.close()
                }
            }
        }

        Shortcut {
            sequence: StandardKey.Close
            context: Qt.WindowShortcut
            onActivated: {
                if (win.controller !== null)
                    win.controller.close()
            }
        }

        // The no-signal notice is the honest state: the controller's own words for why there is
        // no picture (engine starting, watch replaced, item has no signal, window hidden). It sits
        // on a translucent plate so it stays readable over the last picture when the item stopped
        // delivering (the picture is kept, like the program projector, instead of flashing black).
        Rectangle {
            anchors.centerIn: parent
            width: Math.min(parent.width - 48, 420)
            height: notice.implicitHeight + Theme.space4 * 2
            radius: Theme.radiusXs
            color: Qt.rgba(0, 0, 0, 0.72)
            visible: !win.live

            Column {
                id: notice
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: Theme.space4
                anchors.rightMargin: Theme.space4
                spacing: Theme.space2

                Text {
                    id: noticeTitle
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: parent.width
                    text: win.displayName
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTitle
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                    horizontalAlignment: Text.AlignHCenter
                }

                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: parent.width
                    text: win.stateText !== "" ? win.stateText
                                               : qsTr("waiting for the source picture")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingMeta
                    lineHeightMode: Text.FixedHeight
                }

                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: parent.width
                    visible: win.reasonText !== ""
                    text: win.reasonText
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }

                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: parent.width
                    text: qsTr("one source, composed alone \u00b7 RGBA, read back once per picture")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }
            }
        }

        // Fullscreen chrome: the cursor is hidden (a projector is watched, not used). Windowed, the
        // same handlers provide double-click fullscreen.
        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.LeftButton | Qt.RightButton
            cursorShape: win.fullscreen ? Qt.BlankCursor : Qt.ArrowCursor
            Accessible.role: Accessible.Button
            Accessible.name: win.displayName + qsTr(" source projector window")
            Accessible.description: qsTr("Double-click for fullscreen, Escape to leave fullscreen "
                                         + "or close")
            Accessible.onPressAction: {
                if (win.controller !== null)
                    win.controller.toggleFullscreen()
            }
            onDoubleClicked: {
                if (win.controller !== null)
                    win.controller.toggleFullscreen()
            }
        }
    }
}
