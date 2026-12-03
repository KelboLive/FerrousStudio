import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Bottom Mixer dock: real engine channels from ferrous_audio_snapshot.
//
// One consumer: MixerBridge owns the single meter timer (30 Hz focused, 10 Hz
// unfocused). Nothing in this file calls the FFI. Fader drags are coalesced by
// the bridge; mute/monitor/tracks/delay are single writes.
//
// There is no solo in the audio engine, so the strips have none. The master
// strip is track 1: the ABI has no master fader setter, so it is meter-only.
Rectangle {
    id: root

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    function meterFraction(linear) {
        if (linear <= 0.000001)
            return 0
        const db = 20 * Math.log(linear) / Math.Ln10
        return Math.max(0, Math.min(1, (db + 60) / 60))
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 8
        spacing: 5

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                text: "MIXER"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Rectangle {
                implicitWidth: rateChip.implicitWidth + 12
                height: 18
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: Theme.border

                Row {
                    id: rateChip
                    anchors.centerIn: parent
                    spacing: 5

                    Rectangle {
                        width: 5
                        height: 5
                        radius: 3
                        anchors.verticalCenter: parent.verticalCenter
                        color: !mixerBridge.available ? Theme.faint
                               : mixerBridge.channelCount > 0 ? Theme.ok : Theme.warn
                    }

                    Text {
                        text: mixerBridge.available
                              ? mixerBridge.channelCount + " CH · "
                                + mixerBridge.meterHz + " HZ"
                              : "NO AUDIO FFI"
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: 9
                    }
                }

                ToolTip.visible: rateHover.hovered
                ToolTip.text: mixerBridge.statusText
                              + (mixerBridge.lastError !== ""
                                 ? "\n" + mixerBridge.lastError : "")
                ToolTip.delay: 400

                HoverHandler { id: rateHover }
            }

            Text {
                visible: mixerBridge.trackCount > 0
                text: mixerBridge.trackCount + " tracks"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
            }

            Item { Layout.fillWidth: true }

            FerrousButton {
                text: "Devices"
                compact: true
                implicitHeight: 20
                onClicked: {
                    devicesPopup.open()
                    mixerBridge.refreshDevices()
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 8

            Item {
                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.minimumWidth: 140

                ListView {
                    id: channelList
                    anchors.fill: parent
                    orientation: ListView.Horizontal
                    spacing: 4
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds
                    model: mixerBridge

                    delegate: ChannelStrip {
                        width: 82
                        height: channelList.height
                        channelId: model.channelId
                        label: model.name !== "" ? model.name.toUpperCase() : model.channelId
                        kindLabel: model.kindLabel
                        volumeDb: model.volumeDb
                        muted: model.muted
                        active: model.active
                        monitor: model.monitor
                        monitorLabel: model.monitorLabel
                        tracks: model.tracks
                        tracksLabel: model.tracksLabel
                        delayMs: model.delayMs
                        bufferedMs: model.bufferedMs
                        peak: model.peak
                        rms: model.rms
                        held: model.held

                        onVolumeEdited: function (db) {
                            mixerBridge.setVolumeDb(channelId, db)
                        }
                        onVolumeCommitted: mixerBridge.commitVolume(channelId)
                        onMuteToggled: mixerBridge.setMuted(channelId, !muted)
                        onMonitorCycled: mixerBridge.setMonitor(channelId, (monitor + 1) % 3)
                        onTrackMaskEdited: function (mask) {
                            mixerBridge.setTracks(channelId, mask)
                        }
                        onDelayChanged: function (ms) {
                            mixerBridge.setDelayMs(channelId, ms)
                        }
                    }
                }

                Text {
                    anchors.centerIn: parent
                    width: parent.width - 16
                    visible: mixerBridge.channelCount === 0
                    horizontalAlignment: Text.AlignHCenter
                    text: mixerBridge.available
                          ? "Waiting for engine mixer channels…"
                          : "Audio mixer ABI unavailable"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                    wrapMode: Text.WordWrap
                }
            }

            Rectangle {
                Layout.fillHeight: true
                width: 1
                color: Theme.lineSoft
            }

            // ------------------------------------------------------- master
            ColumnLayout {
                id: masterColumn
                Layout.preferredWidth: 132
                Layout.maximumWidth: 150
                Layout.minimumWidth: 116
                Layout.fillHeight: true
                spacing: 3

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 5

                    Text {
                        text: "MASTER"
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        font.bold: true
                        font.letterSpacing: 1.0
                    }

                    Item { Layout.fillWidth: true }

                    Text {
                        text: "track 1"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: 8
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    spacing: 8

                    Item {
                        Layout.fillHeight: true
                        Layout.preferredWidth: 12

                        Rectangle {
                            anchors.left: parent.left
                            anchors.bottom: parent.bottom
                            width: 10
                            height: parent.height
                            radius: 3
                            color: Qt.rgba(0, 0, 0, 0.45)
                            border.width: 1
                            border.color: Theme.border
                        }

                        Rectangle {
                            anchors.left: parent.left
                            anchors.bottom: parent.bottom
                            width: 10
                            height: parent.height * root.meterFraction(mixerBridge.masterPeak)
                            radius: 3
                            color: mixerBridge.masterPeak > 0.92 ? Theme.meterPeak
                                   : mixerBridge.masterPeak > 0.75 ? Theme.meterHot
                                                                   : Theme.meter
                        }

                        Rectangle {
                            anchors.left: parent.left
                            anchors.bottom: parent.bottom
                            width: 10
                            height: parent.height * root.meterFraction(mixerBridge.masterRms)
                            radius: 3
                            color: Qt.rgba(0, 0, 0, 0.28)
                        }

                        Rectangle {
                            x: 0
                            width: 10
                            height: 2
                            radius: 1
                            visible: mixerBridge.masterHeld > 0.000001
                            y: Math.max(0, parent.height
                                           * (1 - root.meterFraction(mixerBridge.masterHeld)) - 2)
                            color: Theme.text
                        }
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        spacing: 2

                        Item { Layout.fillHeight: true }

                        Text {
                            text: mixerBridge.masterPeakText
                            color: Theme.text
                            font.family: Theme.monoFont
                            font.pixelSize: 13
                            font.bold: true
                        }

                        Text {
                            text: "rms " + mixerBridge.masterRmsText
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: 9
                        }

                        Text {
                            text: mixerBridge.selectedDevicesText
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: 9
                            elide: Text.ElideRight
                            Layout.preferredWidth: 92
                            Layout.maximumWidth: 92
                            Layout.minimumWidth: 0
                            ToolTip.visible: masterHover.hovered
                            ToolTip.text: mixerBridge.selectedDevicesText
                                          + "\nThe ABI has no master fader; track 1 is the master bus."
                            ToolTip.delay: 400

                            HoverHandler { id: masterHover }
                        }

                        Item { Layout.fillHeight: true }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------- devices
    // Read-only in this ABI slice: ferrous_audio_devices_json enumerates the OS
    // lists on a worker thread, but there is no set-device entry point yet.
    Popup {
        id: devicesPopup
        parent: Overlay.overlay
        anchors.centerIn: Overlay.overlay
        width: 340
        height: 300
        modal: false
        padding: 10
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        background: Rectangle {
            color: Theme.panelFill
            radius: Theme.radius
            border.width: 1
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: 6

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: "AUDIO DEVICES"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                    font.bold: true
                    font.letterSpacing: 1.2
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "Refresh"
                    compact: true
                    implicitHeight: 20
                    onClicked: mixerBridge.refreshDevices()
                }
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.devicesStatus
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: 9
            }

            Text {
                text: "OUTPUTS (LOOPBACK / MONITOR)"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.letterSpacing: 0.8
            }

            ListView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: mixerBridge.outputDevices
                delegate: Text {
                    required property string modelData
                    width: ListView.view.width
                    text: modelData
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                    elide: Text.ElideRight
                }
            }

            Text {
                text: "INPUTS (MIC / EXTRA CHANNELS)"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.letterSpacing: 0.8
            }

            ListView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: mixerBridge.inputDevices
                delegate: Text {
                    required property string modelData
                    width: ListView.view.width
                    text: modelData
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                    elide: Text.ElideRight
                }
            }

            Text {
                Layout.fillWidth: true
                text: "Read-only in this slice: the mixer ABI has no device setter yet. "
                      + "Enumeration runs on a worker thread, never the GUI thread."
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                wrapMode: Text.WordWrap
            }
        }
    }
}
