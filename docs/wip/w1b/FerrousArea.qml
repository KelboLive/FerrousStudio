import QtQuick
import QtQuick.Controls

// One Ferrous multi-line text area: the FerrousField surface recipe for a
// TextArea (notes, JSON, read-only evidence) — a well fill, radiusControl, a
// 1 px border that becomes the focus ring, and the same invalid and disabled
// states as every other field (docs/mockups/ui-controls-settings.html `.ctl`,
// `.num`; docs/UI-REFRESH.md §3.6).
//
// What changed from the 1.1.x component is the focus ring only: it is the kit's
// 2 px accent ring drawn on the field's own edge (as FerrousField and
// FerrousCombo already do — a field's ring *is* its border, so nothing has to
// be painted outside the item and no padding moves), and it is keyboard only.
// A click that lands the caret shows the caret, not a ring; Tab, Shift-Tab and
// a shortcut do draw it. TextArea has no visualFocus, so the reason comes from
// its own `focusReason` (QtQuick.Templates 2, Qt 6.8).
//
// A read-only area still takes the ring: the ring says where the keyboard is,
// not that the text can be edited. Hover changes the border, never the fill —
// a field that lights up under the pointer reads as a button. A text area has
// no pressed state.
//
// The public surface is unchanged: TextArea (text, placeholderText, readOnly,
// wrapMode, color, font, onTextChanged, onActiveFocusChanged, implicitHeight,
// Layout.*) plus `invalid`, `fill`, `bare`, the token font and the 4 px / 8 px
// paddings.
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
        // Keyboard focus only. TextArea has no visualFocus, so the reason comes
        // from its own `focusReason` (QtQuick.Templates 2, Qt 6.8): pointer and
        // popup focus do not count, Tab / Shift-Tab / a shortcut do. Stated as
        // "anything but a pointer" so that a build which never populates the
        // reason falls back to the 1.1.x behaviour (a ring on any focus) rather
        // than losing the ring for keyboard users.
        readonly property bool keyRing: control.activeFocus
                                        && control.focusReason !== Qt.MouseFocusReason
                                        && control.focusReason !== Qt.WheelFocusReason
                                        && control.focusReason !== Qt.PopupFocusReason

        visible: !control.bare
        color: control.fill
        radius: Theme.radiusControl
        // Invalid wins over focus so an errored field never loses its warn edge
        // while the user is typing in it.
        border.width: (control.invalid || keyRing) ? Theme.focusWidth : Theme.borderWidth
        border.color: control.invalid ? Theme.warn
                                       : keyRing ? Theme.accent
                                       : hover.hovered ? Theme.hoverBorder
                                       : Theme.border
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
