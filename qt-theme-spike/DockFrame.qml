import QtQuick

// Dock chrome from the inventory: Theme.tabHeight header, tabs with a 2 px
// accent underline on the active tab, no pill, close glyph, hairline body.
Item {
    id: root

    property var tabs: ["Dock"]
    property int activeTab: 0
    property bool closable: true
    signal closeClicked()
    default property alias bodyContent: bodyItem.data

    PanelBackground {
        anchors.fill: parent
        fill: Theme.panelFill
        stroke: Theme.lineSoft
        cornerRadius: Theme.radius
    }

    Item {
        id: header
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: Theme.tabHeight

        Row {
            id: tabRow
            anchors.left: parent.left
            anchors.leftMargin: Theme.pad + 2
            anchors.verticalCenter: parent.verticalCenter
            spacing: 18

            Repeater {
                model: root.tabs
                delegate: Item {
                    id: tab
                    required property int index
                    required property string modelData
                    readonly property bool isActive: root.activeTab === index
                    width: tabLabel.implicitWidth
                    height: header.height

                    Text {
                        id: tabLabel
                        anchors.verticalCenter: parent.verticalCenter
                        text: Theme.uppercaseHeaders
                              ? tab.modelData.toUpperCase()
                              : tab.modelData
                        color: tab.isActive
                               ? Theme.text
                               : (tabMouse.containsMouse ? Theme.text : Theme.muted)
                        font.family: Theme.uiFont
                        font.pixelSize: Math.round(Theme.fontDock + 2)
                        font.weight: tab.isActive ? Font.DemiBold : Font.Normal
                    }

                    Rectangle {
                        visible: tab.isActive
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: 2
                        width: parent.width
                        height: 2
                        radius: 1
                        color: Theme.accent
                    }

                    MouseArea {
                        id: tabMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.activeTab = tab.index
                    }
                }
            }
        }

        Text {
            id: closeGlyph
            visible: root.closable
            anchors.right: parent.right
            anchors.rightMargin: Theme.pad + 2
            anchors.verticalCenter: parent.verticalCenter
            text: "✕"
            color: closeMouse.containsMouse ? Theme.text : Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Math.round(12)
            MouseArea {
                id: closeMouse
                anchors.fill: parent
                anchors.margins: -6
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.closeClicked()
            }
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: 1
            color: Theme.lineSoft
        }
    }

    Item {
        id: bodyItem
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: header.bottom
        anchors.bottom: parent.bottom
        anchors.leftMargin: Theme.pad
        anchors.rightMargin: Theme.pad
        anchors.topMargin: Theme.pad
        anchors.bottomMargin: Theme.pad
    }
}
