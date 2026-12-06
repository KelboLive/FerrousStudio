import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// 30 px panel action rail (docs/UI-REFRESH.md §4 C03).
//
// KDDW owns the 30 px dock title bar and it cannot be restyled from our QML, so
// the panel does not repeat its own name. This rail is the one header a dock
// guest has: an optional fact on the left, then the panel actions and a ⋯ menu
// that exposes Float/Close to the keyboard (KDDW 2.5.1's title-bar buttons are
// mouse-only).
//
// The top rule becomes the 2 px accent marker when this panel is the current
// tab (dockActive), which is the "current tab" signal the stock title bar does
// not draw.
Rectangle {
    id: rail

    // Left-hand fact, sentence case: "3 scenes", "2 sources · Main Scene", "".
    property string label: ""
    property string detail: ""

    // Current tab / focused dock: 2 px accent line instead of the hairline.
    property bool active: false

    property bool showAdd: false
    property bool showRemove: false
    property bool showEdit: false
    // The ⋯ menu (Float / Close). Off by default now: the dock title bar (FerrousTitleBar.qml)
    // carries Float and Close as named, Tab-focusable keys, so a second route on every rail is
    // a second header row for nothing. A panel can still ask for it.
    property bool showMenu: false
    property bool addEnabled: true
    property bool removeEnabled: true
    property bool editEnabled: true
    property string addTooltip: qsTr("Add")
    property string removeTooltip: qsTr("Remove")
    property string editTooltip: qsTr("Rename")
    // The edit slot is a pencil for rename and a gear for "options" actions.
    property string editGlyph: "\uE70F"
    property string addAccessibleName: addTooltip
    property string removeAccessibleName: removeTooltip
    property string editAccessibleName: editTooltip

    signal addRequested()
    signal removeRequested()
    signal editRequested()
    signal floatRequested()
    signal closeRequested()

    // The kit's dock header is 30 px (docs/mockups/ui-studio-v4.html ".dockh"): a 1 px rule under
    // it separates the header from the body, and the top rule is the current-tab marker.
    // A rail with actions is the 30 px header row of the kit. A rail that only states a fact
    // ("Live  Main Scene") is a 24 px strip, so the title bar above it plus the strip cost one
    // row and a half, not two.
    readonly property bool hasActions: showAdd || showRemove || showEdit || showMenu
    implicitHeight: hasActions ? Theme.rowDock : Theme.scaled(24)
    color: "transparent"

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.dividerWidth
        color: Theme.lineSoft
    }

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: rail.active ? Theme.focusWidth : Theme.dividerWidth
        color: rail.active ? Theme.accent : Theme.lineSoft
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space3
        spacing: Theme.space2

        Text {
            text: rail.label
            visible: text !== ""
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            elide: Text.ElideRight
            Layout.maximumWidth: rail.width * 0.5
        }

        Text {
            text: rail.detail
            visible: text !== ""
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.fillWidth: true
            Layout.maximumWidth: rail.width * 0.6
        }

        Item { Layout.fillWidth: true }

        FerrousButton {
            visible: rail.showAdd
            iconOnly: true
            glyph: "\uE710"
            enabled: rail.addEnabled
            Accessible.name: rail.addAccessibleName
            ToolTip.visible: hovered
            ToolTip.text: rail.addTooltip
            ToolTip.delay: 400
            onClicked: rail.addRequested()
        }

        FerrousButton {
            visible: rail.showRemove
            iconOnly: true
            glyph: "\uE738"
            enabled: rail.removeEnabled
            Accessible.name: rail.removeAccessibleName
            ToolTip.visible: hovered
            ToolTip.text: rail.removeTooltip
            ToolTip.delay: 400
            onClicked: rail.removeRequested()
        }

        FerrousButton {
            visible: rail.showEdit
            iconOnly: true
            glyph: rail.editGlyph
            enabled: rail.editEnabled
            Accessible.name: rail.editAccessibleName
            ToolTip.visible: hovered
            ToolTip.text: rail.editTooltip
            ToolTip.delay: 400
            onClicked: rail.editRequested()
        }

        FerrousButton {
            id: moreButton
            visible: rail.showMenu
            iconOnly: true
            glyph: "\uE712"
            Accessible.name: qsTr("Panel menu")
            Accessible.description: qsTr("Float or close this panel")
            ToolTip.visible: hovered
            ToolTip.text: qsTr("Float or close this panel")
            ToolTip.delay: 400
            onClicked: panelMenu.open()
        }
    }

    FerrousMenu {
        id: panelMenu
        parent: moreButton
        x: moreButton.width - width
        y: moreButton.height + Theme.space1
        width: Theme.scaled(220)

        FerrousMenuItem {
            text: qsTr("Float panel")
            hint: "Ctrl+Shift+W"
            onTriggered: rail.floatRequested()
        }

        FerrousMenuItem {
            text: qsTr("Close panel")
            hint: "Ctrl+W"
            onTriggered: rail.closeRequested()
        }
    }
}
