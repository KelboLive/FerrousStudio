import QtQuick
import QtQuick.Layouts

// Bottom mixer strip: six channel faders plus a master readout. Values are
// placeholders until the audio FFI (channels/meters) is connected.
Rectangle {
    id: root

    property real masterGain: -4.6

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    RowLayout {
        anchors.fill: parent
        anchors.margins: 10
        spacing: 10

        ChannelStrip {
            Layout.fillWidth: true
            Layout.fillHeight: true
            label: "MIC"
            level: 68
            meter: 0.45
            gain: -6.0
            channelLive: true
        }
        ChannelStrip {
            Layout.fillWidth: true
            Layout.fillHeight: true
            label: "DESKTOP"
            level: 76
            meter: 0.62
            gain: -12.0
        }
        ChannelStrip {
            Layout.fillWidth: true
            Layout.fillHeight: true
            label: "GAME"
            level: 64
            meter: 0.38
            gain: -9.5
        }
        ChannelStrip {
            Layout.fillWidth: true
            Layout.fillHeight: true
            label: "CAMERA"
            level: 52
            meter: 0.0
            gain: -3.0
        }
        ChannelStrip {
            Layout.fillWidth: true
            Layout.fillHeight: true
            label: "MUSIC"
            level: 45
            meter: 0.20
            gain: -18.0
        }
        ChannelStrip {
            Layout.fillWidth: true
            Layout.fillHeight: true
            label: "AUX"
            level: 60
            meter: 0.0
            gain: -60.0
        }

        Rectangle {
            Layout.fillHeight: true
            width: 1
            color: Theme.lineSoft
        }

        ColumnLayout {
            Layout.preferredWidth: 124
            Layout.fillHeight: true
            spacing: 4

            Text {
                text: "MASTER"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillHeight: true }

            Text {
                text: root.masterGain.toFixed(1) + " dB"
                color: Theme.text
                font.family: Theme.monoFont
                font.pixelSize: 18
                font.bold: true
            }

            Text {
                text: "peak -3.1 dB"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
            }

            Text {
                text: "48 kHz · 2 ch"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
            }
        }
    }
}
