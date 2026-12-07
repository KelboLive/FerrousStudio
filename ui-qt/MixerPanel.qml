import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Bottom Mixer dock, drawn as the mockup's audio band
// (docs/mockups/ui-studio-v4.html ".dockh" :246-253 and ".mixband" :107-149):
//
//   header  one row, owned by the KDDW title bar: kicker AUDIO, the loudness and
//           rate chips, then the clip and Reset chips (DockActions registers the
//           three pieces; the dock stays titled "Mixer" for layout files)
//   band    two channel columns and the 248 px master block, split by 1 px
//           Theme.border hairlines; rows are 34 px ChannelStrips (who | hmeter |
//           volcol | one 22 px key), the master carries its own 9 px meter,
//           fader, INT/TP/LRA boxes and loudness chip
//
// One consumer: MixerBridge owns the single meter timer (30 Hz focused, 10 Hz
// unfocused) and is the only caller of the destructive snapshot. Loudness runs
// on its own 4 Hz timer (ferrous_audio_loudness / _master_loudness are
// non-destructive), and the slow state JSON is read at 2 Hz for solo,
// master_volume and selected_devices. Nothing in this file calls the FFI and
// nothing polls: every number below is already in the model.
//
// Row count vs width: the rows fold into the number of columns this width can
// hold (two when a column can still be `minRowWidth` wide, one otherwise — a
// narrow floating mixer), so six channels use the dock's width instead of its
// height. The rows are 34 px whatever happens; see ChannelStrip.qml for the row
// itself and for the meter/ballistics notes.
//
// Numbers, and where they come from (nothing is invented):
//   loudness chip    mixerBridge.masterIntegratedText (real EBU R128 I), and
//                    "— LUFS" while the reading is absent or stale
//   48 kHz           the engine's fixed mixer rate, crates/ferrous-audio
//                    SAMPLE_RATE = 48_000; devices are resampled to it. It is a
//                    compile-time constant, not a per-device value, and the
//                    bridge does not expose it, so the chip is a constant
//   clip chip        root.clipCount (the latches this panel owns)
//   master gain      mixerBridge.masterGainText
//   INT/TP/LRA       mixerBridge.masterIntegrated/TruePeak/LraText, "—" when the
//                    valid bit is unset or the window is stale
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

    // The mockup's row (`.mrow{height:34px}`); Theme.rowForm (36) and
    // Theme.rowDock (30) are the other two heights in the shell.
    readonly property int rowHeight: 34
    // A row keeps every control down to this width: 7 px inset, 12 px kind
    // mark, a 30 px name, the three 11 px track chips, a 40 px meter, the
    // 70 px volcol (rail + `.db`), the 22 px key and 5 px of right padding
    // (`minmax` widths from `.mrow` / `.who` / `.volcol`).
    readonly property int minRowWidth: 256
    // `.mixband{grid-template-columns:...minmax(0,248px)}`.
    readonly property int masterWidth: 248
    // `.mcol{padding:4px 6px}`.
    readonly property int bandPadV: 4
    readonly property int bandPadH: 6
    // Two columns only when the second one is still a full row.
    readonly property int meterColumns: band.meters

    // The master block is ~150 px (top row, meter, fader, LUFS boxes, chip
    // row) under the 30 px header. Below that the LUFS boxes are dropped
    // rather than clipped: 150 % on a 1366x768 panel leaves a short dock.
    // The band is 182 px including the 30 px header, so the guest is ~151.
    // The master column needs 143 px for the meter, INT/TP/LRA boxes and
    // keys; the old 178 threshold compared the guest height against the
    // whole dock and hid the boxes at the default layout.
    readonly property bool shortPanel: height < Theme.scaled(143)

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

    // -------------------------------------------------------------- selection
    // UI-only, like the mockup's `.mrow.on`: clicking a row selects it. The
    // engine has no selected-channel concept, so this never leaves the shell.
    property string selectedId: ""

    function selectChannel(id) {
        root.selectedId = id
    }

    // ---------------------------------------------------------------- loudness
    // One gate for "the bridge has a reading": the valid bit and the 5 s stale
    // mark. Without it every surface shows an em dash — never a made-up number.
    readonly property bool integratedValid: mixerBridge.loudnessAvailable
                                            && mixerBridge.masterIntegratedValid
                                            && !mixerBridge.loudnessStale

    // `-14.0 LUFS` from the bridge; ABSENT while the reading is absent or stale
    // (owner calm-dashboard pass: an em dash in a chip reads as a broken meter).
    readonly property string integratedChipText: root.integratedValid
                                                 ? mixerBridge.masterIntegratedText
                                                 : ""

    // The LUFS boxes carry the number only (the label says the unit).
    function unitless(text) {
        return text.replace(/\s+(LUFS|dBTP|LU)$/, "")
    }

    function loudnessValue(text, valid) {
        return valid ? root.unitless(text) : "\u2014"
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

    // -60..0 dB -> 0..1. Kept public: the verify cases use it (and
    // app/src/mixer.rs uses the same mapping).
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

    // ------------------------------------------------------------------ header
    // The mockup's `.dockh` lead half (".chip.acc" loudness, plain rate). The
    // chips are facts, not controls: `48 kHz` is the engine's fixed mixer rate
    // (crates/ferrous-audio/src/lib.rs:47) and the loudness chip is the bridge's
    // own integrated reading, dimmed while it is stale.
    Component {
        id: mixerLead

        Row {
            spacing: 7

            FerrousChip {
                id: headerLoudness
                text: root.integratedChipText
                tone: "acc"
                visible: root.integratedValid

                HoverHandler { id: headerLoudnessHover }
                ToolTip.visible: headerLoudnessHover.hovered
                ToolTip.text: mixerBridge.loudnessStatus
                              + "\n" + mixerBridge.loudnessAgeText
                              + "\nMaster integrated (I) loudness. A silent or stale "
                              + "window reads \u2014, never a made-up number."
                ToolTip.delay: 300
            }

            FerrousChip {
                id: headerRate
                text: "48 kHz"

                HoverHandler { id: headerRateHover }
                ToolTip.visible: headerRateHover.hovered
                ToolTip.text: qsTr("Engine mixer rate: 48 kHz (ferrous_audio "
                                   + "SAMPLE_RATE, fixed at build time). Capture "
                                   + "devices are resampled to it.")
                ToolTip.delay: 300
            }
        }
    }

    // The mockup's right half: the clip latches (only while any is latched) and
    // the one action that resets a measurement window.
    Component {
        id: mixerActions

        Row {
            spacing: 7

            FerrousChip {
                id: headerClips
                visible: root.clipCount > 0
                text: root.clipCount === 1 ? qsTr("1 clip latched")
                                           : qsTr("%1 clips latched").arg(root.clipCount)
                tone: "clip"
                onClicked: root.clearAllClips()

                HoverHandler { id: headerClipsHover }
                ToolTip.visible: headerClipsHover.hovered
                ToolTip.text: qsTr("Clip latched on %1 channel").arg(root.clipCount)
                              + "\nClick to clear every latch. A meter's own cap "
                              + "clears just that channel."
                ToolTip.delay: 300
            }

            FerrousChip {
                id: headerReset
                // No loudness FFI means no window to reset: the chip would be a
                // dead control, so it is absent rather than disabled.
                visible: mixerBridge.loudnessAvailable
                text: qsTr("Reset")
                onClicked: mixerBridge.resetLoudness()

                HoverHandler { id: headerResetHover }
                ToolTip.visible: headerResetHover.hovered
                ToolTip.text: "Reset every loudness window (integrated, short-term, "
                              + "true peak, LRA)"
                ToolTip.delay: 400
            }
        }
    }

    Component.onCompleted: {
        // Vocabulary pass: the tab, the title bar kicker and the palette all say
        // "Mixer" (the mockup's AUDIO kicker was the only place using another word).
        DockActions.registerLead("Mixer", mixerLead)
        DockActions.register("Mixer", mixerActions)
    }
    Component.onDestruction: {
        DockActions.unregisterLead("Mixer")
        DockActions.unregister("Mixer")
    }

    // ------------------------------------------------------------------- band
    // `.mixband{grid-template-columns:minmax(0,1fr) minmax(0,1fr)
    // minmax(0,248px);gap:1px;background:var(--line)}`: the 1 px grid is the
    // theme's border showing between the panel-filled columns.
    Rectangle {
        id: band

        anchors.fill: parent
        color: Theme.panelFill
        clip: true

        readonly property int hairline: Theme.dividerWidth
        readonly property int rowsWidth: Math.max(0, width - root.masterWidth - hairline)
        readonly property int contentWidth: Math.max(1, rowsWidth - root.bandPadH * 2)
        readonly property int meters: contentWidth >= root.minRowWidth * 2 + hairline ? 2 : 1
        // The mockup's 3 + 3 split: the first column takes ceil(n / columns).
        readonly property int perColumn: Math.max(1, Math.ceil(mixerBridge.channelCount
                                                               / meters))
        readonly property int columnWidth: Math.max(1, Math.floor((contentWidth
                                                                   - (meters - 1) * hairline)
                                                                  / meters))

        function columnOf(index) {
            return Math.floor(index / perColumn)
        }

        function rowOf(index) {
            return index % perColumn
        }

        // The channel rows: one delegate per channel, positioned into the
        // columns this width holds. A Flickable (not a ListView) because every
        // meter must stay alive even when the dock is short and the rows
        // scroll.
        Flickable {
            id: channelFlick

            x: root.bandPadH
            y: root.bandPadV
            width: band.contentWidth
            height: Math.max(1, band.height - root.bandPadV * 2)
            contentWidth: width
            contentHeight: Math.max(height, band.perColumn * root.rowHeight)
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }
            visible: mixerBridge.channelCount > 0

            Item {
                id: rowsItem

                width: channelFlick.width
                height: Math.max(channelFlick.height, band.perColumn * root.rowHeight)

                Repeater {
                    model: mixerBridge

                    delegate: ChannelStrip {
                        width: band.columnWidth
                        height: root.rowHeight
                        x: band.columnOf(index) * (band.columnWidth + band.hairline)
                        y: band.rowOf(index) * root.rowHeight
                        visible: band.columnOf(index) < band.meters

                        channelId: model.channelId
                        // Engine casing, single line, elided; the full name is
                        // in the tooltip.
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

                        // `.trs` draws three chips, as the mockup does; the
                        // rest of the real mask is on the row menu/tooltip.
                        trackChips: Math.min(3, mixerBridge.trackCount)
                        selected: root.selectedId === model.channelId

                        clipped: root.isClipped(model.channelId)
                        live: root.live

                        onSelectedClicked: root.selectChannel(model.channelId)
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

        // The 1 px gutter between the two channel columns.
        Rectangle {
            visible: band.meters > 1 && mixerBridge.channelCount > 0
            x: root.bandPadH + band.columnWidth
            y: 0
            width: band.hairline
            height: band.height
            color: Theme.border
        }

        FerrousEmptyState {
            anchors.fill: channelFlick
            visible: mixerBridge.channelCount === 0
            // FerrousEmptyState maps this code point to the sheet's "speaker"
            // (ui-qt/icons) and draws the vector; the call site keeps passing
            // the literal it always has.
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

        // The 1 px gutter in front of the master block.
        Rectangle {
            x: masterBlock.x - band.hairline
            y: 0
            width: band.hairline
            height: band.height
            color: Theme.border
        }

        // ------------------------------------------------------------- master
        // `.master{background:#0d1019;padding:8px 10px;display:grid;gap:7px}`.
        // No LIMITER row: the ABI has no limiter field (owner decision D3).
        // No M / ◉ keys either: the audio ABI has no master mute or master
        // monitor, and a key with nothing behind it is a dead control. The
        // devices popup (which used to hang off the deleted dock rail) lives in
        // the keys row, where the mockup draws the mixer's own controls.
        Rectangle {
            id: masterBlock

            x: Math.max(0, band.width - root.masterWidth)
            y: 0
            width: Math.min(root.masterWidth, band.width)
            height: band.height
            color: Theme.mockMaster
            clip: true

            ColumnLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                anchors.topMargin: 8
                anchors.bottomMargin: 8
                spacing: 7

                // `.master .top`: kicker + the post-mix gain readout.
                Item {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 22

                    Text {
                        id: masterKicker
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        text: "Master"
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        font.capitalization: Font.AllUppercase
                        font.letterSpacing: 1.2
                        Accessible.ignored: true

                        HoverHandler { id: masterKickerHover }
                        ToolTip.visible: masterKickerHover.hovered
                        ToolTip.text: qsTr("%1 channels \u00b7 %2 tracks")
                                      .arg(mixerBridge.channelCount)
                                      .arg(mixerBridge.trackCount)
                                      + (mixerBridge.anySolo ? "\n" + mixerBridge.soloStatus : "")
                                      + "\nPeak " + mixerBridge.masterPeakText
                                      + " \u00b7 RMS " + mixerBridge.masterRmsText
                                      + "\n" + mixerBridge.statusText
                        ToolTip.delay: 400
                    }

                    FerrousChip {
                        id: masterGainChip
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        text: mixerBridge.masterGainText

                        HoverHandler { id: masterGainHover }
                        ToolTip.visible: masterGainHover.hovered
                        ToolTip.text: mixerBridge.masterVolumeFfiAvailable
                                      ? qsTr("Post-mix master gain %1, applied to every "
                                             + "track and the monitor mix")
                                        .arg(mixerBridge.masterGainText)
                                      : qsTr("ferrous_audio_set_master_volume is missing")
                        ToolTip.delay: 400
                    }
                }

                // `.master .hmeter{height:9px}` — the same painter/ballistics as
                // the rows (ChannelStrip's meter form).
                ChannelStrip {
                    id: masterMeter

                    form: "meter"
                    Layout.fillWidth: true
                    Layout.preferredHeight: 9

                    master: true
                    channelId: "master"
                    label: qsTr("Master")
                    kindLabel: "MASTER"
                    peak: mixerBridge.masterPeak
                    rms: mixerBridge.masterRms
                    held: mixerBridge.masterHeld
                    clipped: root.isClipped("master")
                    live: root.live

                    onClipLatched: root.latchClip("master")
                    onClipCleared: root.clearClip("master")
                }

                // The master fader. The mockup draws the master's gain as a
                // readout only; the post-mix gain is a shipped control, so it
                // is kept as the same rail the rows use rather than lost.
                ChannelStrip {
                    id: masterFader

                    form: "fader"
                    Layout.fillWidth: true
                    Layout.preferredHeight: 12

                    master: true
                    label: qsTr("Master")
                    volumeDb: mixerBridge.masterVolumeDb
                    volumeEnabled: mixerBridge.masterVolumeFfiAvailable
                    volumeTooltip: mixerBridge.masterVolumeFfiAvailable
                                   ? qsTr("Master gain (post-mix) %1")
                                     .arg(mixerBridge.masterGainText)
                                     + "\nApplies to every track and the monitor mix."
                                   : qsTr("ferrous_audio_set_master_volume is missing")

                    onVolumeEdited: function (db) {
                        mixerBridge.setMasterVolumeDb(db)
                    }
                    onVolumeCommitted: mixerBridge.commitMasterVolume()
                }

                // `.master .lufs`: INT / TP / LRA boxes. An unset valid bit or a
                // reading older than 5 s dims the box and shows —, never a
                // fabricated floor.
                RowLayout {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 34
                    visible: !root.shortPanel
                    spacing: 5

                    HoverHandler { id: lufsHover }
                    ToolTip.visible: lufsHover.hovered
                    ToolTip.text: mixerBridge.loudnessStatus
                                  + "\n" + mixerBridge.loudnessAgeText
                                  + "\nA box with no current reading shows \u2014."
                    ToolTip.delay: 300

                    LoudnessBox {
                        Layout.fillWidth: true
                        label: qsTr("INT")
                        value: root.loudnessValue(mixerBridge.masterIntegratedText,
                                                  root.integratedValid)
                        dim: !root.integratedValid
                        accessibleName: root.integratedValid
                                        ? qsTr("Master integrated loudness %1 LUFS")
                                          .arg(root.unitless(mixerBridge.masterIntegratedText))
                                        : qsTr("Master integrated loudness: no reading")
                    }

                    LoudnessBox {
                        Layout.fillWidth: true
                        label: qsTr("TP")
                        value: root.loudnessValue(mixerBridge.masterTruePeakText,
                                                  mixerBridge.masterTruePeakValid
                                                  && !mixerBridge.loudnessStale)
                        dim: !mixerBridge.masterTruePeakValid || mixerBridge.loudnessStale
                        accessibleName: mixerBridge.masterTruePeakValid
                                        && !mixerBridge.loudnessStale
                                        ? qsTr("Master true peak %1 dBTP")
                                          .arg(root.unitless(mixerBridge.masterTruePeakText))
                                        : qsTr("Master true peak: no reading")
                    }

                    LoudnessBox {
                        Layout.fillWidth: true
                        label: qsTr("LRA")
                        value: root.loudnessValue(mixerBridge.masterLraText,
                                                  mixerBridge.masterLraValid
                                                  && !mixerBridge.loudnessStale)
                        dim: !mixerBridge.masterLraValid || mixerBridge.loudnessStale
                        accessibleName: mixerBridge.masterLraValid
                                        && !mixerBridge.loudnessStale
                                        ? qsTr("Master loudness range %1 LU")
                                          .arg(root.unitless(mixerBridge.masterLraText))
                                        : qsTr("Master loudness range: no reading")
                    }
                }

                // The master's control row: the mute key the mockup draws (M),
                // the audio-device entry the old dock rail carried, and the
                // integrated loudness chip. The ABI has no master *monitor*, so
                // only the mute key is drawn (no dead control).
                Item {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 22

                    Rectangle {
                        id: masterMuteKey
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        width: Theme.scaled(22)
                        height: Theme.scaled(22)
                        radius: Theme.radius3
                        color: mixerBridge.masterMuted
                               ? Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.18)
                               : "transparent"
                        border.width: Theme.borderWidth
                        border.color: mixerBridge.masterMuted
                                      ? Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.75)
                                      : Theme.border

                        Text {
                            anchors.centerIn: parent
                            text: "M"
                            color: mixerBridge.masterMuted ? Theme.mockHotInk : Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.weight: Font.DemiBold
                            Accessible.ignored: true
                        }

                        Accessible.role: Accessible.Button
                        Accessible.name: mixerBridge.masterMuted ? qsTr("Unmute master")
                                                                 : qsTr("Mute master")
                        Accessible.onPressAction: mixerBridge.setMasterMuted(!mixerBridge.masterMuted)

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: mixerBridge.setMasterMuted(!mixerBridge.masterMuted)
                        }
                    }

                    FerrousChip {
                        id: devicesChip
                        anchors.left: masterMuteKey.right
                        anchors.leftMargin: Theme.space2
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Devices")
                        onClicked: {
                            devicesPopup.open()
                            mixerBridge.refreshDevices()
                        }

                        HoverHandler { id: devicesChipHover }
                        ToolTip.visible: devicesChipHover.hovered
                        ToolTip.text: mixerBridge.selectedDevicesText
                                      + "\nSwitch the desktop (loopback) and microphone "
                                      + "devices; a failed switch keeps the previous one."
                        ToolTip.delay: 400
                    }

                    FerrousChip {
                        id: masterLoudnessChip
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        text: root.integratedChipText
                        tone: "acc"
                        visible: root.integratedValid

                        HoverHandler { id: masterLoudnessHover }
                        ToolTip.visible: masterLoudnessHover.hovered
                        ToolTip.text: mixerBridge.loudnessStatus
                                      + "\n" + mixerBridge.loudnessAgeText
                        ToolTip.delay: 300
                    }
                }
            }
        }
    }

    // The mockup's `.master .lufs .m` box: a tracked mono kicker over a tabular
    // value, in a bordered well. `dim` is the bridge's own valid/stale state.
    component LoudnessBox: Rectangle {
        id: box

        property string label
        property string value
        property string accessibleName
        property bool dim: false

        implicitHeight: 34
        radius: Theme.radius6
        color: Theme.mockBox
        border.width: Theme.borderWidth
        border.color: Theme.border
        opacity: box.dim ? 0.55 : 1.0

        Text {
            id: boxKicker
            x: 5
            y: 4
            text: box.label
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 1
        }

        Text {
            x: 5
            y: boxKicker.y + boxKicker.height + 1
            text: box.value
            Accessible.role: Accessible.StaticText
            Accessible.name: box.accessibleName
            color: Theme.text
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontTable
            font.weight: Font.DemiBold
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
