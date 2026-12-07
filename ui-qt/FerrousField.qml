import QtQuick
import QtQuick.Controls

// One Ferrous text field: 28 px high (24 px compact), the `fill` surface, a
// 1 px border and the UI kit's state model (docs/mockups/ui-kit.html "Focus"
// and "Number field" cells, docs/mockups/README.md "State"):
//
//   rest      fill, 1 px border
//   hover     fill + 4.5 % white, hoverBorder (90 ms)
//   focus     2 px accent border, keyboard only (`keyboardFocus`)
//   invalid   2 px red border (wins over focus); the message line is the row's,
//             see the note above `invalid`
//   disabled  40 % opacity, hover ignored
//
// A text field has no pressed state and no offset ring: the kit draws a focused
// field as the accent border plus a soft 2 px accent shadow on the edge
// (ui-kit.html "Field focused"), unlike a button's outline with a 2 px offset.
// The ring lives on the anchored background, so it never changes layout.
//
// Combos use FerrousCombo for the same surface recipe; this is the single-line
// text/path/number field so Settings rows and dialogs stop inventing one.
//
// `invalid` is a border only. The kit pairs it with a red message line, and that
// line is drawn by the row that owns the label (`SettingsField.localError`,
// `FilterParamRow.qml:390`), because this is a TextField: a message slot inside
// it would either change `implicitHeight` and move every measured form row, or
// paint outside its bounds over the next row.
TextField {
    id: control

    property bool invalid: false
    // 24 px rows (dense lists, dock cards) instead of 28 px.
    property bool compact: false
    // Fill behind the text. Fields sit on different containers (panel, card,
    // glass film); the call site names the one that gives the field contrast.
    property color fill: Theme.mockWell
    // Cell embedded in a control that draws its own surface and ring (drag
    // spin, colour channel cell): no fill, no border, no ring here.
    property bool bare: false

    // Keyboard focus only, as the kit asks ("mouse clicks do not draw a ring;
    // Tab always does"). TextField is a TextInput, not a Control — on 6.8.3 it
    // has no `visualFocus` at all (`field.visualFocus` is undefined, checked in
    // qml.exe), so the reason the field gained focus is used instead: anything
    // but a click (Tab, Backtab, a shortcut, a dialog's forceActiveFocus) rings
    // it, and a click or a window re-activation does not. The caret still marks
    // a clicked field.
    readonly property bool keyboardFocus: control.activeFocus
        && control.focusReason !== Qt.MouseFocusReason
        && control.focusReason !== Qt.ActiveWindowFocusReason

    // White at `t` laid over `c`, keeping c's own alpha: the kit's hover is an
    // overlay, not a second fill.
    function lift(c, t) {
        return Qt.rgba(c.r + (1 - c.r) * t,
                       c.g + (1 - c.g) * t,
                       c.b + (1 - c.b) * t,
                       c.a)
    }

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
        color: hover.hovered && control.enabled ? control.lift(control.fill, 0.045)
                                                : control.fill
        radius: Theme.radius6
        border.width: (control.keyboardFocus || control.invalid) ? Theme.focusWidth
                                                                 : Theme.borderWidth
        // Invalid is amber (Theme.warn), never the on-air red. The resting and
        // hover edges clear the 3:1 non-text bar (WCAG 1.4.11): the plain
        // `border` was 1.31:1 on the panel.
        border.color: control.invalid ? Theme.warn
                                       : control.keyboardFocus ? Theme.accent
                                                               : hover.hovered ? Theme.fieldEdgeHover
                                                                               : Theme.fieldEdge
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
