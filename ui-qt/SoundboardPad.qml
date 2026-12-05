import QtQuick
import QtQuick.Controls
import FerrousShell

// One Soundboard pad.
//
// `holdMode` is the pad gesture, not the audio engine enum:
//   momentary — gate: plays while the pointer/key is down, stops on release.
//   latch     — one-shot: each press (re)triggers; release is ignored. The
//               `retrigger` hint tells the backend what to do with an already
//               playing copy (restart / overlap / stop).
//   toggle    — looping: press starts, the next press stops.
//
// The panel owns `playing`; the pad never assigns it, so an engine can drive
// the visual from real playback state (setPadPlaying). `beginPress()` and
// `endPress()` are public so the panel, keyboard handler and preview harness
// exercise exactly the same state machine as the pointer.
Rectangle {
    id: root

    property string padId: ""
    property string label: "Pad"
    property string soundName: ""
    property string soundSlot: "1"
    property string hotkey: ""
    property color padColor: "transparent"
    property bool hasCustomColor: false

    // momentary | latch | toggle
    property string holdMode: "latch"
    // restart | overlap | stop (meaningful for latch)
    property string retrigger: "restart"

    property bool playing: false
    property bool selected: false
    property bool editMode: false
    property bool held: false

    readonly property bool momentary: holdMode === "momentary"
    readonly property bool toggle: holdMode === "toggle"
    readonly property bool active: playing || (momentary && held) || pressedFlash

    signal triggered(string padId, string holdMode)
    signal released(string padId)
    signal editRequested(string padId)
    signal contextRequested(string padId, real sceneX, real sceneY)
    // Arrow/Home/End: ask the grid to move the keyboard to the neighbouring pad (Qt.Key_*).
    signal navigate(int key)

    // Roving focus (docs/A11Y-GAPS.md §2): the grid is one Tab stop. Only the pad the grid
    // names is reachable with Tab; the arrow keys move between the rest.
    property bool tabStop: true

    // theme.rs uses linear_multiply(0.55) for a custom pad colour.
    readonly property color baseColor: hasCustomColor ? Qt.rgba(padColor.r * 0.55, padColor.g * 0.55, padColor.b * 0.55, 1) : Theme.surface
    readonly property color fillColor: {
        if (active)
            return Theme.lerp(baseColor, Qt.rgba(1, 1, 1, 1), 0.25);
        if (pointer.pressed)
            return Theme.lerp(baseColor, Qt.rgba(1, 1, 1, 1), 0.14);
        if (hover.hovered)
            return Theme.lerp(baseColor, Qt.rgba(1, 1, 1, 1), 0.10);
        return baseColor;
    }
    // Ink is measured against the fill it is drawn on rather than decided from
    // a luma threshold alone (docs/A11Y-GAPS.md §3): the 25 % active lightening
    // kept white ink at 2.97 teal / 3.15 amber / 3.59 green, where black
    // measures 7.07 / 6.66 / 5.86, so the active pad swaps ink. Fills that
    // already passed keep the palette's choice. The fill ladder (rest, hover,
    // pressed, active) is unchanged. The second line keeps its 64 % hierarchy
    // wherever that still clears AA and goes to full ink where it does not
    // (9 px at 64 % measured 2.88-4.81).
    readonly property color ink: Theme.legibleInk(fillColor)
    readonly property color subInk: Theme.subInkOn(ink, fillColor)

    property bool pressedFlash: false

    function beginPress() {
        if (editMode) {
            root.editRequested(root.padId);
            return;
        }
        held = true;
        pressedFlash = true;
        flashTimer.restart();
        if (momentary) {
            root.triggered(root.padId, root.holdMode);
        } else if (toggle) {
            if (playing)
                root.released(root.padId);
            else
                root.triggered(root.padId, root.holdMode);
        } else if (retrigger === "stop" && playing) {
            root.released(root.padId);
        } else {
            root.triggered(root.padId, root.holdMode);
        }
    }

    function endPress() {
        if (!held)
            return;
        held = false;
        if (momentary)
            root.released(root.padId);
    }

    color: fillColor
    radius: 6
    border.width: active ? 2 : (selected || activeFocus ? 1.5 : 1)
    border.color: active ? Theme.ok : (selected || activeFocus ? Theme.text : Theme.hoverBorder)
    scale: (pointer.pressed || (momentary && held)) ? 0.975 : 1.0
    opacity: enabled ? 1.0 : 0.45
    activeFocusOnTab: root.tabStop

    Behavior on color {
        ColorAnimation {
            duration: Theme.animMs
            easing.type: Easing.OutCubic
        }
    }
    Behavior on border.color {
        ColorAnimation {
            duration: Theme.animMs
        }
    }
    Behavior on scale {
        NumberAnimation {
            duration: Theme.reduceMotion ? 0 : 70
            easing.type: Easing.OutCubic
        }
    }

    // 1 px top highlight, same film as the shell panels.
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        radius: parent.radius
        color: Qt.rgba(1, 1, 1, 0.06)
    }

    Column {
        anchors.centerIn: parent
        anchors.horizontalCenterOffset: 0
        width: parent.width - 16
        spacing: Theme.space1

        Text {
            width: parent.width
            text: root.label
            color: root.ink
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            font.weight: Font.DemiBold
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideRight
            wrapMode: Text.NoWrap
        }

        Text {
            width: parent.width
            text: root.soundName !== "" ? root.soundName : "no sound set"
            color: root.subInk
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            horizontalAlignment: Text.AlignHCenter
            elide: Text.ElideRight
        }
    }

    // Keyboard hint: the chord the shell will register on the pad.
    Rectangle {
        visible: root.hotkey !== ""
        anchors.top: parent.top
        anchors.right: parent.right
        anchors.margins: 4
        height: Theme.scaled(14)
        width: hotkeyText.implicitWidth + 8
        radius: 3
        color: Qt.rgba(0, 0, 0, 0.28)
        border.width: 1
        border.color: Qt.rgba(1, 1, 1, 0.12)

        Text {
            id: hotkeyText
            anchors.centerIn: parent
            text: root.hotkey
            color: "#ffffff"
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 0.2
        }
    }

    // Edit affordance while the panel is in edit mode.
    Rectangle {
        visible: root.editMode
        anchors.top: parent.top
        anchors.left: parent.left
        anchors.margins: 4
        height: Theme.scaled(14)
        width: Theme.scaled(16)
        radius: 3
        color: Qt.rgba(0, 0, 0, 0.28)

        Text {
            anchors.centerIn: parent
            text: "✎"
            color: "#ffffff"
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
        }
    }

    // Three little bars while the sound is playing.
    Row {
        visible: root.active
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 5
        spacing: Theme.space1

        Repeater {
            model: 3

            Rectangle {
                id: bar
                width: 2
                height: 4
                radius: 1
                color: root.active ? Theme.ok : root.subInk

                SequentialAnimation {
                    running: root.active && !Theme.reduceMotion
                    loops: Animation.Infinite
                    NumberAnimation {
                        target: bar
                        property: "height"
                        from: 4
                        to: 9
                        duration: 260 + index * 70
                        easing.type: Easing.InOutSine
                    }
                    NumberAnimation {
                        target: bar
                        property: "height"
                        from: 9
                        to: 4
                        duration: 260 + index * 70
                        easing.type: Easing.InOutSine
                    }
                }
            }
        }
    }

    HoverHandler {
        id: hover
    }

    MouseArea {
        id: pointer
        anchors.fill: parent
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor

        onPressed: function (mouse) {
            if (mouse.button === Qt.RightButton) {
                const p = mapToItem(null, mouse.x, mouse.y);
                root.contextRequested(root.padId, p.x, p.y);
                return;
            }
            root.forceActiveFocus();
            root.beginPress();
        }
        onReleased: root.endPress()
        onCanceled: root.endPress()
        onDoubleClicked: root.editRequested(root.padId)
    }

    Timer {
        id: flashTimer
        interval: 120
        repeat: false
        onTriggered: root.pressedFlash = false
    }

    Timer {
        id: accessReleaseTimer
        interval: 400
        repeat: false
        onTriggered: root.endPress()
    }

    Keys.onPressed: function (event) {
        if (event.key === Qt.Key_Space || event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            root.beginPress();
            event.accepted = true;
        } else if (event.key === Qt.Key_Left || event.key === Qt.Key_Right
                   || event.key === Qt.Key_Up || event.key === Qt.Key_Down
                   || event.key === Qt.Key_Home || event.key === Qt.Key_End) {
            root.navigate(event.key);
            event.accepted = true;
        }
    }
    Keys.onReleased: function (event) {
        if (event.key === Qt.Key_Space || event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            root.endPress();
            event.accepted = true;
        }
    }

    Accessible.role: Accessible.Button
    Accessible.name: root.label
    Accessible.description: (root.soundName !== "" ? root.soundName : "No sound") + " · " + root.holdMode + (root.hotkey !== "" ? " · " + root.hotkey : "")
    Accessible.pressed: root.active
    Accessible.onPressAction: {
        root.beginPress();
        if (root.momentary)
            accessReleaseTimer.restart();
    }

    ToolTip.visible: hover.hovered && !pointer.pressed
    ToolTip.delay: 500
    ToolTip.text: root.label + "\n" + (root.soundName !== "" ? root.soundName : "No sound set") + "\nHold: " + root.holdMode + (root.holdMode !== "momentary" ? " · retrigger: " + root.retrigger : "") + "\nSlot " + root.soundSlot + (root.hotkey !== "" ? " · " + root.hotkey : "")
}
