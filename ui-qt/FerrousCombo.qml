import QtQuick
import QtQuick.Controls

// One Ferrous combo box (§4 C02/C11): the same 28 px surface as FerrousField,
// an MDL2 chevron instead of the stock indicator, and a tokenised popup
// (popupFill, radiusControl, 1 px border, 28 px rows). Used by Settings and the
// transition picker so a dropdown is no longer the one stock control on screen.
ComboBox {
    id: control

    implicitHeight: Theme.controlMd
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

    contentItem: Text {
        leftPadding: Theme.space3
        rightPadding: Theme.space5
        text: control.displayText
        color: control.enabled ? Theme.text : Theme.disabledText
        font: control.font
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
    }

    background: Rectangle {
        color: Theme.surface
        radius: Theme.radiusControl
        border.width: control.activeFocus ? Theme.focusWidth : Theme.borderWidth
        border.color: control.activeFocus ? Theme.accent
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
