import QtQuick
import QtQuick.Layouts

// Placeholder Performance dock: a compact CPU/GPU/disk utilisation readout.
Rectangle {
    id: root

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    readonly property var loads: [
        { label: "CPU", value: 0.34, text: "34 %", color: Theme.accent },
        { label: "GPU", value: 0.61, text: "61 %", color: Theme.accent2 },
        { label: "Disk", value: 0.18, text: "18 %", color: Theme.ok }
    ]

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        Text {
            text: "PERFORMANCE"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            font.bold: true
            font.letterSpacing: 1.2
        }

        Repeater {
            model: root.loads

            ColumnLayout {
                required property var modelData
                Layout.fillWidth: true
                spacing: 3

                RowLayout {
                    Layout.fillWidth: true

                    Text {
                        text: modelData.label
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }

                    Item { Layout.fillWidth: true }

                    Text {
                        text: modelData.text
                        color: Theme.text
                        font.family: Theme.monoFont
                        font.pixelSize: 10
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    height: 6
                    radius: 3
                    color: Theme.surface

                    Rectangle {
                        width: parent.width * modelData.value
                        height: parent.height
                        radius: parent.radius
                        color: modelData.color
                    }
                }
            }
        }

        Item { Layout.fillHeight: true }

        Text {
            Layout.fillWidth: true
            text: "Process/GPU counters are placeholders until the engine benchmark API is wired."
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            wrapMode: Text.WordWrap
        }
    }
}
