import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Dock rail — the one header a dock guest draws under KDDW's own 30 px tab bar.
//
// KDDW owns that tab bar and it cannot be restyled from our QML, so the rail
// never repeats the panel's name. It carries what the tab cannot: an optional
// fact on the left ("3 scenes", "Live", "2 sources · Main Scene"), the panel
// actions as 24 px icon buttons with a label in the tooltip and the accessible
// name, and a ⋯ menu that exposes Float/Close to the keyboard (KDDW 2.5.1's
// title-bar buttons are Rectangle+MouseArea, mouse-only).
//
// Wave 2 keeps the rail's shape — 28 px, icon + label actions, the top rule
// that becomes a 2 px accent marker on the current tab — and restyles it with
// the kit. It deliberately does not become a side bar: KDDW's QML frontend has
// no side-bar API and crashes on one (docs/NEXT-AGENT-BRIEF.md, known traps).
//
// The active bar is the frame's own top edge; the 2 px accent is drawn inside
// it (height 2 replaces the 1 px hairline, anchored, so no content moves).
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
    property bool showMenu: true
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

    implicitHeight: Theme.railHeight
    color: "transparent"

    // The rail is a toolbar for a screen reader, and its fact is the name: a
    // dock whose tab says "Sources" should announce "4 sources · Main Scene"
    // when the user lands in it.
    Accessible.role: Accessible.ToolBar
    Accessible.name: rail.label + (rail.detail !== "" ? " · " + rail.detail : "")

    // ----------------------------------------------------------- components
    // One 24 px icon button. The call site supplies the icon, the label that
    // becomes the tooltip and the accessible name; nothing here invents one.
    component RailAction: FerrousButton {
        id: action

        property string tip: ""

        iconOnly: true
        hoverEnabled: true
        Layout.alignment: Qt.AlignVCenter
        Accessible.name: action.tip
        ToolTip.visible: action.hovered
        ToolTip.text: action.tip
        ToolTip.delay: 400
    }

    // The menu frame the panel menu shares with the app bar's overflow
    // (docs/wip/w2/Toolbar.qml). Menu is a Popup and has no `font`; rows inherit
    // QGuiApplication::setFont(12 px Segoe UI) from main.cpp:177-183.
    component MenuFrame: Rectangle {
        color: Theme.popupFill
        radius: Theme.radiusControl
        border.width: Theme.borderWidth
        border.color: Theme.border
    }

    // ----------------------------------------------------------- fact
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
            // The current dock's fact reads at full contrast; the others stay
            // quiet so ten rails do not compete with the content.
            color: rail.active ? Theme.text : Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            elide: Text.ElideRight
            Layout.maximumWidth: rail.width * 0.5
            Layout.alignment: Qt.AlignVCenter
        }

        Text {
            text: rail.detail
            visible: text !== ""
            color: rail.active ? Theme.muted : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.fillWidth: true
            Layout.maximumWidth: rail.width * 0.6
            Layout.alignment: Qt.AlignVCenter
        }

        Item { Layout.fillWidth: true }

        RailAction {
            visible: rail.showAdd
            glyph: "\uE710"
            tip: rail.addTooltip
            enabled: rail.addEnabled
            Accessible.name: rail.addAccessibleName
            onClicked: rail.addRequested()
        }

        RailAction {
            visible: rail.showRemove
            glyph: "\uE738"
            tip: rail.removeTooltip
            enabled: rail.removeEnabled
            Accessible.name: rail.removeAccessibleName
            onClicked: rail.removeRequested()
        }

        RailAction {
            visible: rail.showEdit
            glyph: rail.editGlyph
            tip: rail.editTooltip
            enabled: rail.editEnabled
            Accessible.name: rail.editAccessibleName
            onClicked: rail.editRequested()
        }

        RailAction {
            id: moreButton
            visible: rail.showMenu
            glyph: "\uE712"
            tip: qsTr("Float or close this panel")
            Accessible.name: qsTr("Panel menu")
            Accessible.description: qsTr("Float or close this panel")
            onClicked: panelMenu.open()
        }
    }

    Menu {
        id: panelMenu
        parent: moreButton
        // Right-aligned under the ⋯: a 236 px menu opened at x: 0 inside a
        // 176 px Scenes dock would hang off the edge of the panel.
        x: moreButton.width - width
        y: moreButton.height + Theme.space1
        width: 236

        background: MenuFrame { }

        MenuItem {
            text: qsTr("Float panel")
            onTriggered: rail.floatRequested()
        }

        MenuItem {
            text: qsTr("Close panel")
            onTriggered: rail.closeRequested()
        }

        MenuSeparator { }

        MenuItem {
            text: qsTr("Ctrl+W close · Ctrl+Shift+W float")
            enabled: false
        }
    }
}
