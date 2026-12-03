import QtQuick
import QtQuick.Layouts

// Placeholder Stats dock. Values are visual only until the engine status JSON
// (renderer/fps/dropped frames) is promoted into a model.
Rectangle {
    id: root

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    readonly property var metrics: [
        { label: "Render", value: "59.9 fps", good: true },
        { label: "Present", value: "59.9 fps", good: true },
        { label: "Dropped", value: "0", good: true },
        { label: "Encode", value: "8.4 ms", good: true },
        { label: "Bitrate", value: "7.8 Mbps", good: true }
    ]

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        Text {
            text: "STATS"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            font.bold: true
            font.letterSpacing: 1.2
        }

        Repeater {
            model: root.metrics

            RowLayout {
                required property var modelData
                Layout.fillWidth: true
                spacing: 8

                Text {
                    text: modelData.label
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: 11
                    Layout.preferredWidth: 72
                }

                Rectangle {
                    Layout.fillWidth: true
                    height: 1
                    color: Theme.lineSoft
                }

                Text {
                    text: modelData.value
                    color: modelData.good ? Theme.ok : Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: 11
                }
            }
        }

        Item { Layout.fillHeight: true }

        Text {
            Layout.fillWidth: true
            text: "Live counters from the engine status poll (1 Hz)."
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            wrapMode: Text.WordWrap
        }
    }
}
