import QtQuick
import QtQuick.Controls

// One Ferrous text field (docs/UI-REFRESH.md §4 C02/C11): 28 px high, surface
// fill, radiusControl, 1 px border and a 2 px accent ring on keyboard focus.
// The ring is drawn on the anchored background, so it never changes layout.
//
// Combos use FerrousCombo for the same surface recipe; this is the single-line
// text/path/number field so Settings rows and dialogs stop inventing one.
//
// States (docs/UI-REFRESH.md §3.6): rest / hover (hoverBorder) / focus (2 px
// accent ring) / invalid (2 px warn ring, so error never relies on colour
// alone) / disabled (disabledOpacity). A text field has no pressed state.
TextField {
    id: control

    property bool invalid: false
    // 24 px rows (dense lists, dock cards) instead of 28 px.
    property bool compact: false
    // Fill behind the text. Fields sit on different containers (panel, card,
    // glass film); the call site names the one that gives the field contrast.
    property color fill: Theme.surface
    // Cell embedded in a control that draws its own surface and ring (drag
    // spin, colour channel cell): no fill, no border, no ring here.
    property bool bare: false

    implicitHeight: compact ? Theme.controlSm : Theme.controlMd
    selectByMouse: true
    color: Theme.text
    placeholderTextColor: Theme.faint
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    leftPadding: Theme.space3
    rightPadding: Theme.space3
    topPadding: 0
    bottomPadding: 0
    opacity: enabled ? 1.0 : Theme.disabledOpacity

    // A field with no label of its own is still announced by its hint.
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
