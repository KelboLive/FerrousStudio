import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One mixer channel: label, vertical fader, static level meter, gain readout
// and mute/solo buttons. The fader is a real Qt Quick Slider so keyboard and
// touch work; a native painted fader replaces it in a later phase.
Item {
    id: root

    property string label: "MIC"
    property real level: 70
    property real meter: 0.45
    property real gain: -6
    property bool channelLive: false

    implicitWidth: 96

    HoverHandler { id: hover }

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        RowLayout {
            Layout.fillWidth: true
            spacing: 4

            Text {
                Layout.fillWidth: true
                text: root.label
                elide: Text.ElideRight
                color: hover.hovered ? Theme.text : Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 0.8
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }

            Rectangle {
                width: 5
                height: 5
                radius: 3
                color: root.channelLive ? Theme.live : Theme.faint
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 8

            Slider {
                id: fader
                Layout.fillHeight: true
                Layout.preferredWidth: 28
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
                        color: fader.pressed ? Theme.accent : Theme.accentDim
                        Behavior on color { ColorAnimation { duration: Theme.animMs } }
                    }
                }

                handle: Rectangle {
                    x: (fader.width - width) / 2
                    y: (1 - fader.visualPosition) * (fader.height - height)
                    width: 22
                    height: 10
                    radius: 3
                    color: fader.pressed ? Theme.accent
                                         : fader.hovered ? Qt.lighter(Theme.accent, 1.12)
                                                         : Theme.surface
                    border.width: 1
                    border.color: fader.hovered ? Theme.accent : Theme.border
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
                }
            }

            Item {
                Layout.fillHeight: true
                Layout.preferredWidth: 7

                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 5
                    height: parent.height
                    radius: 2
                    color: Qt.rgba(0, 0, 0, 0.45)
                    border.width: 1
                    border.color: Theme.border
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 5
                    height: parent.height * Math.max(0, Math.min(1, root.meter))
                    radius: 2
                    color: root.meter > 0.92 ? Theme.meterPeak
                                              : root.meter > 0.75 ? Theme.meterHot
                                                                  : Theme.meter
                    Behavior on height { NumberAnimation { duration: 80 } }
                }
            }
        }

        Text {
            Layout.alignment: Qt.AlignHCenter
            text: root.gain.toFixed(1) + " dB"
            color: hover.hovered ? Theme.text : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        RowLayout {
            Layout.alignment: Qt.AlignHCenter
            spacing: 3

            FerrousButton {
                text: "M"
                compact: true
                checkable: true
                implicitWidth: 26
            }
            FerrousButton {
                text: "S"
                compact: true
                checkable: true
                implicitWidth: 26
            }
        }
    }
}
