import QtQuick
import QtQuick.Controls

// One Ferrous slider (§3.6/§4 C10) — one fader language for both orientations.
//
// Horizontal is the form slider (4 px well, 10 × 14 cap); vertical is the mixer
// fader (10 px well, 20 × 10 cap with a grip line). Both are the kit's rounded
// key over a dark well, not the old white puck vs 20 × 9 rect pair that
// docs/UI-REFRESH.md flagged as "two fader languages". Radius is the kit's
// "bars" rung (2) for the well and the fill and radiusBadge for the cap, so the
// caps still follow the theme (ui-mixer-obs.html `.vol`).
//
// The value model is untouched and ballistics-free: from / to / value /
// stepSize / snapMode / orientation behave exactly as QQuickSlider says,
// visualPosition still drives the fill, nothing animates the value (the 20 ms
// fader ramp and the 250 ms mute fade live in mixerbridge, not here), and the
// handle geometry is the 1.1.x expression so a fader cannot drift.
//
// States: rest / hover (cap +4.5 % white, accent edge) / pressed (accent cap,
// fill at full accent, no value animation) / focus (2 px accent ring, keyboard
// only, flush on the cap so a 20 px key in a 26 px column cannot clip) /
// disabled (40 %). `dimmed` greys the fill for a muted strip or an unavailable
// master — it does not move the handle.
//
// The public surface is unchanged: Slider plus `dimmed`, and the same
// implicitWidth / implicitHeight (26 × 120 vertical, 120 × 20 horizontal) that
// ChannelStrip, MixerPanel, ParamRow, TransformRow, PadEditor, SetupDialog and
// Vst3Panel size against.
Slider {
    id: control

    // Fill goes faint (a muted strip, an unavailable master).
    property bool dimmed: false

    hoverEnabled: true
    implicitWidth: vertical ? 26 : 120
    implicitHeight: vertical ? 120 : 20
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    background: Rectangle {
        // A well, not a strip of surface: the kit's track is darker than the
        // panel, which is what makes the fill read as "lit".
        readonly property int thickness: control.vertical ? 10 : 4
        x: control.vertical ? (control.width - thickness) / 2 : control.leftPadding
        y: control.vertical ? control.topPadding : (control.height - thickness) / 2
        width: control.vertical ? thickness : control.availableWidth
        height: control.vertical ? control.availableHeight : thickness
        radius: 2
        color: Theme.bg

        Rectangle {
            x: 0
            y: control.vertical ? control.visualPosition * parent.height : 0
            width: control.vertical ? parent.width
                                    : control.visualPosition * parent.width
            height: control.vertical ? parent.height - y : parent.height
            radius: 2
            // Muted freezes at the faint fill; dragging lifts it to full accent
            // so the fader says "you are moving this one".
            color: control.dimmed ? Theme.faint
                                  : control.pressed ? Theme.accent : Theme.accentDim
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }
    }

    handle: Rectangle {
        id: cap

        // Cap face: the raised-surface token (surface + 8 % white), which is
        // the kit's `.vol .knob` grey without its gradient — the GPU budget
        // does not pay for a 2 px ramp.
        readonly property color face: Theme.hoverSurface

        x: control.vertical ? control.leftPadding + (control.availableWidth - width) / 2
                            : control.leftPadding + control.visualPosition
                              * (control.availableWidth - width)
        y: control.vertical ? control.topPadding + control.visualPosition
                              * (control.availableHeight - height)
                            : control.topPadding + (control.availableHeight - height) / 2
        implicitWidth: control.vertical ? 20 : 10
        implicitHeight: control.vertical ? 10 : 14
        radius: Theme.radiusBadge
        color: control.pressed ? Theme.accent
                               : control.hovered
                                 ? Theme.lerp(cap.face, Qt.rgba(1, 1, 1, 1), 0.045)
                                 : cap.face
        border.width: Theme.borderWidth
        border.color: (control.hovered || control.pressed) ? Theme.accent : Theme.border
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }

        // Grip line: the vertical fader reads as a key you can grab, not a puck.
        Rectangle {
            visible: control.vertical
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.verticalCenter: parent.verticalCenter
            width: 8
            height: 1
            color: control.pressed ? Theme.accentInk : Theme.muted
        }

        // 2 px accent ring, keyboard only. It is flush with the cap rather than
        // offset by 2 px: a 20 × 10 key centred in a 26 px column has 3 px on
        // each side, so an offset ring would be clipped by the mixer dock.
        Rectangle {
            anchors.fill: parent
            anchors.margins: -Theme.focusWidth
            radius: parent.radius + Theme.focusWidth
            color: "transparent"
            border.width: Theme.focusWidth
            border.color: Theme.accent
            visible: control.visualFocus
        }
    }
}
