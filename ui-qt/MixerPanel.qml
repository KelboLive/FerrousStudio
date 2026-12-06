import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Bottom Mixer dock: real engine channels from ferrous_audio_snapshot, drawn as
// the approved rows (docs/mockups/ui-mixer-obs.html).
//
//   rail  · channels / solo, devices popup, float/close
//   head  · integrated loudness chip · clip latches · loudness reset
//   body  · one or two columns of 34 px rows, then the master block
//
// One consumer: MixerBridge owns the single meter timer (30 Hz focused, 10 Hz
// unfocused) and is the only caller of the destructive snapshot. Loudness runs
// on its own 4 Hz timer (ferrous_audio_loudness / _master_loudness are
// non-destructive), and the slow state JSON is read at 2 Hz for solo,
// master_volume and selected_devices. Nothing in this file calls the FFI and
// nothing polls: every number below is already in the model.
//
// Row count vs width: the rows wrap into the column count this width can hold
// (two columns when a column can still be `minRowWidth` wide, one otherwise — a
// narrow floating mixer), so six channels use the dock's width instead of its
// height. The rows are 34 px whatever happens; see ChannelStrip.qml for the row
// itself and for the meter/ballistics notes.
//
// Hidden dock: `live` is false, so every ChannelStrip disables its Behaviors
// and lands on the current sample. The bridge keeps its snapshot timer (that
// policy is unchanged and belongs to MixerBridge), but a hidden mixer runs no
// QML animation and paints nothing.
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

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0
    // A dock dragged very small must not spill its rows over the frame; the
    // rows scroll (Flickable) and the master block clips.
    clip: true

    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Audio mixer")
    Accessible.description: qsTr("Channels, meters, faders, mute and solo")

    // The mockup's row; Theme.rowForm (36) and Theme.rowDock (30) are the other
    // two heights in the shell and neither is a mixer row.
    readonly property int rowHeight: 34
    // A row keeps every control down to this width: kind mark, 48 px of name,
    // 48 px of meter, a 64 px fader, the gain and the M/S/MON keys.
    readonly property int minRowWidth: 360
    // Two columns only when the second one is still a full row.
    readonly property int meterColumns: (listArea.width >= root.minRowWidth * 2
                                         + Theme.space1) ? 2 : 1

    // A short dock drops the loudness readout lines rather than clipping them:
    // 150 % on a 1366x768 panel leaves the mixer ~170 px, which is a rail, the
    // head, the master row and two rows of channel.
    readonly property bool shortPanel: height < 240

    // The dock's own visibility. Same gate Stats/Performance/Link use for their
    // sampling; KDDW hides the content widget when the dock is closed, and a
    // hidden panel must not animate a single meter.
    readonly property bool live: visible

    // ------------------------------------------------------------------ clips
    // Latches live here, not in the row delegate: a row is created and destroyed
    // with the channel list (a column-count or dock-size change), and a clip
    // that cleared itself on recycle would be a lie. Only a click clears one.
    property var clipIds: []
    readonly property int clipCount: root.clipIds.length

    function isClipped(id) {
        return root.clipIds.indexOf(id) >= 0
    }

    function latchClip(id) {
        if (root.clipIds.indexOf(id) >= 0)
            return
        const next = root.clipIds.slice()
        next.push(id)
        root.clipIds = next
    }

    function clearClip(id) {
        const at = root.clipIds.indexOf(id)
        if (at < 0)
            return
        const next = root.clipIds.slice()
        next.splice(at, 1)
        root.clipIds = next
    }

    function clearAllClips() {
        if (root.clipIds.length > 0)
            root.clipIds = []
    }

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

    // -60..0 dB -> 0..1. Kept public: the master block and the verify cases
    // both use it (and app/src/mixer.rs uses the same mapping).
    function meterFraction(linear) {
        if (linear <= 0.000001)
            return 0
        const db = 20 * Math.log(linear) / Math.Ln10
        return Math.max(0, Math.min(1, (db + 60) / 60))
    }

    // -70..0 LUFS maps to the loudness bar; invalid/stale keeps a dim nub.
    // No longer drawn (the head chip and the master line carry the number) but
    // kept because it is part of the panel's published surface.
    function loudnessFraction(lufs, valid) {
        if (!valid)
            return 0.04
        return Math.max(0.04, Math.min(1, (lufs + 70) / 70))
    }

    // A tinted chip (docs/mockups/README.md radius 999, 9-10 px mono). Passive
    // information only: anything you can act on is a FerrousButton.
    component Chip: Rectangle {
        id: chip
        property string text: ""
        property color tone: Theme.accent
        implicitWidth: chipLabel.implicitWidth + Theme.space3 * 2
        implicitHeight: 20
        radius: Theme.pill(height)
        color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.14)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.45)

        Text {
            id: chipLabel
            anchors.centerIn: parent
            text: chip.text
            color: chip.tone
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
        }
    }

    // The mockup's `.lufs .m` box: a tracked mono kicker over a tabular value,
    // in a bordered well. `dim` is the bridge's own valid/stale state — the
    // box keeps showing the -70 floor text, just fainter.
    component LoudnessBox: Rectangle {
        id: box
        property string label
        property string value
        property string accessibleName
        property bool dim: false

        Layout.preferredHeight: 36
        radius: Theme.radiusSm
        color: Theme.track
        border.width: Theme.borderWidth
        border.color: Theme.lineSoft
        opacity: box.dim ? 0.55 : 1.0

        Column {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            spacing: 1

            Text {
                text: box.label
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 1
            }
            Text {
                text: box.value
                Accessible.role: Accessible.StaticText
                Accessible.name: box.accessibleName
                color: Theme.text
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
            }
        }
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

        // ---------------------------------------------------------------- head
        // The mockup's dock head: the loudness reading at a glance, the clip
        // latches, and the one action that resets a measurement window.
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.controlSm + Theme.space3
            color: "transparent"

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: Theme.space4
                anchors.rightMargin: Theme.space3
                anchors.topMargin: Theme.space2
                anchors.bottomMargin: Theme.space2
                spacing: Theme.space2

                Chip {
                    Layout.alignment: Qt.AlignVCenter
                    // An unset valid bit (silence) or a stale reading shows the
                    // -70.0 floor dimmed, exactly as the master line does.
                    visible: mixerBridge.loudnessAvailable
                    text: "I " + mixerBridge.masterIntegratedText
                    tone: Theme.accent
                    opacity: mixerBridge.masterIntegratedValid
                             && !mixerBridge.loudnessStale ? 1.0 : 0.55

                    ToolTip.visible: loudnessChipHover.hovered
                    ToolTip.text: mixerBridge.loudnessStatus
                                  + "\n" + mixerBridge.loudnessAgeText
                                  + "\nA silent or stale reading stays at the -70.0 "
                                  + "floor, never -inf."
                    ToolTip.delay: 300
                    HoverHandler { id: loudnessChipHover }
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    Layout.alignment: Qt.AlignVCenter
                    visible: root.clipCount > 0
                    text: root.clipCount === 1
                          ? qsTr("1 clip")
                          : qsTr("%1 clips").arg(root.clipCount)
                    compact: true
                    implicitHeight: Theme.controlSm
                    Accessible.name: qsTr("Clear %1 latched clip")
                                     .arg(root.clipCount)
                    Accessible.description: qsTr("Clips stay latched until they are cleared")
                    onClicked: root.clearAllClips()
                    ToolTip.visible: clipChipHover.hovered
                    ToolTip.text: qsTr("Clip latched on %1 channel")
                                  .arg(root.clipCount)
                                  + "\nClick to clear every latch. A meter's own lamp "
                                  + "clears just that channel."
                    ToolTip.delay: 300
                    HoverHandler { id: clipChipHover }
                }

                FerrousButton {
                    Layout.alignment: Qt.AlignVCenter
                    text: qsTr("Reset")
                    compact: true
                    implicitHeight: Theme.controlSm
                    implicitWidth: 52
                    enabled: mixerBridge.loudnessAvailable
                    onClicked: mixerBridge.resetLoudness()
                    ToolTip.visible: resetHover.hovered
                    ToolTip.text: "Reset every loudness window (integrated, short-term, "
                                  + "true peak, LRA)"
                    ToolTip.delay: 400
                    HoverHandler { id: resetHover }
                }
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                anchors.leftMargin: Theme.space3
                anchors.rightMargin: Theme.space3
                height: Theme.dividerWidth
                color: Theme.lineSoft
            }
        }

        // ---------------------------------------------------------------- body
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space3
            Layout.rightMargin: Theme.space3
            Layout.bottomMargin: Theme.space3
            spacing: Theme.space3

            // ------------------------------------------------------------ rows
            // A Flickable + Flow rather than a ListView: the approved form is
            // rows in a band, and the band is wide, so the rows wrap into the
            // number of columns this width can hold. Every channel keeps a
            // delegate alive (a meter must exist even off-screen), which a
            // GridView would not promise.
            Item {
                id: listArea
                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.minimumWidth: 160

                Flickable {
                    id: channelFlick
                    anchors.fill: parent
                    visible: mixerBridge.channelCount > 0
                    contentWidth: width
                    contentHeight: rowFlow.height
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds
                    ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

                    Flow {
                        id: rowFlow
                        width: channelFlick.width
                        spacing: Theme.space1
                        height: childrenRect.height

                        Repeater {
                            model: mixerBridge

                            delegate: ChannelStrip {
                                width: Math.max(1, Math.floor((rowFlow.width
                                                              - (root.meterColumns - 1)
                                                                * Theme.space1)
                                                             / root.meterColumns))
                                height: root.rowHeight

                                channelId: model.channelId
                                // Engine casing, single line, elided; the full
                                // name is in the tooltip. Uppercasing at 10 px
                                // with tracking is what produced
                                // "DESKTOP AUD…" (C09).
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

                                clipped: root.isClipped(model.channelId)
                                live: root.live

                                onVolumeEdited: function (db) {
                                    mixerBridge.setVolumeDb(channelId, db)
                                }
                                onVolumeCommitted: mixerBridge.commitVolume(channelId)
                                onMuteToggled: mixerBridge.setMuted(channelId, !muted)
                                onSoloToggled: function (value) {
                                    mixerBridge.setSolo(channelId, value)
                                }
                                onMonitorCycled: mixerBridge.setMonitor(channelId,
                                                                        (monitor + 1) % 3)
                                onTrackMaskEdited: function (mask) {
                                    mixerBridge.setTracks(channelId, mask)
                                }
                                onDelayChanged: function (ms) {
                                    mixerBridge.setDelayMs(channelId, ms)
                                }
                                onClipLatched: root.latchClip(channelId)
                                onClipCleared: root.clearClip(channelId)
                            }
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
                Layout.preferredWidth: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // ---------------------------------------------------------- master
            // The master is the same ChannelStrip row (`master: true`): same
            // meter, same fader, no M/S/MON. The loudness readouts sit under
            // it, which is the vertical mockup's master strip reflowed for the
            // bottom band.
            ColumnLayout {
                id: masterColumn
                Layout.fillHeight: true
                // The mockup's band gives the master 248 px, not a third of
                // the window: the channel rows keep the room.
                Layout.preferredWidth: 248
                Layout.minimumWidth: 232
                Layout.maximumWidth: 260
                spacing: Theme.space2

                ChannelStrip {
                    id: masterRow
                    Layout.fillWidth: true
                    Layout.preferredHeight: root.rowHeight
                    master: true
                    channelId: "master"
                    label: qsTr("Master")
                    kindLabel: "MASTER"
                    volumeDb: mixerBridge.masterVolumeDb
                    volumeEnabled: mixerBridge.masterVolumeFfiAvailable
                    volumeTooltip: mixerBridge.masterVolumeFfiAvailable
                                   ? qsTr("Master gain (post-mix) %1")
                                     .arg(mixerBridge.masterGainText)
                                     + "\nApplies to every track and the monitor mix."
                                   : qsTr("ferrous_audio_set_master_volume is missing")
                    active: true
                    peak: mixerBridge.masterPeak
                    rms: mixerBridge.masterRms
                    held: mixerBridge.masterHeld
                    integrated: mixerBridge.masterIntegrated
                    integratedValid: mixerBridge.masterIntegratedValid
                    integratedText: mixerBridge.masterIntegratedText
                    clipped: root.isClipped("master")
                    live: root.live

                    onVolumeEdited: function (db) {
                        mixerBridge.setMasterVolumeDb(db)
                    }
                    onVolumeCommitted: mixerBridge.commitMasterVolume()
                    onClipLatched: root.latchClip("master")
                    onClipCleared: root.clearClip("master")
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    Text {
                        Layout.alignment: Qt.AlignBottom
                        text: "PK"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 0.6
                    }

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

                    Item { Layout.fillWidth: true }

                    Text {
                        Layout.alignment: Qt.AlignBottom
                        Layout.maximumWidth: 132
                        text: "RMS " + mixerBridge.masterRmsText
                        Accessible.role: Accessible.StaticText
                        Accessible.name: qsTr("Master RMS %1").arg(mixerBridge.masterRmsText)
                        color: Theme.faint
                        elide: Text.ElideRight
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }
                }

                // EBU R128 master loudness, the mockup's three boxed readouts
                // (INT / TP / LRA). An unset valid bit or a reading older than
                // 5 s dims that box, never drops it: the -70 floor text stays,
                // never -inf.
                RowLayout {
                    Layout.fillWidth: true
                    visible: !root.shortPanel
                    spacing: Theme.space2

                    HoverHandler { id: loudnessHover }
                    ToolTip.visible: loudnessHover.hovered
                    ToolTip.text: mixerBridge.loudnessStatus
                                  + "\n" + mixerBridge.loudnessAgeText
                                  + "\nA silent or stale reading stays at the -70.0 "
                                  + "floor, never -inf."
                    ToolTip.delay: 300

                    LoudnessBox {
                        Layout.fillWidth: true
                        label: qsTr("INT")
                        value: mixerBridge.masterIntegratedText
                        accessibleName: qsTr("Master integrated loudness %1 LUFS")
                                        .arg(mixerBridge.masterIntegratedText)
                        dim: !mixerBridge.masterIntegratedValid
                             || mixerBridge.loudnessStale
                    }
                    LoudnessBox {
                        Layout.fillWidth: true
                        label: qsTr("TP")
                        value: mixerBridge.masterTruePeakText
                        accessibleName: qsTr("Master true peak %1 dBTP")
                                        .arg(mixerBridge.masterTruePeakText)
                        dim: !mixerBridge.masterTruePeakValid
                             || mixerBridge.loudnessStale
                    }
                    LoudnessBox {
                        Layout.fillWidth: true
                        label: qsTr("LRA")
                        value: mixerBridge.masterLraText
                        accessibleName: qsTr("Master loudness range %1 LU")
                                        .arg(mixerBridge.masterLraText)
                        dim: !mixerBridge.masterLraValid
                             || mixerBridge.loudnessStale
                    }
                }

                Text {
                    Layout.fillWidth: true
                    text: mixerBridge.selectedDevicesText
                    color: Theme.muted
                    elide: Text.ElideRight
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta

                    ToolTip.visible: devicesHover.hovered
                    ToolTip.text: mixerBridge.selectedDevicesText
                                  + "\nSwitch devices from the Devices popup; a failed "
                                  + "switch keeps the previous device."
                    ToolTip.delay: 400
                    HoverHandler { id: devicesHover }
                }

                Item { Layout.fillHeight: true }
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
        padding: Theme.space3
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        // Keyboard entry: opening the device list puts focus on the output
        // rows so arrows/Enter work immediately (mouse opens keep the ring
        // off, because forceActiveFocus uses the "other" reason).
        onOpened: {
            root.syncDeviceSelection()
            outputDeviceList.forceActiveFocus()
        }

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radius
            border.width: Theme.borderWidth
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
                Layout.preferredHeight: 20
                visible: mixerBridge.devicePending
                radius: Theme.radiusSm
                color: Theme.accentSoft
                border.width: Theme.borderWidth
                border.color: Theme.accent

                Text {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space2
                    anchors.rightMargin: Theme.space2
                    verticalAlignment: Text.AlignVCenter
                    text: mixerBridge.devicePendingText
                    color: Theme.text
                    elide: Text.ElideRight
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }

            // A device switch result: success stays a quiet line; a refusal is a
            // banner with the bridge's own sentence.
            Text {
                Layout.fillWidth: true
                visible: mixerBridge.deviceResultText !== "" && mixerBridge.deviceError === ""
                text: mixerBridge.deviceResultText
                color: Theme.ok
                wrapMode: Text.WordWrap
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
            }

            FerrousBanner {
                Layout.fillWidth: true
                active: mixerBridge.deviceError !== ""
                tone: "warn"
                title: mixerBridge.deviceResultText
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
                    height: Theme.rowTable
                    radius: Theme.radiusXs
                    color: tapOut.hovered ? Theme.hover : "transparent"
                    border.width: ListView.isCurrentItem && outputDeviceList.activeFocus
                                  ? Theme.focusWidth : 0
                    border.color: Theme.text

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: Theme.space2
                        anchors.rightMargin: Theme.space2
                        verticalAlignment: Text.AlignVCenter
                        text: modelData
                        color: modelData === mixerBridge.selectedDesktopDevice ? Theme.accent
                                                                               : Theme.text
                        elide: Text.ElideRight
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }

                    HoverHandler { id: tapOut }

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
                    height: Theme.rowTable
                    radius: Theme.radiusXs
                    color: tapIn.hovered ? Theme.hover : "transparent"
                    border.width: ListView.isCurrentItem && inputDeviceList.activeFocus
                                  ? Theme.focusWidth : 0
                    border.color: Theme.text

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: Theme.space2
                        anchors.rightMargin: Theme.space2
                        verticalAlignment: Text.AlignVCenter
                        text: modelData
                        color: modelData === mixerBridge.selectedMicDevice ? Theme.accent
                                                                          : Theme.text
                        elide: Text.ElideRight
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }

                    HoverHandler { id: tapIn }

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
