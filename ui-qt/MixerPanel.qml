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

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    // A short dock drops the master loudness block (I / TP / LRA / bar) rather
    // than clipping it: 150 % on a 1366x768 panel leaves the mixer ~170 px.
    readonly property bool shortPanel: height < 240

    // Index of `selected` in a QStringList-backed model (or -1).
    function deviceIndex(list, selected) {
        for (let i = 0; i < list.length; ++i) {
            if (list[i] === selected)
                return i
        }
        return -1
    }

    // Keep the current row on the engine's device without fighting the
    // keyboard: while the list has focus the arrows own currentIndex.
    function syncDeviceSelection() {
        if (!outputDeviceList.activeFocus) {
            const i = root.deviceIndex(mixerBridge.outputDevices,
                                       mixerBridge.selectedDesktopDevice)
            if (i >= 0 && outputDeviceList.currentIndex !== i)
                outputDeviceList.currentIndex = i
        }
        if (!inputDeviceList.activeFocus) {
            const j = root.deviceIndex(mixerBridge.inputDevices,
                                       mixerBridge.selectedMicDevice)
            if (j >= 0 && inputDeviceList.currentIndex !== j)
                inputDeviceList.currentIndex = j
        }
    }

    // --verify helpers (the same path the keys use).
    function activateDevice(kind, index) {
        const list = kind === "mic" ? mixerBridge.inputDevices : mixerBridge.outputDevices
        if (index < 0 || index >= list.length)
            return false
        mixerBridge.setDevice(kind, list[index])
        return true
    }

    function selectedDesktopIndex() {
        return root.deviceIndex(mixerBridge.outputDevices,
                                mixerBridge.selectedDesktopDevice)
    }

    function openDevicesPopup() {
        devicesPopup.open()
    }

    function closeDevicesPopup() {
        devicesPopup.close()
    }

    readonly property bool devicesOpen: devicesPopup.opened

    readonly property alias outputDeviceListRef: outputDeviceList
    readonly property alias inputDeviceListRef: inputDeviceList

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
        spacing: 0

        DockRail {
            Layout.fillWidth: true
            active: root.dockActive
            label: !mixerBridge.available
                   ? qsTr("No audio FFI")
                   : mixerBridge.channelCount === 1
                     ? qsTr("1 channel")
                     : qsTr("%1 channels").arg(mixerBridge.channelCount)
            detail: mixerBridge.anySolo ? mixerBridge.soloStatus
                    : (mixerBridge.trackCount > 0
                       ? qsTr("%1 tracks").arg(mixerBridge.trackCount) : "")
            showEdit: true
            editGlyph: "\uE713"
            editTooltip: qsTr("Audio devices")
            editAccessibleName: qsTr("Audio devices")
            onEditRequested: {
                devicesPopup.open()
                mixerBridge.refreshDevices()
            }
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space3
            spacing: Theme.space3

            RowLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: Theme.space3

                Item {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 140

                    ListView {
                        id: channelList
                        anchors.fill: parent
                        orientation: ListView.Horizontal
                        spacing: Theme.space3
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        model: mixerBridge

                        delegate: ChannelStrip {
                            width: 92
                            height: channelList.height
                            channelId: model.channelId
                            // Engine casing, single line, elided; the full name
                            // is in the tooltip. Uppercasing at 10 px with
                            // tracking is what produced "DESKTOP AUD…" (C09).
                            label: model.name !== "" ? model.name : model.channelId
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

                    FerrousEmptyState {
                        anchors.fill: parent
                        visible: mixerBridge.channelCount === 0
                        glyph: "\uE8D6"
                        title: mixerBridge.available ? qsTr("No mixer channels yet")
                                                     : qsTr("Audio mixer unavailable")
                        body: mixerBridge.available
                              ? qsTr("The engine has not published its audio mixer.")
                              : qsTr("ferrous_ffi.dll has no audio snapshot entry points.")
                        primaryText: qsTr("Retry")
                        secondaryText: qsTr("Diagnostics")
                        onPrimaryClicked: mixerBridge.refreshDevices()
                        onSecondaryClicked: root.dockCommand("diagnostics")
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
                    Layout.preferredWidth: 176
                    Layout.maximumWidth: 200
                    Layout.minimumWidth: 176
                    Layout.fillHeight: true
                    spacing: Theme.space2

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Text {
                            text: qsTr("Master")
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontBody
                            font.weight: Font.DemiBold
                        }

                        Item { Layout.fillWidth: true }

                        FerrousButton {
                            text: qsTr("Reset")
                            compact: true
                            implicitHeight: Theme.controlSm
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
                    spacing: Theme.space3

                    // Master fader: ferrous_audio_set_master_volume, the post-mix
                    // gain for every track and the monitor mix.
                    Slider {
                        id: masterFader
                        Layout.fillHeight: true
                        Layout.minimumHeight: 0
                        Layout.preferredHeight: 32
                        Layout.preferredWidth: 26
                        orientation: Qt.Vertical
                        hoverEnabled: true
                        enabled: mixerBridge.masterVolumeFfiAvailable
                        from: -60
                        to: 6
                        value: mixerBridge.masterVolumeDb
                        Accessible.role: Accessible.Slider
                        Accessible.name: qsTr("Master volume")
                        Accessible.description: mixerBridge.masterVolumeDb.toFixed(1)
                                                + " dB, minus 60 to plus 6"
                        onMoved: mixerBridge.setMasterVolumeDb(value)
                        onPressedChanged: {
                            if (!pressed)
                                mixerBridge.commitMasterVolume()
                        }

                        background: Rectangle {
                            x: (masterFader.width - 6) / 2
                            y: 0
                            width: 6
                            height: masterFader.height
                            radius: 3
                            color: Theme.track

                            Rectangle {
                                y: (1 - masterFader.visualPosition) * masterFader.height
                                width: parent.width
                                height: (1 - masterFader.visualPosition) * masterFader.height
                                radius: 3
                                color: !masterFader.enabled ? Theme.faint
                                       : masterFader.pressed ? Theme.accent : Theme.accentDim
                            }
                        }

                        handle: Rectangle {
                            x: (masterFader.width - width) / 2
                            y: (1 - masterFader.visualPosition) * (masterFader.height - height)
                            width: 20
                            height: 10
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
                        spacing: Theme.space1

                        Item { Layout.fillHeight: true }

                        // The one hero number in the master (C09).
                        Text {
                            text: mixerBridge.masterPeakText
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("Master peak %1").arg(text)
                            color: Theme.text
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontHeading
                            font.weight: Font.DemiBold
                        }

                        Text {
                            text: "rms " + mixerBridge.masterRmsText
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("Master RMS %1").arg(mixerBridge.masterRmsText)
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                        }

                        Text {
                            text: "gain " + mixerBridge.masterGainText
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("Master gain %1").arg(mixerBridge.masterGainText)
                            color: mixerBridge.masterVolumeFfiAvailable ? Theme.muted
                                                                       : Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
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
                            visible: !root.shortPanel
                            text: "I    " + mixerBridge.masterIntegratedText
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("Master integrated loudness %1")
                                            .arg(mixerBridge.masterIntegratedText)
                            color: mixerBridge.masterIntegratedValid
                                   && !mixerBridge.loudnessStale ? Theme.text : Theme.faint
                            opacity: mixerBridge.masterIntegratedValid
                                     && !mixerBridge.loudnessStale ? 1.0 : 0.55
                            elide: Text.ElideRight
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                        }

                        Text {
                            Layout.fillWidth: true
                            visible: !root.shortPanel
                            text: "TP  " + mixerBridge.masterTruePeakText
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("Master true peak %1")
                                            .arg(mixerBridge.masterTruePeakText)
                            color: mixerBridge.masterTruePeakValid
                                   && !mixerBridge.loudnessStale ? Theme.muted : Theme.faint
                            opacity: mixerBridge.masterTruePeakValid
                                     && !mixerBridge.loudnessStale ? 1.0 : 0.55
                            elide: Text.ElideRight
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                        }

                        Text {
                            Layout.fillWidth: true
                            visible: !root.shortPanel
                            text: "LRA " + mixerBridge.masterLraText
                            Accessible.role: Accessible.StaticText
                            Accessible.name: qsTr("Master loudness range %1")
                                            .arg(mixerBridge.masterLraText)
                            color: mixerBridge.masterLraValid
                                   && !mixerBridge.loudnessStale ? Theme.muted : Theme.faint
                            opacity: mixerBridge.masterLraValid
                                     && !mixerBridge.loudnessStale ? 1.0 : 0.55
                            elide: Text.ElideRight
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta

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
                            visible: !root.shortPanel
                            Layout.preferredWidth: 112
                            Layout.maximumWidth: 120
                            Layout.preferredHeight: 4
                            radius: 2
                            color: Theme.track
                            Accessible.role: Accessible.ProgressBar
                            Accessible.name: qsTr("Master loudness meter")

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
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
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

        // Keyboard entry: opening the device list puts focus on the output
        // rows so arrows/Enter work immediately (mouse opens keep the ring
        // off, because forceActiveFocus uses the "other" reason).
        onOpened: {
            root.syncDeviceSelection()
            outputDeviceList.forceActiveFocus()
        }

        background: Rectangle {
            color: Theme.panelFill
            radius: Theme.radius
            border.width: 1
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space3

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: "AUDIO DEVICES"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.bold: true
                    font.letterSpacing: 1.2
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "Refresh"
                    compact: true
                    implicitHeight: Theme.controlSm
                    onClicked: mixerBridge.refreshDevices()
                }
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.devicesStatus
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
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
                    font.pixelSize: Theme.fontMicro
                }
            }

            Text {
                Layout.fillWidth: true
                visible: mixerBridge.deviceResultText !== ""
                text: mixerBridge.deviceResultText
                color: mixerBridge.deviceError !== "" ? Theme.warn : Theme.ok
                wrapMode: Text.WordWrap
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
            }

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: "OUTPUTS (LOOPBACK → DESKTOP)"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 0.8
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "System default"
                    compact: true
                    implicitHeight: Theme.controlSm
                    enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                    onClicked: mixerBridge.setDevice("desktop", "")
                }
            }

            ListView {
                id: outputDeviceList
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: mixerBridge.outputDevices

                // Keyboard surface: the list is a Tab stop, arrows move the
                // current row, Enter/Space switch. The ring shows only for
                // keyboard focus.
                activeFocusOnTab: true
                keyNavigationEnabled: true
                Accessible.role: Accessible.List
                Accessible.name: qsTr("Desktop audio output device")
                Accessible.description: qsTr("Use the arrow keys and Enter to switch output")
                Keys.onReturnPressed: root.activateDevice("desktop", currentIndex)
                Keys.onEnterPressed: root.activateDevice("desktop", currentIndex)
                Keys.onSpacePressed: root.activateDevice("desktop", currentIndex)

                onCountChanged: root.syncDeviceSelection()

                delegate: Rectangle {
                    required property string modelData
                    width: ListView.view.width
                    height: 20
                    radius: Theme.radiusSm
                    color: tap.hovered ? Theme.hover : "transparent"
                    border.width: ListView.isCurrentItem && outputDeviceList.activeFocus
                                  ? 2 : 0
                    border.color: Theme.text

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
                        font.pixelSize: Theme.fontMeta
                    }

                    HoverHandler { id: tap }

                    TapHandler {
                        enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                        onTapped: {
                            outputDeviceList.currentIndex = index
                            mixerBridge.setDevice("desktop", modelData)
                        }
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: "INPUTS (MIC / EXTRA CHANNELS)"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 0.8
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "System default"
                    compact: true
                    implicitHeight: Theme.controlSm
                    enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                    onClicked: mixerBridge.setDevice("mic", "")
                }
            }

            ListView {
                id: inputDeviceList
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: mixerBridge.inputDevices

                activeFocusOnTab: true
                keyNavigationEnabled: true
                Accessible.role: Accessible.List
                Accessible.name: qsTr("Microphone input device")
                Accessible.description: qsTr("Use the arrow keys and Enter to switch input")
                Keys.onReturnPressed: root.activateDevice("mic", currentIndex)
                Keys.onEnterPressed: root.activateDevice("mic", currentIndex)
                Keys.onSpacePressed: root.activateDevice("mic", currentIndex)

                onCountChanged: root.syncDeviceSelection()

                delegate: Rectangle {
                    required property string modelData
                    width: ListView.view.width
                    height: 20
                    radius: Theme.radiusSm
                    color: tap.hovered ? Theme.hover : "transparent"
                    border.width: ListView.isCurrentItem && inputDeviceList.activeFocus
                                  ? 2 : 0
                    border.color: Theme.text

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
                        font.pixelSize: Theme.fontMeta
                    }

                    HoverHandler { id: tap }

                    TapHandler {
                        enabled: mixerBridge.deviceFfiAvailable && !mixerBridge.devicePending
                        onTapped: {
                            inputDeviceList.currentIndex = index
                            mixerBridge.setDevice("mic", modelData)
                        }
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
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }
        }
    }

    // The engine's selected device can change under the popup (2 Hz state
    // JSON, or a switch completing). Keep the current row in sync while the
    // list does not own the keyboard.
    Connections {
        target: mixerBridge
        function onStateChanged() {
            if (devicesPopup.opened)
                root.syncDeviceSelection()
        }
    }
}
