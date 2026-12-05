import QtQuick
import QtQuick.Controls

// One Ferrous multi-line text area: the FerrousField surface recipe for a
// TextArea (notes, JSON, read-only evidence). Same states as FerrousField:
// hover border, 2 px accent ring on focus, 2 px warn ring when invalid,
// disabledOpacity when disabled. A read-only area still takes the ring so a
// keyboard user can see where the selection lives.
TextArea {
    id: control

    property bool invalid: false
    property color fill: Theme.surface
    // Inside a container that draws its own surface (a ScrollView card).
    property bool bare: false

    color: Theme.text
    placeholderTextColor: Theme.faint
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    selectByMouse: true
    wrapMode: TextEdit.Wrap
    leftPadding: Theme.space3
    rightPadding: Theme.space3
    topPadding: Theme.space2
    bottomPadding: Theme.space2
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    Accessible.name: placeholderText

    HoverHandler { id: hover; enabled: control.enabled }

    background: Rectangle {
        visible: !control.bare
        color: control.fill
        radius: Theme.radiusControl
        border.width: (control.activeFocus || control.invalid) ? Theme.focusWidth
                                                               : Theme.borderWidth
        border.color: control.invalid ? Theme.warn
                                       : control.activeFocus ? Theme.accent
                                                             : hover.hovered ? Theme.hoverBorder
                                                                             : Theme.border
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
