import QtQuick
import QtQuick.Controls

// One Ferrous combo box: the same 28 px surface as FerrousField, an MDL2
// chevron instead of the stock indicator, and a tokenised popup (popupFill,
// radiusSm, 1 px border, 28 px rows / 24 px when compact). Used by Settings,
// the transition picker and every panel so a dropdown is no longer a stock
// control.
//
// States, as FerrousField (docs/mockups/ui-kit.html "Focus" cell,
// docs/mockups/README.md "State"):
//
//   rest      fill, 1 px border, muted chevron
//   hover     fill + 4.5 % white, hoverBorder (90 ms)
//   pressed   fill at -8 % brightness while the popup is open
//   focus     2 px accent border, keyboard only (visualFocus)
//   invalid   2 px red border (wins over focus)
//   disabled  40 % opacity, hover ignored
//
// The popup is a menu, not a control: rows hover to accentSoft and the open
// panel is popupFill with a 1 px border (ui-kit.html "Context menu"). No
// shadow: a popup shadow is an extra blended pass and this dock-level popup has
// never drawn one (docs/GPU-BUDGET.md).
//
// `editable: true` keeps the stock contract (editText, accepted(), activated()):
// the content item is always a TextField, exactly as the Basic style does it,
// and is read-only unless the combo is editable.
ComboBox {
    id: control

    property bool invalid: false
    // 24 px rows (dense lists, dock cards) instead of 28 px.
    property bool compact: false
    // Fill behind the closed control; see FerrousField.fill.
    property color fill: Theme.surface
    // True while displayText is a hint ("Choose…") rather than a value.
    property bool placeholder: false

    // White at `t` laid over `c`, keeping c's own alpha: the kit's hover is an
    // overlay, not a second fill.
    function lift(c, t) {
        return Qt.rgba(c.r + (1 - c.r) * t,
                       c.g + (1 - c.g) * t,
                       c.b + (1 - c.b) * t,
                       c.a)
    }

    implicitHeight: compact ? Theme.controlSm : Theme.controlMd
    opacity: enabled ? 1.0 : Theme.disabledOpacity
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    leftPadding: Theme.space3
    rightPadding: Theme.space3

    HoverHandler { id: hover; enabled: control.enabled }

    indicator: Text {
        x: control.width - width - Theme.space3
        y: (control.height - height) / 2
        text: "\uE70D"                          // Segoe MDL2 Assets: ChevronDown
        color: control.enabled ? Theme.muted : Theme.disabledText
        font.family: Theme.iconFont
        font.pixelSize: Theme.iconSm
    }

    contentItem: TextField {
        leftPadding: Theme.space3
        rightPadding: Theme.space5
        topPadding: 0
        bottomPadding: 0
        text: control.editable ? control.editText : control.displayText
        enabled: control.editable
        autoScroll: control.editable
        readOnly: control.down
        inputMethodHints: control.inputMethodHints
        validator: control.validator
        selectByMouse: control.selectTextByMouse
        color: control.enabled ? (control.placeholder && !control.editable ? Theme.faint
                                                                            : Theme.text)
                               : Theme.disabledText
        selectionColor: Theme.accent
        selectedTextColor: Theme.accentInk
        font: control.font
        verticalAlignment: Text.AlignVCenter
        background: null
    }

    background: Rectangle {
        color: {
            if (!control.enabled)
                return control.fill;
            if (control.down)
                return Theme.shade(control.fill, 0.92);
            if (hover.hovered)
                return control.lift(control.fill, 0.045);
            return control.fill;
        }
        radius: Theme.radiusSm
        border.width: (control.visualFocus || control.invalid) ? Theme.focusWidth
                                                               : Theme.borderWidth
        // Same edge as FerrousField (3:1 boundary); invalid is amber, not on-air red.
        border.color: control.invalid ? Theme.warn
                                       : control.visualFocus ? Theme.accent
                                                             : (hover.hovered || control.down)
                                                               ? Theme.fieldEdgeHover
                                                               : Theme.fieldEdge
        Behavior on color { ColorAnimation { duration: Theme.animMs; easing.type: Easing.OutCubic } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }

    popup: Popup {
        y: control.height + Theme.space1
        width: control.width
        implicitHeight: Math.min(contentItem.implicitHeight + Theme.space2, 260)
        padding: Theme.space1

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusSm
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        contentItem: ListView {
            clip: true
            implicitHeight: contentHeight
            model: control.popup.visible ? control.delegateModel : null
            currentIndex: control.highlightedIndex
            boundsBehavior: Flickable.StopAtBounds
        }
    }

    delegate: ItemDelegate {
        id: row

        required property int index
        required property var modelData

        width: control.width - Theme.space1 * 2
        height: control.compact ? Theme.controlSm : Theme.controlMd
        highlighted: control.highlightedIndex === index

        contentItem: Text {
            leftPadding: Theme.space3
            rightPadding: Theme.space3
            text: control.textRole !== "" && row.modelData !== undefined
                  && row.modelData[control.textRole] !== undefined
                  ? row.modelData[control.textRole]
                  : (row.modelData !== undefined ? row.modelData : "")
            color: Theme.text
            font: control.font
            verticalAlignment: Text.AlignVCenter
            elide: Text.ElideRight
        }

        background: Rectangle {
            // Menu rows: accentSoft on the highlighted row (ui-kit "Context
            // menu"), the pressed fill while the pointer is down.
            radius: Theme.radiusSm
            color: row.highlighted ? Theme.accentSoft
                                   : row.down ? Theme.pressed : "transparent"
        }
    }
}
