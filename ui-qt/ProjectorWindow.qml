import QtQuick
import QtQuick.Controls
import QtQuick.Window

// One projector output window (docs/DESIGN-PROJECTOR.md §3.2, docs/wip/ui-parity/PROJECTOR-OUTPUT.md).
//
// A plain QQuickWindow that samples the engine's program shared ring through ProjectorTextureItem.
// Qt owns the window (position, display, DPI, fullscreen, focus), the engine only publishes the
// ring, so QML can draw the no-signal notice, the tally-free picture and the right-click menu above
// the video — no native child HWND, no airspace.
//
// Created by the Instantiator in Main.qml, one per open projector row, and destroyed when the row
// goes away. Every window-level interaction ends in the controller, which is the one place that
// knows whether the program ring is still wanted.
Window {
    id: win

    // ---- set by the delegate (Main.qml) -----------------------------------
    property var controller: null
    property int slot: -1
    property int projectorIndex: -1
    property string projectorId: ""
    property string targetLabel: "Program"
    property string screenName: ""
    property bool screenFound: true
    property bool wantFullscreen: false
    property bool wantOnTop: false
    property int placementX: 0
    property int placementY: 0
    property int placementWidth: 960
    property int placementHeight: 540
    property string stateText: ""
    property string reasonText: ""
    property bool live: false
    property string sourceSize: ""

    readonly property bool fullscreen: visibility === Window.FullScreen
    readonly property string displayName: projectorId !== ""
                                             ? projectorId
                                             : qsTr("Projector %1").arg(projectorIndex + 1)
    // The header line the no-signal notice shows: the target, then the controller's own reason.
    readonly property string noticeTitle: live ? "" : stateText

    // Geometry write-back is debounced: dragging a window must not rewrite the store per pixel.
    property bool geometryReady: false

    width: placementWidth
    height: placementHeight
    color: "#000000"
    title: displayName + (live ? " \u00b7 " + targetLabel : " \u00b7 no signal")
    flags: wantOnTop ? (Qt.Window | Qt.WindowStaysOnTopHint) : Qt.Window
    visible: false

    // Keep the model's view of the window in step with what the user actually dragged. Skipped
    // while fullscreen (Qt reports the screen's geometry there) and until the first placement has
    // been applied, so opening a window does not overwrite the saved rect with 0,0.
    function reportGeometry() {
        if (!geometryReady || fullscreen || slot < 0 || controller === null)
            return
        controller.noteWindowGeometry(slot, Math.round(x), Math.round(y),
                                      Math.round(width), Math.round(height))
    }

    function applyGeometryFromStore() {
        geometryReady = false
        x = placementX
        y = placementY
        width = Math.max(160, placementWidth)
        height = Math.max(90, placementHeight)
        geometryReady = true
    }

    // Section 4.1 of the design: a configured display that has gone away falls back to a windowed
    // projector on the primary screen and says so; it never silently fullscreens another display.
    function applyScreen() {
        if (screenName === "")
            return true
        const screens = Qt.application.screens
        for (let i = 0; i < screens.length; ++i) {
            if (screens[i].name === screenName) {
                win.screen = screens[i]
                return true
            }
        }
        return false
    }

    function setFullscreen(on) {
        if (on) {
            if (screenName !== "" && !applyScreen()) {
                // A configured display that has gone away never silently fullscreens another one;
                // the card carries the reason.
                console.warn("[projector] configured display", screenName,
                             "is gone; staying windowed on the primary screen")
                return
            }
            win.visibility = Window.FullScreen
        } else {
            win.visibility = Window.Windowed
            applyGeometryFromStore()
        }
        if (controller !== null && slot >= 0)
            controller.noteWindowFullscreen(slot, on)
    }

    function toggleFullscreen() {
        setFullscreen(!fullscreen)
    }

    function setOnTop(on) {
        if (wantOnTop === on)
            return
        const wasFull = fullscreen
        wantOnTop = on
        // Changing `flags` hides the window on Windows; show it again and restore fullscreen.
        visible = true
        if (wasFull)
            visibility = Window.FullScreen
        if (controller !== null && slot >= 0)
            controller.setAlwaysOnTop(slot, on)
    }

    Component.onCompleted: {
        // Placement before the first show, so a fullscreen projector never flashes at 0,0.
        let placed = true
        if (screenName !== "")
            placed = applyScreen()
        if (wantFullscreen && placed) {
            visibility = Window.FullScreen
        } else {
            applyGeometryFromStore()
        }
        visible = true
    }

    onClosing: function (close) {
        // The dock card is the other way out: closing here goes through the same path, so the ring
        // request is withdrawn and the card flips to closed.
        if (controller === null || slot < 0)
            return
        close.accepted = false
        controller.closeSlot(slot)
    }

    onVisibleChanged: {
        if (controller !== null && slot >= 0)
            controller.setWindowVisible(slot, visible)
    }

    // A monitor was added/removed: the controller re-evaluates screenFound for every row, and the
    // window re-applies its display (or drops out of fullscreen and stays windowed on the primary
    // screen, with the reason on the card).
    onScreenFoundChanged: {
        if (screenFound) {
            applyScreen()
        } else if (fullscreen) {
            win.visibility = Window.Windowed
            applyGeometryFromStore()
            if (controller !== null && slot >= 0)
                controller.noteWindowFullscreen(slot, false)
        }
    }

    onXChanged: geometryTimer.restart()
    onYChanged: geometryTimer.restart()
    onWidthChanged: geometryTimer.restart()
    onHeightChanged: geometryTimer.restart()

    onScreenChanged: {
        if (geometryReady && !fullscreen && controller !== null && slot >= 0)
            controller.noteWindowScreen(slot, String(screen ? screen.name : ""))
    }

    Timer {
        id: geometryTimer
        interval: 400
        repeat: false
        onTriggered: win.reportGeometry()
    }

    // Esc leaves fullscreen, and closes the projector when it is already windowed. Ctrl+W closes
    // from any state. Both are window-scoped: the main shell keeps its own shortcuts. They live in
    // the content item because a window-scoped Shortcut resolves its window through its parent
    // item.
    Rectangle {
        anchors.fill: parent
        color: "#000000"

        Shortcut {
            sequence: "Esc"
            context: Qt.WindowShortcut
            onActivated: {
                if (win.fullscreen)
                    win.setFullscreen(false)
                else if (win.controller !== null && win.slot >= 0)
                    win.controller.closeSlot(win.slot)
            }
        }

        Shortcut {
            sequence: StandardKey.Close
            context: Qt.WindowShortcut
            onActivated: {
                if (win.controller !== null && win.slot >= 0)
                    win.controller.closeSlot(win.slot)
            }
        }

        // The window menu is otherwise right-click only. The Menu key and
        // Shift+F10 are the standard keyboard path to a context menu, so a
        // keyboard user can reach Fullscreen / Always on top / Close.
        Shortcut {
            sequence: "Menu"
            context: Qt.WindowShortcut
            onActivated: projectorMenu.popup()
        }

        Shortcut {
            sequence: "Shift+F10"
            context: Qt.WindowShortcut
            onActivated: projectorMenu.popup()
        }

        ProjectorTextureItem {
            id: videoItem
            anchors.fill: parent
            controller: win.controller
            slot: win.slot
            // Never hidden by QML: the node draws an empty rect until a frame is live, which is
            // what reveals the notice beneath. Hiding the item would stop the acquire loop and the
            // window could never leave "no signal".
            Accessible.role: Accessible.Pane
            Accessible.name: win.displayName + qsTr(" program output")
            Accessible.description: win.live
                                    ? qsTr("Live, %1.").arg(win.targetLabel)
                                    : (win.noticeTitle !== "" ? win.noticeTitle
                                                              : qsTr("No program picture yet."))
        }

        // The picture itself is the product; nothing is drawn over it while it is live, so a
        // projector shows exactly what the program canvas holds. `hasFrame` covers the gap between
        // the first painted frame (the render thread reports it at once) and the controller's
        // 250 ms poll that flips `live`.
        Column {
            anchors.centerIn: parent
            width: Math.min(parent.width - 48, 420)
            spacing: Theme.space2
            visible: !win.live && !videoItem.hasFrame

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: win.displayName
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTitle
                font.weight: Font.DemiBold
                elide: Text.ElideRight
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: win.noticeTitle !== "" ? win.noticeTitle
                                             : qsTr("waiting for the program picture")
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                visible: win.reasonText !== ""
                text: win.reasonText
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: win.targetLabel + qsTr(" \u00b7 shared program ring (BGRA8, no read-back)")
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.WordWrap
            }
        }

        // Fullscreen chrome: the cursor is hidden (a projector is watched, not used) and a click
        // brings up the menu. Windowed, the same handlers provide double-click fullscreen.
        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.LeftButton | Qt.RightButton
            cursorShape: win.fullscreen ? Qt.BlankCursor : Qt.ArrowCursor
            Accessible.role: Accessible.Button
            Accessible.name: win.displayName + qsTr(" projector window")
            Accessible.description: qsTr("Double-click for fullscreen, right-click or the Menu key "
                                         + "for the window menu, Escape to leave fullscreen or close")
            // A screen reader's "activate" opens the window menu, the same as
            // the right click; Fullscreen and Close stay on the keys too.
            Accessible.onPressAction: projectorMenu.popup()
            onDoubleClicked: win.toggleFullscreen()
            onClicked: function (mouse) {
                if (mouse.button === Qt.RightButton)
                    projectorMenu.popup()
            }
        }

        Menu {
            id: projectorMenu

            MenuItem {
                text: win.fullscreen ? qsTr("Leave fullscreen") : qsTr("Fullscreen")
                enabled: win.screenFound || win.screenName === ""
                // A disabled row says why (a configured display that has gone away).
                Accessible.description: enabled
                                        ? qsTr("Fills the configured display.")
                                        : qsTr("Unavailable: the configured display %1 is gone.")
                                          .arg(win.screenName)
                onTriggered: win.toggleFullscreen()
            }

            MenuItem {
                text: qsTr("Always on top")
                checkable: true
                checked: win.wantOnTop
                onTriggered: win.setOnTop(!win.wantOnTop)
            }

            MenuSeparator { }

            MenuItem {
                text: qsTr("Close projector")
                onTriggered: {
                    if (win.controller !== null && win.slot >= 0)
                        win.controller.closeSlot(win.slot)
                }
            }
        }
    }
}
