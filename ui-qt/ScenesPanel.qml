import QtQuick
import QtQuick.Layouts

// 240 px Scenes dock. Owns the selection for now; a C++ scene-list model will
// replace the literal model when the FFI scenes API lands.
Rectangle {
    id: root

    property int selectedIndex: 0
    property string selectedScene: "Main Scene"

    signal sceneActivated(string name)

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    // Soft top highlight, matching the glass/panel treatment in theme.rs.
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        color: Qt.rgba(1, 1, 1, 0.05)
        radius: parent.radius
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                text: "SCENES"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Text {
                text: scenes.count
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
            }
        }

        ListView {
            id: scenes
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 2
            model: [
                { name: "Main Scene", meta: "LIVE", live: true },
                { name: "Interview", meta: "", live: false },
                { name: "Gameplay", meta: "", live: false },
                { name: "Tutorial", meta: "", live: false },
                { name: "BRB", meta: "", live: false },
                { name: "Ending", meta: "", live: false }
            ]

            delegate: SceneRow {
                width: scenes.width
                label: modelData.name
                meta: modelData.meta
                live: modelData.live
                selected: index === root.selectedIndex
                onClicked: {
                    root.selectedIndex = index;
                    root.selectedScene = modelData.name;
                    root.sceneActivated(modelData.name);
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        FerrousButton {
            Layout.fillWidth: true
            text: "+ Add Scene"
            compact: true
        }
    }
}
