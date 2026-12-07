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
//           fader, a loudness meter with the target notch and the plain
//           verdict, the LIMITER row with its gain-reduction bar and its M / ◉
//           keys
//
// One consumer: MixerBridge owns the single meter timer (30 Hz focused, 10 Hz
// unfocused) and is the only caller of the destructive snapshot. Loudness runs
// on its own 4 Hz timer (ferrous_audio_loudness / _master_loudness are
// non-destructive); the master limiter readout is non-destructive too and rides
// the meter timer, and the slow state JSON is read at 2 Hz for solo,
// master_volume, master_monitor and selected_devices. Nothing in this file
// calls the FFI and nothing polls: every number below is already in the model.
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
//   loudness         mixerBridge.loudnessVerdictText / loudnessDetailsText. The
//                    numbers still come from masterIntegrated/TruePeak/LraText
//                    ("—" when the valid bit is unset or the window is stale);
//                    INT/TP/LRA live in the details popup under the plain
//                    labels average loudness / highest peaks / volume variation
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

    // The master block is ~150 px (top row, meter, fader, loudness meter with the
    // verdict, LIMITER row, key row) under the 30 px header. Below that the
    // loudness verdict is dropped rather than clipped (the meter itself stays):
    // 150 % text on a 1366x768 panel leaves a short dock. The band is 182 px
    // including the 30 px header, so the guest is ~151. The master column needs
    // 138 px for the meter, the fader, the loudness row (40), the LIMITER row
    // and the keys; the loudness row replaced the 34 px INT/TP/LRA boxes, so the
    // row gap is 4 instead of 5 to keep the same 182 px default layout:
    // 22+9+12+40+13+22 = 118 plus 5 gaps of 4 = 138 of the 140 usable px.
    // In a short panel (below 150) only the loudness meter (9 px) is drawn:
    // 22+9+12+9+13+22 = 87 plus 20 = 107.
    readonly property bool shortPanel: height < Theme.scaled(150)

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

    // ------------------------------------------------------- loudness verdict
    // The master loudness meter spans -40..-5 LUFS (the range the target presets
    // and every normal program live in). The target band is ±1 LU around the
    // user's target, so "on target" is visible as the notch sitting inside the
    // lit band, not as a number the operator has to decode.
    readonly property bool loudnessMeasured: mixerBridge.loudnessState !== "unknown"

    function loudnessMeterFraction(lufs) {
        return Math.max(0, Math.min(1, (lufs + 40) / 35))
    }

    function loudnessBandFraction() {
        return 2 / 35
    }

    function loudnessMeterFill() {
        return root.loudnessMeasured
               ? root.loudnessMeterFraction(mixerBridge.masterIntegrated)
               : 0
    }

    // Text carries the state; colour is only a second cue (never the only one).
    function loudnessStateColor(state) {
        if (state === "onTarget")
            return Theme.mockGood
        if (state === "quiet")
            return Theme.accent2
        if (state === "loud")
            return Theme.mockWarn
        return Theme.muted
    }

    function loudnessStateFill(state) {
        const c = root.loudnessStateColor(state)
        return Qt.rgba(c.r, c.g, c.b, 0.14)
    }

    function loudnessStateEdge(state) {
        const c = root.loudnessStateColor(state)
        return Qt.rgba(c.r, c.g, c.b, state === "unknown" ? 0.45 : 0.60)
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
                FerrousToolTip {
                    text: mixerBridge.loudnessVerdictText
                                  + "\n" + mixerBridge.loudnessAgeText
                                  + "\nAverage loudness of the whole mix (LUFS). A silent or "
                                  + "stale window reads \u2014, never a made-up number."
                    shown: headerLoudnessHover.hovered
                    hoverDelay: 300
                }
            }

            FerrousChip {
                id: headerRate
                text: "48 kHz"

                HoverHandler { id: headerRateHover }
                FerrousToolTip {
                    text: qsTr("Engine mixer rate: 48 kHz (ferrous_audio "
                                       + "SAMPLE_RATE, fixed at build time). Capture "
                                       + "devices are resampled to it.")
                    shown: headerRateHover.hovered
                    hoverDelay: 300
                }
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
                FerrousToolTip {
                    text: qsTr("Clip latched on %1 channel").arg(root.clipCount)
                                  + "\nClick to clear every latch. A meter's own cap "
                                  + "clears just that channel."
                    shown: headerClipsHover.hovered
                    hoverDelay: 300
                }
            }

            FerrousChip {
                id: headerReset
                // No loudness FFI means no window to reset: the chip would be a
                // dead control, so it is absent rather than disabled.
                visible: mixerBridge.loudnessAvailable
                text: qsTr("Reset")
                onClicked: mixerBridge.resetLoudness()

                HoverHandler { id: headerResetHover }
                FerrousToolTip {
                    text: "Reset every loudness window (integrated, short-term, "
                                  + "true peak, LRA)"
                    shown: headerResetHover.hovered
                }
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
        // The row order is the mockup's: kicker + gain chip, hmeter, the fader (the mockup draws a
        // readout only; the shipped control is kept), the loudness meter + verdict, LIMITER + its
        // reduction bar, and the M / ◉ / Devices / peaks keys. Each of the last four is gated on
        // the ABI it needs: the loudness row on loudness, the LIMITER row on
        // ferrous_audio_master_limiter, the ◉ key on ferrous_audio_set_master_monitor. A DLL
        // without them leaves no dead control.
        // The devices popup (which used to hang off the deleted dock rail) lives in the keys row,
        // where the mockup draws the mixer's own controls.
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
                // The mockup's `.master{padding:8px 10px;gap:7px}` cannot hold the LIMITER row in
                // the 152 px band it draws alongside the loudness row, so the vertical padding is
                // 6 and the gap 4: 22+9+12+40+13+22 = 118 plus 5 gaps of 4 = 138 of the 140
                // usable px, 2 px of slack. The loudness row is the 34 px box row + 5 px reclaimed
                // from the gap + 1 px of the old slack; the horizontal 10 px and the other element
                // heights are unchanged.
                anchors.topMargin: 6
                anchors.bottomMargin: 6
                spacing: 4

                // `.master .top`: kicker + the post-mix gain readout.
                // The row follows the text size (the gain chip is Theme.scaled(22), so a
                // fixed 22 px row overlapped the meter below it at 200 % text).
                Item {
                    Layout.fillWidth: true
                    Layout.preferredHeight: Math.max(22, Theme.scaled(22))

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
                        FerrousToolTip {
                            text: qsTr("%1 channels \u00b7 %2 tracks")
                                          .arg(mixerBridge.channelCount)
                                          .arg(mixerBridge.trackCount)
                                          + (mixerBridge.anySolo ? "\n" + mixerBridge.soloStatus : "")
                                          + "\nPeak " + mixerBridge.masterPeakText
                                          + " \u00b7 RMS " + mixerBridge.masterRmsText
                                          + "\n" + mixerBridge.statusText
                            shown: masterKickerHover.hovered
                        }
                    }

                    FerrousChip {
                        id: masterGainChip
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        text: mixerBridge.masterGainText
                        Accessible.name: qsTr("Master gain %1").arg(mixerBridge.masterGainText)
                        Accessible.description: mixerBridge.masterVolumeFfiAvailable
                                                ? qsTr("Post-mix master gain, applied to every track "
                                                       + "and the monitor mix.")
                                                : qsTr("This build has no master gain control.")

                        HoverHandler { id: masterGainHover }
                        FerrousToolTip {
                            text: mixerBridge.masterVolumeFfiAvailable
                                          ? qsTr("Post-mix master gain %1, applied to every "
                                                 + "track and the monitor mix")
                                            .arg(mixerBridge.masterGainText)
                                          : qsTr("ferrous_audio_set_master_volume is missing")
                            shown: masterGainHover.hovered
                        }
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

                // The loudness row: one meter (target notch + ±1 LU band), a compact
                // state chip and the plain verdict, with the target control beside
                // them. The old INT / TP / LRA boxes became the details popup, under
                // the labels average loudness / highest peaks / volume variation;
                // their numbers and their valid/stale rules are unchanged.
                Item {
                    id: masterLoudnessRow

                    Layout.fillWidth: true
                    // Meter 9 + gap 2 + chip row 14 + gap 2 + verdict line 13 = 40 at
                    // 100 %. The row is the old 34 px box row plus the 5 px the master
                    // gap gave back; a short panel keeps only the meter.
                    Layout.preferredHeight: root.shortPanel
                                           ? Math.max(9, Theme.scaled(9))
                                           : Math.max(40, Theme.scaled(40))

                    Accessible.role: Accessible.Grouping
                    Accessible.name: qsTr("Master loudness")
                    Accessible.description: mixerBridge.loudnessVerdictText
                                            + "\n" + mixerBridge.loudnessDetailsText

                    // The meter well: target band, measured fill, target notch. The
                    // notch is the target; the band is the ±1 LU "on target" window,
                    // so the operator sees where the target sits, not just a number.
                    Item {
                        id: loudnessMeter

                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        height: Math.max(9, Theme.scaled(9))

                        Accessible.role: Accessible.ProgressBar
                        Accessible.name: root.loudnessMeasured
                                        ? qsTr("Master loudness %1 LUFS, target %2 LUFS")
                                          .arg(mixerBridge.masterIntegrated.toFixed(1))
                                          .arg(mixerBridge.loudnessTarget)
                                        : qsTr("Master loudness: no reading")
                        Accessible.description: mixerBridge.loudnessVerdictText
                                                + "\n" + mixerBridge.loudnessDetailsText

                        // Hovering the meter (not the chips, which have their own
                        // bubbles) shows the verdict, the hint and the old INT/TP/LRA
                        // numbers under their plain labels.
                        HoverHandler { id: masterLoudnessHover }
                        FerrousToolTip {
                            text: mixerBridge.loudnessVerdictText
                                  + "\n" + mixerBridge.loudnessHint
                                  + "\n\n" + mixerBridge.loudnessDetailsText
                                  + "\n" + mixerBridge.loudnessStatus
                            shown: masterLoudnessHover.hovered
                            hoverDelay: 300
                        }

                        Rectangle {
                            id: loudnessWell
                            anchors.fill: parent
                            radius: Theme.radius3
                            color: Theme.mockWell
                            border.width: Theme.borderWidth
                            border.color: Theme.border
                            clip: true

                            // ±1 LU around the target.
                            Rectangle {
                                width: Math.max(3, Math.round(parent.width
                                                             * root.loudnessBandFraction()))
                                height: parent.height
                                x: Math.round(parent.width
                                              * root.loudnessMeterFraction(mixerBridge.loudnessTarget)
                                              - width / 2)
                                color: Qt.rgba(Theme.text.r, Theme.text.g, Theme.text.b, 0.12)
                            }

                            // The measured average loudness, in the state's colour.
                            Rectangle {
                                width: Math.round(parent.width * root.loudnessMeterFill())
                                height: parent.height
                                radius: Theme.radius3
                                visible: root.loudnessMeasured
                                color: root.loudnessStateColor(mixerBridge.loudnessState)
                            }

                            // The target notch, on top of the fill and the band.
                            Rectangle {
                                width: 2
                                height: parent.height
                                x: Math.round((parent.width - width)
                                              * root.loudnessMeterFraction(mixerBridge.loudnessTarget))
                                color: Theme.text
                                opacity: 0.85
                            }
                        }
                    }

                    // State chip (left) + the target control (right). Both are text,
                    // not colour alone; hover and Enter reach the same details/presets.
                    RowLayout {
                        id: loudnessChipLine

                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: loudnessMeter.bottom
                        anchors.topMargin: Theme.space1
                        height: Math.max(14, Theme.scaled(14))
                        spacing: Theme.space1
                        visible: !root.shortPanel

                        SmallChip {
                            id: loudnessStateChip

                            interactive: true
                            Layout.maximumWidth: Math.max(Theme.scaled(60),
                                                          Math.round(masterLoudnessRow.width * 0.52))
                            text: {
                                switch (mixerBridge.loudnessState) {
                                case "onTarget": return qsTr("On target")
                                case "quiet": return qsTr("Too quiet")
                                case "loud": return qsTr("Too loud")
                                default: return qsTr("No reading")
                                }
                            }
                            ink: root.loudnessStateColor(mixerBridge.loudnessState)
                            fill: root.loudnessStateFill(mixerBridge.loudnessState)
                            edge: root.loudnessStateEdge(mixerBridge.loudnessState)
                            accessibleName: qsTr("Loudness state: %1").arg(text)
                            description: mixerBridge.loudnessHint
                                         + " Activates to open the details: average loudness, "
                                         + "highest peaks and volume variation."
                            onClicked: loudnessDetailsPopup.open()

                            FerrousToolTip {
                                text: mixerBridge.loudnessVerdictText
                                      + "\nOpen for average loudness, highest peaks and volume "
                                      + "variation."
                                shown: loudnessStateChip.hovered
                                hoverDelay: 300
                            }
                        }

                        Item { Layout.fillWidth: true }

                        SmallChip {
                            id: loudnessTargetChip

                            interactive: true
                            Layout.maximumWidth: Math.max(Theme.scaled(60),
                                                          Math.round(masterLoudnessRow.width * 0.52))
                            text: mixerBridge.loudnessTargetLabel
                            ink: Theme.text
                            fill: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.12)
                            edge: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.45)
                            accessibleName: qsTr("Loudness target: %1")
                                            .arg(mixerBridge.loudnessTargetLabel)
                            description: qsTr("Choose what the mix is for: Streaming -14 LUFS, "
                                              + "Broadcast -23 LUFS or Custom. The meter judges "
                                              + "the average loudness against this target.")
                            onClicked: loudnessTargetPopup.open()

                            FerrousToolTip {
                                text: qsTr("Loudness target: %1")
                                      .arg(mixerBridge.loudnessTargetLabel)
                                      + " \u00b7 " + mixerBridge.loudnessTarget + " LUFS\n"
                                      + qsTr("Click for Streaming -14, Broadcast -23 or Custom.")
                                shown: loudnessTargetChip.hovered
                                hoverDelay: 300
                            }
                        }
                    }

                    // The verdict sentence, full width under the chips so it is never
                    // squeezed out by a long target label. Elided, never wrapped, so
                    // a 200 % line cannot push the LIMITER row off the band.
                    Text {
                        id: loudnessVerdict

                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: loudnessChipLine.bottom
                        anchors.topMargin: Theme.space1
                        visible: !root.shortPanel
                        text: mixerBridge.loudnessVerdictText
                        color: root.loudnessStateColor(mixerBridge.loudnessState)
                        elide: Text.ElideRight
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        font.weight: Font.DemiBold
                        Accessible.ignored: true
                    }
                }

                // `.master .stline` + `.bar`: the master brickwall limiter. LIMITER and the
                // ceiling are the engine's own numbers: the ceiling is fixed at -0.8 dBFS
                // (ferrous-audio MASTER_LIMITER_THRESHOLD_DB) and the bar is the measured gain
                // reduction from ferrous_audio_master_limiter, 0..12 dB filling it. Absent on a
                // DLL that predates the export (no faked readout, no dead row).
                Item {
                    Layout.fillWidth: true
                    // 13 px at 100 % (the mockup's 9 px label over the 4 px bar); the label
                    // is text, so the row has to follow it or the string overlaps the bar.
                    Layout.preferredHeight: Math.max(13, Theme.scaled(13))
                    visible: mixerBridge.limiterAvailable

                    Accessible.role: Accessible.ProgressBar
                    Accessible.name: qsTr("Master limiter")
                    // Qt 6.8's Accessible attached type has no value interface, so the
                    // gain reduction is carried by the description (and the bar's width).
                    Accessible.description: qsTr("Ceiling %1, gain reduction %2")
                                            .arg(mixerBridge.limiterThresholdText || "—")
                                            .arg(mixerBridge.limiterReductionText || "—")

                    HoverHandler { id: limiterHover }
                    FerrousToolTip {
                        text: qsTr("Stops peaks from clipping; %1 is the ceiling.")
                              .arg(mixerBridge.limiterThresholdText)
                              + "\n" + mixerBridge.limiterStatus
                              + "\nThe bar shows how much it is pulling down (0 to 12 dB). "
                              + "If it moves on every beat, the mix is too loud."
                        shown: limiterHover.hovered
                        hoverDelay: 300
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        text: qsTr("LIMITER")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 0.9
                        Accessible.ignored: true
                    }

                    Text {
                        anchors.right: parent.right
                        anchors.top: parent.top
                        text: mixerBridge.limiterThresholdText
                        color: Theme.text
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.weight: Font.DemiBold
                        Accessible.ignored: true
                    }

                    // `.bar{height:4px;background:#05070d}` with the limiter's own
                    // `warn -> live` fill; the lit part is the measured reduction.
                    Rectangle {
                        id: limiterWell
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        height: 4
                        radius: Theme.radius2
                        color: Theme.mockWell

                        Rectangle {
                            width: Math.round(parent.width * mixerBridge.limiterReductionFraction)
                            height: parent.height
                            radius: Theme.radius2
                            gradient: Gradient {
                                orientation: Gradient.Horizontal
                                GradientStop { position: 0.0; color: Theme.mockWarn }
                                GradientStop { position: 1.0; color: Theme.mockLive }
                            }
                        }
                    }
                }

                // The master's control row: the mute key the mockup draws (M), the ◉ master
                // monitor key (its own post-mix tap, never a channel's mode), the audio-device
                // entry the old dock rail carried, and the peaks warning (only while the true
                // peak is over -1 dBTP; hidden otherwise, never a raw dBTP box).
                Item {
                    Layout.fillWidth: true
                    // The keys are Theme.scaled(22) squares; a fixed 22 px row let them
                    // overlap the loudness/LIMITER rows above at 200 % text.
                    Layout.preferredHeight: Math.max(22, Theme.scaled(22))

                    Row {
                        id: masterKeys
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: Theme.space2

                        MasterKey {
                            id: masterMuteKey
                            glyph: "M"
                            tone: mixerBridge.masterMuted ? "mute" : "off"
                            accessibleName: mixerBridge.masterMuted ? qsTr("Unmute master")
                                                                    : qsTr("Mute master")
                            description: mixerBridge.masterMuted
                                         ? qsTr("The post-mix master is muted. Activates to unmute; "
                                                + "the fader keeps its position.")
                                         : qsTr("Mutes the post-mix master: every track and the monitor "
                                                + "go silent, the fader keeps its position.")
                            tooltipText: mixerBridge.masterMuted
                                         ? qsTr("Master muted \u2014 click to unmute "
                                                + "(the fader keeps its position)")
                                         : qsTr("Mute the post-mix master; every track and the "
                                                + "monitor go silent, the fader keeps its "
                                                + "position")
                            onTriggered: mixerBridge.setMasterMuted(!mixerBridge.masterMuted)
                        }

                        // ◉: the master monitor. Amber for headphones only (the master is
                        // auditioned *instead of* the channel sends), cyan for headphones +
                        // stream (auditioned *and* still sent, and outputs never change) —
                        // the row key's amber/cyan vocabulary. Hidden when the DLL has no
                        // master monitor, so it never becomes a dead key.
                        MasterKey {
                            id: masterMonitorKey
                            visible: mixerBridge.masterMonitorAvailable
                            glyph: "\u25C9"
                            tone: mixerBridge.masterMonitorMode === 2 ? "route"
                                  : mixerBridge.masterMonitorMode === 1 ? "only" : "off"
                            accessibleName: qsTr("Master monitoring: %1")
                                            .arg(mixerBridge.masterMonitorLabel)
                            // What the three states are, that it is the post-mix bus, and
                            // that a channel's own monitor key is a different control.
                            description: qsTr("What your headphones hear, after the fader and "
                                              + "the limiter: off, headphones only, or "
                                              + "headphones + stream. Stream and recording are "
                                              + "never changed. A channel's own monitor key is "
                                              + "not affected.")
                            tooltipText: mixerBridge.masterMonitorStatus
                                         + "\nClick to cycle Off \u2192 Headphones only \u2192 "
                                         + "Headphones + stream. This changes only what your "
                                         + "headphones hear, never the stream or recording; a "
                                         + "channel's own monitor key is untouched."
                            onTriggered: mixerBridge.cycleMasterMonitor()
                        }
                    }

                    FerrousChip {
                        id: devicesChip
                        anchors.left: masterKeys.right
                        anchors.leftMargin: Theme.space2
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Devices")
                        // The chip label is the only word; name it by role and say
                        // which devices it switches.
                        Accessible.name: qsTr("Audio devices")
                        Accessible.description: qsTr("Switch the desktop (loopback) and microphone "
                                                     + "devices. A failed switch keeps the previous "
                                                     + "one.")
                        onClicked: {
                            devicesPopup.open()
                            mixerBridge.refreshDevices()
                        }

                        HoverHandler { id: devicesChipHover }
                        FerrousToolTip {
                            text: mixerBridge.selectedDevicesText
                                          + "\nSwitch the desktop (loopback) and microphone "
                                          + "devices; a failed switch keeps the previous one."
                            shown: devicesChipHover.hovered
                        }
                    }

                    // The anti-jargon peak warning: red text, no number to interpret,
                    // and absent entirely while the peaks are safe.
                    SmallChip {
                        id: peaksClippingChip

                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        visible: mixerBridge.peaksClipping
                        // Never overlap the devices chip at a large text scale: the
                        // label elides instead (the accessible name keeps it whole).
                        width: Math.min(implicitWidth,
                                         Math.max(0, parent.width - devicesChip.x
                                                     - devicesChip.width - Theme.space2))
                        text: qsTr("Peaks clipping")
                        ink: Theme.clipInk
                        fill: Qt.rgba(Theme.mockLive.r, Theme.mockLive.g, Theme.mockLive.b, 0.14)
                        edge: Qt.rgba(Theme.mockLive.r, Theme.mockLive.g, Theme.mockLive.b, 0.55)
                        accessibleName: qsTr("Peaks clipping: true peak above -1 dBTP")
                        description: qsTr("Turn the master gain or the loudest source down. The "
                                          + "limiter already holds the output below -0.8 dB, so "
                                          + "this warning means the peaks are still too hot.")

                        FerrousToolTip {
                            text: qsTr("Peaks clipping: the highest peaks are above -1 dBTP.")
                                  + "\nTurn the master gain or the loudest source down; the "
                                  + "limiter already holds the output below -0.8 dB."
                            shown: peaksClippingChip.hovered
                            hoverDelay: 300
                        }
                    }
                }
            }
        }
    }

    // `.k` (:137-141): 22 x 22, radius 3, the resting key gradient over 1 px --line, mono 9 px
    // DemiBold. The master block's keys (M and ◉) share this one painter.
    //
    // `tone` carries the mockup's on-states: "mute" and "only" are amber (`.k.m.on`), "route" is
    // cyan (`.k.mon.on`). The master's ◉ uses amber for monitor-only and cyan for monitor+output,
    // so the two monitor states are distinguishable at a glance and match the row key's colours.
    component MasterKey: Rectangle {
        id: masterKey

        property string glyph: "M"
        // "off" | "mute" | "only" | "route"
        property string tone: "off"
        property string accessibleName: ""
        // Spoken state/next action. A tooltip is mouse-only, so the same sentence
        // (plus the state) is exposed through Accessible.description.
        property string description: ""
        property string tooltipText: ""

        signal triggered()

        readonly property bool lit: tone === "mute" || tone === "only" || tone === "route"
        readonly property bool cyan: tone === "route"

        width: Theme.scaled(22)
        height: Theme.scaled(22)
        radius: Theme.radius3
        color: "transparent"

        activeFocusOnTab: true
        Accessible.role: Accessible.Button
        Accessible.name: masterKey.accessibleName
        Accessible.description: masterKey.description
        Accessible.onPressAction: masterKey.triggered()

        Rectangle {
            anchors.fill: parent
            radius: Theme.radius3
            border.width: Theme.borderWidth
            border.color: Theme.border
            gradient: Gradient {
                GradientStop { position: 0.0; color: Theme.mockKeyA }
                GradientStop { position: 1.0; color: Theme.mockKeyB }
            }
        }

        Rectangle {
            anchors.fill: parent
            radius: Theme.radius3
            visible: masterKey.lit
            color: masterKey.cyan
                   ? Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.16)
                   : Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.18)
            border.width: Theme.borderWidth
            border.color: masterKey.cyan
                          ? Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.70)
                          : Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.75)
        }

        Text {
            anchors.centerIn: parent
            text: masterKey.glyph
            color: !masterKey.lit ? Theme.muted
                                  : masterKey.cyan ? Theme.mockMonInk : Theme.mockHotInk
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
            Accessible.ignored: true
        }

        Rectangle {
            anchors.fill: parent
            radius: Theme.radius3
            color: "transparent"
            border.width: Theme.focusWidth
            border.color: Theme.focusRing
            visible: masterKey.activeFocus
        }

        MouseArea {
            id: masterKeyMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: masterKey.triggered()

            FerrousToolTip {
                text: masterKey.tooltipText
                shown: masterKeyMouse.containsMouse && masterKey.tooltipText !== ""
            }
        }

        Keys.onReturnPressed: masterKey.triggered()
        Keys.onSpacePressed: masterKey.triggered()
    }

    // A compact, text-first chip for the loudness row and the peaks warning. It is
    // deliberately smaller than FerrousChip (14 px under the 200 % ramp rather than
    // 22): the master column only gives the loudness row one 14 px line. The chip
    // is a Tab stop only when it acts (`interactive`); a state chip that opened
    // nothing would be a dead button.
    component SmallChip: Rectangle {
        id: smallChip

        property string text: ""
        property string ink: Theme.muted
        property color fill: "transparent"
        property color edge: Theme.border
        property bool interactive: false
        property string accessibleName: ""
        property string description: ""

        signal clicked()

        readonly property alias hovered: chipMouse.containsMouse

        implicitHeight: Math.max(14, Theme.scaled(14))
        implicitWidth: chipLabel.implicitWidth + Theme.scaled(8) * 2
        width: implicitWidth
        height: implicitHeight
        radius: Theme.pill(height)
        color: smallChip.fill
        border.width: Theme.borderWidth
        border.color: smallChip.edge

        activeFocusOnTab: smallChip.interactive
        Accessible.role: smallChip.interactive ? Accessible.Button : Accessible.StaticText
        Accessible.name: smallChip.accessibleName !== "" ? smallChip.accessibleName
                                                         : smallChip.text
        Accessible.description: smallChip.description
        Accessible.onPressAction: if (smallChip.interactive) smallChip.clicked()

        Text {
            id: chipLabel
            anchors.centerIn: parent
            width: Math.max(0, Math.min(implicitWidth,
                                        smallChip.width - Theme.scaled(8) * 2))
            text: smallChip.text
            color: smallChip.ink
            elide: Text.ElideRight
            horizontalAlignment: Text.AlignHCenter
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
            font.letterSpacing: 0.6
            Accessible.ignored: true
        }

        Rectangle {
            anchors.fill: parent
            anchors.margins: -Theme.focusWidth
            radius: smallChip.radius + Theme.focusWidth
            color: "transparent"
            border.width: Theme.focusWidth
            border.color: Theme.focusRing
            visible: smallChip.interactive && smallChip.activeFocus
        }

        MouseArea {
            id: chipMouse
            anchors.fill: parent
            // Hover is always tracked: the static peaks chip still has a tooltip.
            hoverEnabled: true
            cursorShape: smallChip.interactive ? Qt.PointingHandCursor : Qt.ArrowCursor
            onClicked: if (smallChip.interactive) smallChip.clicked()
        }

        Keys.onReturnPressed: if (smallChip.interactive) smallChip.clicked()
        Keys.onSpacePressed: if (smallChip.interactive) smallChip.clicked()
    }

    // ------------------------------------------------------- loudness details
    // The old INT / TP / LRA boxes, under the plain labels. Reachable from the
    // loudness state chip (mouse or Enter/Space) and mirrored into the row's
    // tooltip/accessible description, so a keyboard or screen-reader user never
    // has to hover a meter to get the numbers.
    Popup {
        id: loudnessDetailsPopup

        parent: Overlay.overlay
        anchors.centerIn: Overlay.overlay
        width: Math.min(Theme.scaled(330),
                        Overlay.overlay ? Overlay.overlay.width - Theme.space4 * 2
                                        : Theme.scaled(330))
        padding: Theme.space3
        modal: false
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        Accessible.name: qsTr("Loudness details")

        onOpened: closeLoudnessDetailsButton.forceActiveFocus()

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radius
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: qsTr("LOUDNESS DETAILS")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
                Accessible.ignored: true
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.loudnessVerdictText
                color: root.loudnessStateColor(mixerBridge.loudnessState)
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
                Accessible.role: Accessible.StaticText
                Accessible.name: qsTr("Verdict: %1").arg(mixerBridge.loudnessVerdictText)
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.loudnessDetailsText
                color: Theme.text
                wrapMode: Text.Wrap
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                Accessible.role: Accessible.StaticText
                Accessible.name: mixerBridge.loudnessDetailsText
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.loudnessHint
                color: Theme.muted
                wrapMode: Text.Wrap
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                Accessible.ignored: true
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.loudnessStatus + " \u00b7 " + mixerBridge.loudnessAgeText
                color: Theme.faint
                wrapMode: Text.Wrap
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                Accessible.ignored: true
            }

            FerrousButton {
                id: closeLoudnessDetailsButton
                text: qsTr("Close")
                compact: true
                Layout.alignment: Qt.AlignRight
                onClicked: loudnessDetailsPopup.close()
            }
        }
    }

    // -------------------------------------------------------- loudness target
    // Streaming / Broadcast / Custom, with the numeric field only for Custom.
    // Also the keyboard path for the target chip: Enter/Space opens this popup,
    // Tab reaches the three presets, Enter picks one, Esc closes.
    Popup {
        id: loudnessTargetPopup

        parent: Overlay.overlay
        anchors.centerIn: Overlay.overlay
        width: Math.min(Theme.scaled(320),
                        Overlay.overlay ? Overlay.overlay.width - Theme.space4 * 2
                                        : Theme.scaled(320))
        padding: Theme.space3
        modal: false
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        Accessible.name: qsTr("Loudness target")

        function syncCustomSpin() {
            customTargetSpin.syncing = true
            customTargetSpin.value = mixerBridge.loudnessTarget
            customTargetSpin.syncing = false
        }

        onOpened: {
            syncCustomSpin()
            if (mixerBridge.loudnessTargetPreset === 2)
                customTargetSpin.forceActiveFocus()
            else
                streamingTargetButton.forceActiveFocus()
        }

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radius
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: qsTr("LOUDNESS TARGET")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
                Accessible.ignored: true
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Pick what the mix is for; the meter checks the average loudness "
                           + "against it. Streaming services normalize around -14 LUFS, so a "
                           + "louder mix does not play louder there.")
                color: Theme.muted
                wrapMode: Text.Wrap
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                Accessible.ignored: true
            }

            FerrousButton {
                id: streamingTargetButton
                Layout.fillWidth: true
                text: qsTr("Streaming \u00b7 -14 LUFS")
                compact: true
                selected: mixerBridge.loudnessTargetPreset === 0
                Accessible.description: qsTr("For Twitch, YouTube and other streaming "
                                             + "services; they normalize around -14 LUFS.")
                onClicked: {
                    mixerBridge.setLoudnessTargetPreset(0)
                    loudnessTargetPopup.close()
                }
            }

            FerrousButton {
                id: broadcastTargetButton
                Layout.fillWidth: true
                text: qsTr("Broadcast \u00b7 -23 LUFS")
                compact: true
                selected: mixerBridge.loudnessTargetPreset === 1
                Accessible.description: qsTr("For broadcast delivery; broadcasters measure "
                                             + "against -23 LUFS.")
                onClicked: {
                    mixerBridge.setLoudnessTargetPreset(1)
                    loudnessTargetPopup.close()
                }
            }

            FerrousButton {
                id: customTargetButton
                Layout.fillWidth: true
                text: qsTr("Custom")
                compact: true
                selected: mixerBridge.loudnessTargetPreset === 2
                Accessible.description: qsTr("Set your own target in LUFS with the field below.")
                onClicked: {
                    mixerBridge.setLoudnessTargetPreset(2)
                    loudnessTargetPopup.syncCustomSpin()
                    customTargetSpin.forceActiveFocus()
                }
            }

            RowLayout {
                Layout.fillWidth: true
                visible: mixerBridge.loudnessTargetPreset === 2
                spacing: Theme.space2

                Text {
                    text: qsTr("Target")
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    Accessible.ignored: true
                }

                SpinBox {
                    id: customTargetSpin

                    // Guards the valueChanged binding: only a change the user makes
                    // is written back, never the construction clamp or the
                    // programmatic sync above. Starts true so the first from/to
                    // clamp is ignored.
                    property bool syncing: true

                    Layout.fillWidth: true
                    from: -40
                    to: -5
                    stepSize: 1
                    editable: true
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontTable
                    Accessible.name: qsTr("Custom loudness target in LUFS")
                    Accessible.description: qsTr("Minus 40 to minus 5 LUFS. The verdict and "
                                                 + "the meter target follow this value.")

                    Component.onCompleted: syncing = false

                    onValueChanged: {
                        if (!syncing)
                            mixerBridge.setLoudnessTarget(value)
                    }
                }

                Text {
                    text: qsTr("LUFS")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    Accessible.ignored: true
                }
            }

            Text {
                Layout.fillWidth: true
                text: mixerBridge.loudnessHint
                color: Theme.muted
                wrapMode: Text.Wrap
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                Accessible.ignored: true
            }

            FerrousButton {
                id: closeLoudnessTargetButton
                text: qsTr("Done")
                compact: true
                Layout.alignment: Qt.AlignRight
                onClicked: loudnessTargetPopup.close()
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
