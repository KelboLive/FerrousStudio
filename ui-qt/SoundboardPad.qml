import QtQuick
import QtQuick.Controls
import FerrousShell

// One Soundboard pad (docs/mockups/ui-editing-docks.html, section 3).
//
// Three legible states, encoded the way the kit encodes state — ring, dot and
// waveform, not a coloured fill:
//
//   grey  idle     1 px lineSoft ring, faint dot, faint waveform, faint key
//   green playing  Theme.ok ring, ok dot, lit waveform, ok key, 2 px activity line
//   amber held     Theme.warn ring, warn dot, warn waveform, warn key
//
// "Held" is the momentary gate (finger or key down). A latch/toggle pad that is
// sounding stays green even while the pointer is on it, so the amber state only
// ever means "this pad is gated open right now".
//
// A custom pad colour (`padColor`) is identity, not state: it is a 16 % wash on
// the fill and the state colours above still win, so a red pad that is playing
// reads green. Nothing a user has to read is tinted by the pad colour.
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
//
// Waveform: static. The pad model carries no samples, so `barFactor()` is a
// deterministic placeholder shape (documented below), never a spectrum and
// never animated — the old three-bar ripple was an infinite animation while a
// pad played, which the kit forbids (GPU-BUDGET: no idle/ambient work).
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
    property bool pressedFlash: false
    // Why this pad cannot sound right now (empty when playback is available). Set by the panel
    // when the SoundboardStore reports the engine or its ABI missing; it appears in the tooltip
    // and the accessible description and changes no layout.
    property string unavailableReason: ""

    readonly property bool momentary: holdMode === "momentary"
    readonly property bool toggle: holdMode === "toggle"
    readonly property bool active: playing || (momentary && held) || pressedFlash

    // Gate first: a momentary pad that is down is amber even though its voice is
    // also playing. Everything else that sounds is green.
    readonly property bool gate: momentary && held
    readonly property bool sounding: playing && !root.gate
    // Ring and dot colour; idle is the hairline, not a state colour.
    readonly property color stateColor: root.gate ? Theme.warn
                                     : root.sounding ? Theme.ok
                                                     : Theme.lineSoft
    // Waveform and key colour; idle waveforms sit at 55 % of `faint`.
    readonly property color heatColor: root.gate ? Theme.warn
                                    : root.sounding ? Theme.ok
                                                    : Theme.faint

    signal triggered(string padId, string holdMode)
    signal released(string padId)
    signal editRequested(string padId)
    signal contextRequested(string padId, real sceneX, real sceneY)
    // Arrow/Home/End: ask the grid to move the keyboard to the neighbouring pad (Qt.Key_*).
    signal navigate(int key)

    // Roving focus (docs/A11Y-GAPS.md §2): the grid is ONE Tab stop. The panel names the pad
    // that is reachable with Tab (`rovingIndex`); the arrow keys move between the rest, so a
    // board of eight pads is not eight stops in the focus chain.
    property bool tabStop: true

    // theme.rs uses linear_multiply(0.55) for a custom pad colour.
    readonly property color baseColor: hasCustomColor ? Qt.rgba(padColor.r * 0.55, padColor.g * 0.55, padColor.b * 0.55, 1) : Theme.surface
    // Identity wash over the pad surface, kept low so an idle pad still reads
    // grey: the pad's colour must never be mistaken for a state. Kept as a
    // property because the shipped file exposed `baseColor`/`fillColor`; the
    // fill is now always a dark surface so `ink` is the shell text token rather
    // than inkOn(fillColor).
    readonly property color tinted: Theme.lerp(Theme.surface, Qt.rgba(padColor.r, padColor.g, padColor.b, 1), hasCustomColor ? 0.08 : 0.0)
    readonly property color fillColor: hover.hovered ? Theme.lerp(tinted, Qt.rgba(1, 1, 1, 1), 0.045)
                                    : pointer.pressed ? Theme.shade(tinted, 0.92)
                                    : tinted
    readonly property color ink: Theme.text
    readonly property color subInk: Theme.faint

    // ------------------------------------------------------------- pad geometry
    // A cell is 96-150 px wide but only 44-64 px high (the panel's published
    // padMinHeight/padMaxHeight), so the mockup's square pad is compressed: the
    // waveform is a band between the dot row and the two text lines. Below
    // 56 px the dot row is dropped, below 46 px the hotkey line (the tooltip and
    // the editor still carry both facts).
    readonly property int inset: 5
    readonly property int nameLineHeight: 16
    readonly property int keyLineHeight: 13
    readonly property bool showDotRow: height >= 56
    readonly property bool showKeyLine: height >= 46
    readonly property int nameY: Math.max(0, height - inset - nameLineHeight - (showKeyLine ? keyLineHeight : 0))
    readonly property int keyY: height - inset - keyLineHeight
    readonly property int waveTop: showDotRow ? inset + 9 : inset
    readonly property int waveBottom: Math.max(waveTop + 3, nameY - 3)

    // One bar per ~7 px, capped so a very wide cell does not spawn 60 items.
    // The bars share the band's width so the waveform fills the pad at any size.
    readonly property int barCount: Math.max(6, Math.min(26, Math.floor(width / 7)))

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

    // ------------------------------------------------------------ placeholder
    // FNV-1a over the pad id + sound name: the same pad always draws the same
    // profile, and two pads never look identical by accident.
    readonly property int waveSeed: {
        const s = "" + root.padId + "|" + root.soundName;
        let h = 2166136261;
        for (let i = 0; i < s.length; ++i) {
            h ^= s.charCodeAt(i);
            h = (h * 16777619) >>> 0;
        }
        return h >>> 0;
    }

    // NOT a spectrum and not the file's peaks: the pad model stores a sound name,
    // no samples and no duration, so this is a shaped placeholder (0.22 .. 0.94)
    // — a pseudo-random envelope that reads as audio without claiming to be it.
    // Swap it for real peaks when the audio backend publishes them.
    function barFactor(i) {
        let x = (root.waveSeed + i * 2654435761) >>> 0;
        x = (x * 1664525 + 1013904223) >>> 0;
        x = (x * 1664525 + 1013904223) >>> 0;
        const noise = (x % 1000) / 1000;
        const envelope = Math.sin(((i + 0.5) / Math.max(1, root.barCount)) * Math.PI);
        return 0.22 + noise * 0.38 + envelope * 0.34;
    }

    color: root.fillColor
    radius: Theme.radiusSm
    border.width: Theme.borderWidth
    border.color: (root.gate || root.sounding) ? root.stateColor
                  : hover.hovered ? Theme.hoverBorder : Theme.lineSoft
    // The kit's press feedback is a 1 px translate / -8 % brightness; the fill
    // takes the brightness and the scale gives the 1 px without moving the cell.
    scale: (pointer.pressed || root.gate) ? 0.985 : 1.0
    opacity: enabled ? 1.0 : Theme.disabledOpacity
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
        color: Qt.rgba(1, 1, 1, 0.04)
    }

    // State dot: the colour repeat for peripheral vision (mockup `.pad .top .d`).
    Rectangle {
        x: root.inset
        y: root.inset
        width: 6
        height: 6
        radius: 3
        visible: root.showDotRow
        color: (root.gate || root.sounding) ? root.stateColor : Theme.faint
        opacity: (root.gate || root.sounding) ? 1.0 : 0.6
    }

    // HOLD word on a gated pad (mockup shows it at the top right).
    Text {
        visible: root.gate && root.showDotRow
        anchors.right: parent.right
        anchors.rightMargin: root.inset
        y: root.inset - 1
        height: 13
        text: "HELD"
        color: Theme.warn
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 0.6
    }

    // Waveform band: one bar per slice of the band, centred on its midline.
    Row {
        id: wave
        x: root.inset
        y: root.waveTop
        width: Math.max(1, root.width - root.inset * 2)
        height: Math.max(3, root.waveBottom - root.waveTop)
        spacing: 1
        clip: true

        readonly property real barWidth: Math.max(1, (width - (root.barCount - 1)) / root.barCount)

        Repeater {
            model: root.barCount

            Item {
                required property int index
                width: wave.barWidth
                height: wave.height

                Rectangle {
                    width: parent.width
                    height: Math.max(2, Math.round(parent.height * root.barFactor(index)))
                    y: Math.round((parent.height - height) / 2)
                    radius: 2
                    color: root.heatColor
                    opacity: (root.gate || root.sounding) ? 1.0 : 0.55
                }
            }
        }
    }

    Text {
        x: root.inset
        y: root.nameY
        width: Math.max(1, root.width - root.inset * 2)
        height: root.nameLineHeight
        text: root.label
        color: root.ink
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontTable
        font.weight: Font.DemiBold
        elide: Text.ElideRight
        wrapMode: Text.NoWrap
        verticalAlignment: Text.AlignVCenter
    }

    // Keyboard hint — the chord the shell registers, verbatim (`1`, `Ctrl+2`).
    Text {
        x: root.inset
        y: root.keyY
        width: Math.max(1, root.width - root.inset * 2)
        height: root.keyLineHeight
        visible: root.showKeyLine
        text: root.hotkey
        color: root.heatColor
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        elide: Text.ElideRight
        wrapMode: Text.NoWrap
        verticalAlignment: Text.AlignVCenter
    }

    // Activity line, the mockup's 38 % bar. A marker, not a position: the model
    // has no duration, so it never grows and never animates.
    Rectangle {
        visible: root.sounding
        anchors.left: parent.left
        anchors.bottom: parent.bottom
        width: Math.round(root.width * 0.38)
        height: 2
        radius: 2
        color: Theme.ok
    }

    // Selection ring (accent) / keyboard focus ring (text), drawn outside the
    // cell so neither changes the layout. `activeFocus`, not `visualFocus`:
    // the pad is a plain Rectangle and `visualFocus` is a Control-only property,
    // so the ring also follows a click — exactly what the shipped pad did.
    Rectangle {
        anchors.fill: parent
        anchors.margins: -Theme.space1
        radius: root.radius + Theme.space1
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: root.selected ? Theme.accent : Theme.text
        visible: root.selected || root.activeFocus
    }

    // Edit affordance while the panel is in edit mode.
    Rectangle {
        visible: root.editMode
        anchors.top: parent.top
        anchors.right: parent.right
        anchors.margins: Theme.space2
        width: 14
        height: 14
        radius: Theme.radiusXs
        color: Qt.rgba(0, 0, 0, 0.28)

        Icon {
            anchors.centerIn: parent
            name: "edit"
            size: Theme.iconSm
            color: Theme.text
            tinted: true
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
            // The pad does not move focus itself: the panel owns the grid geometry.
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
    Accessible.description: (root.soundName !== "" ? root.soundName : "No sound") + " · " + root.holdMode + (root.hotkey !== "" ? " · " + root.hotkey : "") + (root.unavailableReason !== "" ? " · " + root.unavailableReason : "")
    Accessible.pressed: root.active
    Accessible.onPressAction: {
        root.beginPress();
        if (root.momentary)
            accessReleaseTimer.restart();
    }

    FerrousToolTip {
        text: root.label + "\n" + (root.soundName !== "" ? root.soundName : "No sound set") + "\nHold: " + root.holdMode + (root.holdMode !== "momentary" ? " · retrigger: " + root.retrigger : "") + "\nSlot " + root.soundSlot + (root.hotkey !== "" ? " · " + root.hotkey : "") + (root.unavailableReason !== "" ? "\n" + root.unavailableReason : "")
        shown: hover.hovered && !pointer.pressed
        hoverDelay: 500
    }
}
