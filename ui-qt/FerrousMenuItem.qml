import QtQuick
import QtQuick.Controls

// Menu row from the kit (docs/mockups/ui-kit.html "Menu"): 30 px, radius 6, optional leading
// check mark for checkable rows, optional right-aligned shortcut hint, hover +4.5 % white,
// keyboard highlight = the 2 px accent bar plus the accent wash. Disabled = 40 % opacity.
//
// It is still a MenuItem, so Menu keeps the keyboard model, mnemonics and Accessible role.
MenuItem {
    id: item

    // Right-aligned hint, e.g. "Ctrl+," (display only; the shortcut itself lives in Main.qml).
    property string hint: ""

    implicitHeight: Theme.rowDock
    implicitWidth: Math.max(Theme.scaled(180),
                            labelText.implicitWidth + hintText.implicitWidth
                            + Theme.space6 + Theme.space7 + Theme.space4)
    leftPadding: Theme.space3
    rightPadding: Theme.space3
    topPadding: 0
    bottomPadding: 0
    hoverEnabled: true
    opacity: enabled ? 1 : Theme.disabledOpacity

    indicator: Text {
        x: Theme.space3
        anchors.verticalCenter: parent.verticalCenter
        visible: item.checkable && item.checked
        text: ""
        color: Theme.accent
        font.family: Theme.iconFont
        font.pixelSize: Theme.iconSm
    }

    contentItem: Item {
        implicitWidth: labelText.implicitWidth + hintText.implicitWidth + Theme.space6
        implicitHeight: Theme.rowDock

        Text {
            id: labelText
            anchors.left: parent.left
            anchors.leftMargin: item.checkable ? Theme.space5 + Theme.space2 : 0
            anchors.right: hintText.visible ? hintText.left : parent.right
            anchors.rightMargin: Theme.space3
            anchors.verticalCenter: parent.verticalCenter
            text: item.text
            color: item.highlighted ? Theme.text : Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            elide: Text.ElideRight
        }

        Text {
            id: hintText
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            visible: item.hint !== ""
            text: item.hint
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
        }
    }

    background: Rectangle {
        radius: Theme.radiusSm
        color: item.highlighted ? Theme.accentSoft
                                : item.hovered ? Theme.hover : "transparent"

        Rectangle {
            visible: item.highlighted
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.topMargin: Theme.space2
            anchors.bottomMargin: Theme.space2
            width: 2
            radius: 1
            color: Theme.accent
        }
    }
}
