import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Label + value + slider, used by the Controls panel.
// Hover tints the label/value and the slider handle with the shared 90 ms
// colour animation.
Item {
    id: root

    property string label: "Param"
    property real from: 0
    property real to: 100
    property real value: 50
    property string suffix: ""
    property int decimals: 0

    implicitHeight: 48
    implicitWidth: 280
    Layout.fillWidth: true

    HoverHandler { id: hover }

    ColumnLayout {
        anchors.fill: parent
        spacing: Theme.space1

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: root.label
                elide: Text.ElideRight
                color: hover.hovered ? Theme.text : Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }

            Text {
                text: root.value.toFixed(root.decimals) + root.suffix
                color: hover.hovered ? Theme.accent : Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }
        }

        Slider {
            id: slider
            Layout.fillWidth: true
            Layout.preferredHeight: 26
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
                                      : slider.hovered ? Qt.lighter(Theme.accent, 1.12)
                                                       : Theme.text
                border.width: 1
                border.color: slider.hovered ? Theme.accent : Theme.border
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
            }
        }
    }
}
