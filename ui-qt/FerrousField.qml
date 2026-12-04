import QtQuick
import QtQuick.Controls

// One Ferrous text field (docs/UI-REFRESH.md §4 C02/C11): 28 px high, surface
// fill, radiusControl, 1 px border and a 2 px accent ring on keyboard focus.
// The ring is drawn on the anchored background, so it never changes layout.
//
// Combos use FerrousCombo for the same surface recipe; this is the single-line
// text/path/number field so Settings rows and dialogs stop inventing one.
TextField {
    id: control

    property bool invalid: false

    implicitHeight: Theme.controlMd
    selectByMouse: true
    color: Theme.text
    placeholderTextColor: Theme.faint
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    leftPadding: Theme.space3
    rightPadding: Theme.space3
    topPadding: 0
    bottomPadding: 0

    HoverHandler { id: hover }

    background: Rectangle {
        color: Theme.surface
        radius: Theme.radiusControl
        border.width: control.activeFocus ? Theme.focusWidth : Theme.borderWidth
        border.color: control.invalid ? Theme.warn
                                       : control.activeFocus ? Theme.accent
                                                             : hover.hovered ? Theme.hoverBorder
                                                                             : Theme.border
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
