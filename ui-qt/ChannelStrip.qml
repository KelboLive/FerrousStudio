import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One engine mixer channel: label/kind, vertical fader, stereo peak + RMS
// meter with the engine's decaying peak-hold, gain readout, mute and monitor.
//
// There is no solo: the audio engine has no solo concept, so the strip does not
// pretend to have one. Tracks and delay are in the right-click menu.
Item {
    id: root

    property string channelId: ""
    property string label: "MIC"
    property string kindLabel: ""
    property real volumeDb: 0
    property bool muted: false
    property bool active: false
    property int monitor: 0
    property string monitorLabel: "OFF"
    property int tracks: 0
    property string tracksLabel: ""
    property int delayMs: 0
    property real bufferedMs: 0
    property real peak: 0
    property real rms: 0
    property real held: 0

    signal volumeEdited(real db)
    signal volumeCommitted()
    signal muteToggled()
    signal monitorCycled()
    signal trackMaskEdited(int mask)
    signal delayChanged(int delayMs)

    implicitWidth: 84
    implicitHeight: 118

    // -60..0 dB maps to 0..1 so the meter has useful resolution where it counts.
    function meterFraction(linear) {
        if (linear <= 0.000001)
            return 0
        const db = 20 * Math.log(linear) / Math.Ln10
        return Math.max(0, Math.min(1, (db + 60) / 60))
    }

    HoverHandler { id: hover }

    TapHandler {
        acceptedButtons: Qt.RightButton
        onTapped: channelMenu.popup()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 2

        RowLayout {
            Layout.fillWidth: true
            spacing: 4

            Text {
                Layout.fillWidth: true
                text: root.label
                elide: Text.ElideRight
                color: hover.hovered ? Theme.text : Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.bold: true
                font.letterSpacing: 0.5
                Behavior on color { ColorAnimation { duration: Theme.animMs } }

                ToolTip.visible: hover.hovered
                ToolTip.text: root.kindLabel
                              + (root.tracksLabel !== "" ? " · " + root.tracksLabel : "")
                              + (root.delayMs > 0 ? " · " + root.delayMs + " ms delay" : "")
                              + (root.bufferedMs > 0
                                 ? " · " + root.bufferedMs.toFixed(0) + " ms buffered" : "")
                ToolTip.delay: 400
            }

            Rectangle {
                width: 5
                height: 5
                radius: 3
                color: root.active ? Theme.live : Theme.faint
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 6

            Slider {
                id: fader
                Layout.fillHeight: true
                Layout.preferredWidth: 26
                orientation: Qt.Vertical
                hoverEnabled: true
                from: -60
                to: 6
                value: root.volumeDb
                onMoved: root.volumeEdited(value)
                onPressedChanged: {
                    if (!pressed)
                        root.volumeCommitted()
                }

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
                        color: root.muted ? Theme.faint
                                          : fader.pressed ? Theme.accent : Theme.accentDim
                        Behavior on color { ColorAnimation { duration: Theme.animMs } }
                    }
                }

                handle: Rectangle {
                    x: (fader.width - width) / 2
                    y: (1 - fader.visualPosition) * (fader.height - height)
                    width: 20
                    height: 9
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
                Layout.preferredWidth: 10

                // Meter well.
                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 8
                    height: parent.height
                    radius: 3
                    color: Qt.rgba(0, 0, 0, 0.45)
                    border.width: 1
                    border.color: Theme.border
                }

                // Peak since the previous snapshot tick (destructive read, one
                // consumer: MixerBridge).
                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 8
                    height: parent.height * root.meterFraction(root.peak)
                    radius: 3
                    color: root.peak > 0.92 ? Theme.meterPeak
                           : root.peak > 0.75 ? Theme.meterHot
                                              : Theme.meter
                    opacity: root.muted ? 0.35 : 1.0
                }

                // RMS fill inside the peak bar.
                Rectangle {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    width: 8
                    height: parent.height * root.meterFraction(root.rms)
                    radius: 3
                    color: Qt.rgba(0, 0, 0, 0.28)
                }

                // Engine peak-hold (decays over ~ a second).
                Rectangle {
                    x: 0
                    width: 8
                    height: 2
                    radius: 1
                    visible: root.held > 0.000001
                    y: Math.max(0, parent.height * (1 - root.meterFraction(root.held)) - 2)
                    color: Theme.text
                }
            }
        }

        Text {
            Layout.alignment: Qt.AlignHCenter
            text: root.muted ? "muted" : root.volumeDb.toFixed(1) + " dB"
            color: root.muted ? Theme.warn
                   : hover.hovered ? Theme.text : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 8
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        RowLayout {
            Layout.alignment: Qt.AlignHCenter
            spacing: 3

            FerrousButton {
                text: "M"
                compact: true
                implicitWidth: 22
                implicitHeight: 17
                leftPadding: 2
                rightPadding: 2
                checkable: false
                danger: root.muted
                onClicked: root.muteToggled()
                ToolTip.visible: muteHover.hovered
                ToolTip.text: root.muted ? "Unmute " + root.label : "Mute " + root.label
                ToolTip.delay: 400
                HoverHandler { id: muteHover }
            }

            FerrousButton {
                text: "MON"
                compact: true
                implicitWidth: 40
                implicitHeight: 17
                leftPadding: 3
                rightPadding: 3
                selected: root.monitor !== 0
                onClicked: root.monitorCycled()
                ToolTip.visible: monitorHover.hovered
                ToolTip.text: "Monitoring: " + root.monitorLabel
                              + "\nOff → monitor only → monitor + output"
                ToolTip.delay: 400
                HoverHandler { id: monitorHover }
            }
        }
    }

    Menu {
        id: channelMenu
        parent: root
        width: 190
        title: root.label

        background: Rectangle {
            color: Theme.surface
            radius: Theme.radiusSm
            border.width: 1
            border.color: Theme.border
        }

        MenuItem {
            text: "Mute channel"
            checkable: true
            checked: root.muted
            onTriggered: root.muteToggled()
        }

        Menu {
            title: "Mix tracks"
            width: 160

            Repeater {
                model: 6

                MenuItem {
                    text: "Track " + (index + 1)
                    checkable: true
                    checked: (root.tracks & (1 << index)) !== 0
                    onTriggered: root.trackMaskEdited(root.tracks ^ (1 << index))
                }
            }
        }

        MenuSeparator { }

        MenuItem {
            text: "Delay −10 ms"
            enabled: root.delayMs > 0
            onTriggered: root.delayChanged(Math.max(0, root.delayMs - 10))
        }

        MenuItem {
            text: "Delay +10 ms"
            enabled: root.delayMs < 5000
            onTriggered: root.delayChanged(Math.min(5000, root.delayMs + 10))
        }

        MenuItem {
            text: "Reset delay"
            enabled: root.delayMs > 0
            onTriggered: root.delayChanged(0)
        }

        MenuSeparator { }

        MenuItem {
            text: "Solo is not implemented in the audio engine"
            enabled: false
        }
    }

    Connections {
        target: root
        function onVolumeDbChanged() {
            if (!fader.pressed)
                fader.value = root.volumeDb
        }
    }
}
