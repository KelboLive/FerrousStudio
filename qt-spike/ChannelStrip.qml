import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One mixer channel: label, vertical fader, static level meter, gain readout
// and mute/solo buttons. Nothing here animates unless the pointer touches it.
Item {
    id: root

    property string label: "MIC"
    property real level: 72
    property real meter: 0.55
    property real gain: -6

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        Text {
            Layout.alignment: Qt.AlignHCenter
            text: root.label
            color: Theme.textDim
            font.family: Theme.uiFont
            font.pixelSize: 10
            font.letterSpacing: 1
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 8

            Slider {
                id: fader
                Layout.fillHeight: true
                Layout.preferredWidth: 30
                orientation: Qt.Vertical
                hoverEnabled: true
                from: 0
                to: 100
                value: root.level
                onMoved: root.level = value

                background: Rectangle {
                    x: (fader.width - 4) / 2
                    y: 0
                    width: 4
                    height: fader.height
                    radius: 2
                    color: Theme.track

                    Rectangle {
                        y: (1 - fader.visualPosition) * fader.height
                        width: parent.width
                        height: (1 - fader.visualPosition) * fader.height
                        radius: 2
                        color: Theme.accentDim
                    }
                }

                handle: Rectangle {
                    x: (fader.width - width) / 2
                    y: (1 - fader.visualPosition) * (fader.height - height)
                    width: 20
                    height: 10
                    radius: 3
                    color: fader.pressed ? Theme.accent
                                         : fader.hovered ? "#f0b355" : Theme.surface
                    border.width: 1
                    border.color: fader.hovered ? Theme.accent : Theme.line
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
                }
            }

            Item {
                Layout.fillHeight: true
                Layout.preferredWidth: 8

                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 5
                    height: parent.height
                    radius: 2
                    color: "#0c0e12"
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 5
                    height: parent.height * root.meter
                    radius: 2
                    color: Theme.meter
                }
            }
        }

        Text {
            Layout.alignment: Qt.AlignHCenter
            text: root.gain.toFixed(1) + " dB"
            color: Theme.textDim
            font.family: Theme.uiFont
            font.pixelSize: 9
        }

        RowLayout {
            Layout.alignment: Qt.AlignHCenter
            spacing: 3

            FerrousButton {
                text: "M"
                compact: true
                checkable: true
            }
            FerrousButton {
                text: "S"
                compact: true
                checkable: true
            }
        }
    }
}
