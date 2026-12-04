import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Bottom Mixer dock: real engine channels from ferrous_audio_snapshot.
//
// One consumer: MixerBridge owns the single meter timer (30 Hz focused, 10 Hz
// unfocused) and is the only caller of the destructive snapshot. Loudness runs
// on its own 4 Hz timer (ferrous_audio_loudness / _master_loudness are
// non-destructive), and the slow state JSON is read at 2 Hz for solo,
// master_volume and selected_devices. Nothing in this file calls the FFI.
//
// Solo is the engine's global, per-channel solo; mute and the fader are
// untouched by it. The master fader is the ABI's post-mix gain. Devices switch
// through ferrous_audio_set_device on a worker thread and keep the previous
// device when the driver fails.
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

    // -70..0 LUFS maps to the master loudness bar; invalid/stale keeps a dim nub.
    function loudnessFraction(lufs, valid) {
        if (!valid)
            return 0.04
        return Math.max(0.04, Math.min(1, (lufs + 70) / 70))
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

            Text {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                visible: mixerBridge.anySolo
                text: mixerBridge.soloStatus
                color: Theme.warn
                elide: Text.ElideRight
                font.family: Theme.uiFont
                font.pixelSize: 9

                ToolTip.visible: soloBarHover.hovered
                ToolTip.text: "Solo is global: every channel that is not soloed is silent "
                              + "in all track sends and in the monitor mix.\n"
                              + "Mute state and the faders are untouched; a muted channel "
                              + "stays silent even when soloed.\n"
                              + "Clearing the last solo restores exactly the previous "
                              + "audible set."
                ToolTip.delay: 300

                HoverHandler { id: soloBarHover }
            }

            Item {
                Layout.fillWidth: !mixerBridge.anySolo
                Layout.minimumWidth: 0
            }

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
                        solo: model.solo
                        silencedBySolo: model.silencedBySolo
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
                        integrated: model.integrated
                        integratedValid: model.integratedValid
                        integratedText: model.integratedText

                        onVolumeEdited: function (db) {
                            mixerBridge.setVolumeDb(channelId, db)
                        }
                        onVolumeCommitted: mixerBridge.commitVolume(channelId)
                        onMuteToggled: mixerBridge.setMuted(channelId, !muted)
                        onSoloToggled: function (value) {
                            mixerBridge.setSolo(channelId, value)
                        }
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
                Layout.preferredWidth: 214
                Layout.maximumWidth: 240
                Layout.minimumWidth: 176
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

                    Text {
                        text: "post-mix"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: 8
                    }

                    Item { Layout.fillWidth: true }

                    FerrousButton {
                        text: "RESET"
                        compact: true
                        implicitHeight: 17
                        implicitWidth: 46
                        enabled: mixerBridge.loudnessAvailable
                        onClicked: mixerBridge.resetLoudness()
                        ToolTip.visible: resetHover.hovered
                        ToolTip.text: "Reset every loudness window (integrated, short-term, "
                                      + "true peak, LRA)"
                        ToolTip.delay: 400
                        HoverHandler { id: resetHover }
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    spacing: 8

                    // Master fader: ferrous_audio_set_master_volume, the post-mix
                    // gain for every track and the monitor mix.
                    Slider {
                        id: masterFader
                        Layout.fillHeight: true
                        Layout.preferredWidth: 26
                        orientation: Qt.Vertical
                        hoverEnabled: true
                        enabled: mixerBridge.masterVolumeFfiAvailable
                        from: -60
                        to: 6
                        value: mixerBridge.masterVolumeDb
                        onMoved: mixerBridge.setMasterVolumeDb(value)
                        onPressedChanged: {
                            if (!pressed)
                                mixerBridge.commitMasterVolume()
                        }

                        background: Rectangle {
                            x: (masterFader.width - 4) / 2
                            y: 0
                            width: 4
                            height: masterFader.height
                            radius: 2
                            color: Theme.track

                            Rectangle {
                                y: (1 - masterFader.visualPosition) * masterFader.height
                                width: parent.width
                                height: (1 - masterFader.visualPosition) * masterFader.height
                                radius: 2
                                color: !masterFader.enabled ? Theme.faint
                                       : masterFader.pressed ? Theme.accent : Theme.accentDim
                            }
                        }

                        handle: Rectangle {
                            x: (masterFader.width - width) / 2
                            y: (1 - masterFader.visualPosition) * (masterFader.height - height)
                            width: 20
                            height: 9
                            radius: 3
                            color: masterFader.pressed ? Theme.accent
                                   : masterFader.hovered ? Qt.lighter(Theme.accent, 1.12)
                                                         : Theme.surface
                            border.width: 1
                            border.color: masterFader.hovered ? Theme.accent : Theme.border
                        }

                        ToolTip.visible: faderHover.hovered
                        ToolTip.text: mixerBridge.masterVolumeFfiAvailable
                                      ? "Master gain (post-mix) " + mixerBridge.masterGainText
                                        + "\nApplies to every track and the monitor mix."
                                      : "ferrous_audio_set_master_volume is missing"
                        ToolTip.delay: 400
                        HoverHandler { id: faderHover }
                    }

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
                        spacing: 1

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
                            text: "gain " + mixerBridge.masterGainText
                            color: mixerBridge.masterVolumeFfiAvailable ? Theme.muted
                                                                       : Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: 9
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredWidth: 96
                            Layout.maximumWidth: 112
                            height: 1
                            color: Theme.lineSoft
                        }

                        // EBU R128 master loudness. An unset valid bit or a
                        // reading older than 5 s is the dim -70 floor.
                        Text {
                            Layout.fillWidth: true
                            text: "I    " + mixerBridge.masterIntegratedText
                            color: mixerBridge.masterIntegratedValid
                                   && !mixerBridge.loudnessStale ? Theme.text : Theme.faint
                            opacity: mixerBridge.masterIntegratedValid
                                     && !mixerBridge.loudnessStale ? 1.0 : 0.55
                            elide: Text.ElideRight
                            font.family: Theme.monoFont
                            font.pixelSize: 8
                        }

                        Text {
                            Layout.fillWidth: true
                            text: "TP  " + mixerBridge.masterTruePeakText
                            color: mixerBridge.masterTruePeakValid
                                   && !mixerBridge.loudnessStale ? Theme.muted : Theme.faint
                            opacity: mixerBridge.masterTruePeakValid
                                     && !mixerBridge.loudnessStale ? 1.0 : 0.55
                            elide: Text.ElideRight
                            font.family: Theme.monoFont
                            font.pixelSize: 8
                        }

                        Text {
                            Layout.fillWidth: true
                            text: "LRA " + mixerBridge.masterLraText
                            color: mixerBridge.masterLraValid
                                   && !mixerBridge.loudnessStale ? Theme.muted : Theme.faint
                            opacity: mixerBridge.masterLraValid
                                     && !mixerBridge.loudnessStale ? 1.0 : 0.55
                            elide: Text.ElideRight
                            font.family: Theme.monoFont
                            font.pixelSize: 8

                            ToolTip.visible: loudnessHover.hovered
                            ToolTip.text: mixerBridge.loudnessStatus
                                          + "\n" + mixerBridge.loudnessAgeText
                                          + "\nA silent or stale reading stays at the -70.0 "
                                          + "floor, never -inf."
                            ToolTip.delay: 300
                            HoverHandler { id: loudnessHover }
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredWidth: 112
                            Layout.maximumWidth: 120
                            Layout.preferredHeight: 4
                            radius: 2
                            color: Theme.track

                            Rectangle {
                                width: parent.width * root.loudnessFraction(
                                           mixerBridge.masterIntegrated,
                                           mixerBridge.masterIntegratedValid
                                           && !mixerBridge.loudnessStale)
                                height: parent.height
                                radius: 2
                                color: mixerBridge.masterIntegratedValid
                                       && !mixerBridge.loudnessStale ? Theme.accent : Theme.faint
                                opacity: mixerBridge.masterIntegratedValid
                                         && !mixerBridge.loudnessStale ? 0.85 : 0.5
                            }
                        }

                        Text {
                            Layout.fillWidth: true
                            text: mixerBridge.selectedDevicesText
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: 8
                            elide: Text.ElideRight
                            ToolTip.visible: masterHover.hovered
                            ToolTip.text: mixerBridge.selectedDevicesText
                                          + "\nSwitch devices from the Devices popup; a failed "
                                          + "switch keeps the previous device."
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
    // Enumeration and switching both run on a worker thread. A failed switch
    // changes nothing audible in the engine, so the previous device stays and
    // the engine's own message is shown.
    Popup {
        id: devicesPopup
        parent: Overlay.overlay
        anchors.centerIn: Overlay.overlay
        width: 440
        height: 400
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

            // Switching can take seconds (the driver may block up to 5 s).
            Rectangle {
                Layout.fillWidth: true
                height: 20
                visible: mixerBridge.devicePending
                radius: Theme.radiusSm
                color: Theme.accentSoft
                border.width: 1
                border.color: Theme.accent

                Text {
                    anchors.fill: parent
                    anchors.leftMargin: 6
                    anchors.rightMargin: 6
                    verticalAlignment: Text.AlignVCenter
                    text: mixerBridge.devicePendingText
                    color: Theme.text
                    elide: Text.ElideRight
                    font.family: Theme.monoFont
                    font.pixelSize: 9
                }
            }

            Text {
                Layout.fillWidth: true
                visible: mixerBridge.deviceResultText !== ""
                text: mixerBridge.deviceResultText
                color: mixerBridge.deviceError !== "" ? Theme.warn : Theme.ok
                wrapMode: Text.WordWrap
                font.family: Theme.uiFont
                font.pixelSize: 9
            }

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: "OUTPUTS (LOOPBACK → DESKTOP)"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    font.letterSpacing: 0.8
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "System default"
                    compact: true
                    implicitHeight: 18
                    enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                    onClicked: mixerBridge.setDevice("desktop", "")
                }
            }

            ListView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: mixerBridge.outputDevices
                delegate: Rectangle {
                    required property string modelData
                    width: ListView.view.width
                    height: 20
                    radius: Theme.radiusSm
                    color: tap.hovered ? Theme.hover : "transparent"

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: 4
                        anchors.rightMargin: 4
                        verticalAlignment: Text.AlignVCenter
                        text: modelData
                        color: modelData === mixerBridge.selectedDesktopDevice ? Theme.accent
                                                                              : Theme.text
                        elide: Text.ElideRight
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }

                    HoverHandler { id: tap }

                    TapHandler {
                        enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                        onTapped: mixerBridge.setDevice("desktop", modelData)
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: "INPUTS (MIC / EXTRA CHANNELS)"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    font.letterSpacing: 0.8
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "System default"
                    compact: true
                    implicitHeight: 18
                    enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                    onClicked: mixerBridge.setDevice("mic", "")
                }
            }

            ListView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: mixerBridge.inputDevices
                delegate: Rectangle {
                    required property string modelData
                    width: ListView.view.width
                    height: 20
                    radius: Theme.radiusSm
                    color: tap.hovered ? Theme.hover : "transparent"

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: 4
                        anchors.rightMargin: 4
                        verticalAlignment: Text.AlignVCenter
                        text: modelData
                        color: modelData === mixerBridge.selectedMicDevice ? Theme.accent
                                                                          : Theme.text
                        elide: Text.ElideRight
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }

                    HoverHandler { id: tap }

                    TapHandler {
                        enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                        onTapped: mixerBridge.setDevice("mic", modelData)
                    }
                }
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.deviceFfiAvailable
                      ? "Click a device to switch it live. The switch opens the new stream "
                        + "before dropping the old one, so a failure changes nothing audible "
                        + "and keeps the previous device. Opening a device can take seconds "
                        + "and runs on a worker thread, never the GUI thread."
                      : "ferrous_audio_set_device is missing from the loaded "
                        + "ferrous_ffi.dll; the list is read-only."
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                wrapMode: Text.WordWrap
            }
        }
    }
}
