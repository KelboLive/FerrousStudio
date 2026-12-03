import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Label + value + slider, as used throughout Ferrous's Controls panel.
// Hover changes the label/value tint and the slider handle, with a short
// colour animation.
Item {
    id: root

    property string label: "Param"
    property real from: 0
    property real to: 100
    property real value: 50
    property string suffix: ""
    property int decimals: 0

    implicitHeight: 46
    implicitWidth: 280
    Layout.fillWidth: true

    HoverHandler { id: hover }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            spacing: 4

            Text {
                Layout.fillWidth: true
                text: root.label
                elide: Text.ElideRight
                color: hover.hovered ? Theme.text : Theme.textDim
                font.family: Theme.uiFont
                font.pixelSize: 11
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }

            Text {
                text: root.value.toFixed(root.decimals) + root.suffix
                color: hover.hovered ? Theme.accent : Theme.textDim
                font.family: Theme.uiFont
                font.pixelSize: 11
                font.bold: true
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }
        }

        Slider {
            id: slider
            Layout.fillWidth: true
            Layout.preferredHeight: 24
            hoverEnabled: true
            from: root.from
            to: root.to
            value: root.value
            onMoved: root.value = value

            background: Rectangle {
                x: 0
                y: (slider.height - 4) / 2
                width: slider.width
                height: 4
                radius: 2
                color: Theme.track

                Rectangle {
                    width: slider.visualPosition * parent.width
                    height: parent.height
                    radius: 2
                    color: slider.pressed ? Theme.accent : Theme.accentDim
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                }
            }

            handle: Rectangle {
                x: slider.visualPosition * (slider.width - width)
                y: (slider.height - height) / 2
                width: 12
                height: 12
                radius: 6
                color: slider.pressed ? Theme.accent
                                      : slider.hovered ? "#f0b355" : Theme.text
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }
        }
    }
}
