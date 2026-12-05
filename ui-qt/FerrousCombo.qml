import QtQuick
import QtQuick.Controls

// One Ferrous combo box (§4 C02/C11): the same 28 px surface as FerrousField,
// an MDL2 chevron instead of the stock indicator, and a tokenised popup
// (popupFill, radiusControl, 1 px border, 28 px rows). Used by Settings, the
// transition picker and every panel so a dropdown is no longer a stock control.
//
// States (docs/UI-REFRESH.md §3.6): rest / hover (hoverBorder) / pressed while
// the popup is open (pressed fill) / focus (2 px accent ring) / invalid (2 px
// warn ring) / disabled (disabledOpacity).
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

    implicitHeight: compact ? Theme.controlSm : Theme.controlMd
    opacity: enabled ? 1.0 : Theme.disabledOpacity
    font.family: Theme.uiFont
    font.pixelSize: Theme.fontBody
    leftPadding: Theme.space3
    rightPadding: Theme.space3

    HoverHandler { id: hover }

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
        color: control.down ? Theme.pressed : control.fill
        radius: Theme.radiusControl
        border.width: (control.activeFocus || control.invalid) ? Theme.focusWidth
                                                               : Theme.borderWidth
        border.color: control.invalid ? Theme.warn
                                       : control.activeFocus ? Theme.accent
                                                             : hover.hovered ? Theme.hoverBorder
                                                                             : Theme.border
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }

    popup: Popup {
        y: control.height + Theme.space1
        width: control.width
        implicitHeight: Math.min(contentItem.implicitHeight + Theme.space2, 260)
        padding: Theme.space1

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusControl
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
        height: Theme.controlMd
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
            radius: Theme.radiusXs
            color: row.highlighted ? Theme.hover
                                   : row.down ? Theme.pressed : "transparent"
        }
    }
}
