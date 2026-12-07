import QtQuick
import QtQuick.Controls

// One Ferrous checkbox — the kit's checkbox key, never a switch
// (docs/mockups/ui-switches.html: an output is *armed* with a tally key, a
// preference is a checkbox; this file is only ever the latter, and the tally
// key is a separate component that does not exist yet).
//
// What is drawn: a 13 px well with a 1 px border that fills with the accent and
// an accentInk tick when checked — the kit's `.chk` from
// docs/mockups/ui-firstrun.html — with the label to the right. The whole row is
// the hit target, so the 13 px box is small on purpose; the kit's checkbox has
// never been an 18 px block and the box must not read as a key.
//
// States (docs/mockups/README.md "State"): rest / hover (+4.5 % white over the
// box's own base) / pressed (fill −8 % brightness, key 1 px down) / focus (2 px
// accent ring, 2 px offset, keyboard only) / invalid (2 px warn border) /
// disabled (40 %, no hover).
//
// The public surface is unchanged from the 1.1.x component: CheckBox (checked,
// text, toggled, clicked, down, hovered, visualFocus, padding, font) plus
// `invalid`, `implicitHeight`, `spacing` and the token font. Nothing else was
// added at the root — the kit constants live on the indicator, where a call
// site cannot depend on them by accident.
CheckBox {
    id: control

    // Marks the box in the warn colour (a required acknowledgement not given).
    property bool invalid: false

    implicitHeight: Theme.controlSm
    spacing: Theme.space3
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    hoverEnabled: true
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    indicator: Rectangle {
        // The kit's key: 13 px outer (ui-firstrun.html `.chk`), 9 px tick.
        readonly property int box: 13
        readonly property color well: Theme.bg
        readonly property color lift: Theme.lerp(well, Qt.rgba(1, 1, 1, 1), 0.045)

        implicitWidth: box
        implicitHeight: box
        x: control.leftPadding
        // Press translates the key 1 px down (the kit's press step). The row
        // itself does not move, so nothing below it reflows.
        y: control.topPadding + (control.availableHeight - height) / 2
           + (control.down ? 1 : 0)
        radius: Theme.radiusBadge
        color: control.checked
               ? (control.down ? Qt.darker(Theme.accent, 1.08)
                               : control.hovered
                                 ? Theme.lerp(Theme.accent, Qt.rgba(1, 1, 1, 1), 0.045)
                                 : Theme.accent)
               : (control.hovered ? lift : well)
        // Invalid wins the border: at 13 px a 2 px warn edge is the only way the
        // state is legible without relying on colour alone.
        border.width: control.invalid ? Theme.focusWidth : Theme.borderWidth
        border.color: control.invalid ? Theme.warn
                     : control.checked ? Theme.accent
                     : control.hovered ? Theme.hoverBorder
                     : Theme.border
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }

        Icon {
            anchors.centerIn: parent
            visible: control.checked
            name: "check"                       // ui-qt/icons: the kit's tick
            color: Theme.accentInk
            // The sheet tick is drawn on a 24 px grid with its ink inset, so the
            // ladder's smallest rung (12) keeps the mark inside the 13 px box —
            // the 9 px MDL2 glyph it replaces was the same visual weight.
            size: Theme.iconSm
            tinted: true
        }

        // Keyboard ring: 2 px accent, 2 px offset, drawn as a child of the
        // indicator so the box never moves and no layout changes width.
        Rectangle {
            anchors.fill: parent
            anchors.margins: -(Theme.focusWidth + Theme.space1)
            radius: parent.radius + Theme.focusWidth + Theme.space1
            color: "transparent"
            border.width: Theme.focusWidth
            border.color: Theme.accent
            visible: control.visualFocus
        }
    }

    contentItem: Text {
        leftPadding: control.indicator.width + control.spacing
        text: control.text
        color: control.enabled ? (control.checked ? Theme.text : Theme.muted)
                               : Theme.disabledText
        font: control.font
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
    }
}
