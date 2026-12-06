import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One engine mixer channel, as the approved row (docs/mockups/ui-mixer-obs.html):
//
//   kind mark · name · meter · fader · gain · M / S / MON        (34 px, one line)
//
// Everything the old strip had is still here and still calls the same bridge
// slots: fader (debounced by MixerBridge, flushed on release), mute, the
// engine's global solo, the three-state monitor, and the context menu for
// tracks and delay. What changed is the shape: a row reads left to right, and
// the meter keeps the same scale — and the same ballistics — at every width.
//
// The master block in MixerPanel reuses this row with `master: true` (no keys,
// no context menu beyond the clip latch), so there is exactly one meter
// painter in the shell.
//
// ---------------------------------------------------------------- the meter
// The scale is painted once on the track and the lit part is *clipped*; a
// gradient is never squeezed into the fill (mockups/README.md, "Meters").
//   * the scale: green to 58 %, an 8 % blend, amber to 82 %, an 8 % blend,
//     red above 90 % — the same stops as ui-mixer-obs.html, on the shell's
//     -60..0 dB mapping (app/src/mixer.rs db_to_meter) so a level lands on the
//     same x on every row;
//   * thresholds: 1 px hairlines at -18 dB (70 %) and -6 dB (90 %);
//   * the unlit well is the same scale at 22 %, so the zones read before any
//     signal arrives.
//
// ------------------------------------------------------------- the ballistics
// Attack 0 ms, release 24 dB/s, peak hold 1.5 s, mute fade 250 ms (README,
// "Ballistics"). All of it is QML-side; the engine still hands over
// peak/rms/held and nothing here calls the FFI.
//
//   * body  — a Behavior whose duration is (distance / 24 dB/s) and whose
//             easing is linear, so the bar falls at a constant rate instead of
//             snapping to each 30 Hz sample. Attack is duration 0.
//   * hold  — raised instantly to the body (or the ABI's non-destructive
//             `held`, whichever is higher), then a SequentialAnimation waits
//             1.5 s and falls to the floor at 24 dB/s. The marker is drawn at
//             max(hold, body), so it pins to the body once it catches up.
//   * mute  — the body and the hold fade to the floor over 250 ms. The audio
//             mute itself is the engine's, unchanged.
//
// There is no Timer in this file. While the dock is hidden `live` is false:
// the Behaviors are disabled and the envelope lands directly on the value, so
// a hidden mixer runs no animation at all. Every animation that does run ends
// on its own — a silent channel is completely still.
//
// ------------------------------------------------------------- the clip latch
// A clip latches when the destructive peak sample reaches 0.999 (the egui
// shell's threshold). It never clears itself: a click on the lamp, the row
// menu's "Clear clip latch", or MixerPanel's head chip clears it. The latch
// lives in the panel, so a recreated delegate cannot lose one.
Item {
    id: root

    // ------------------------------------------------------- public surface
    property string channelId: ""
    property string label: "MIC"
    property string kindLabel: ""
    property real volumeDb: 0
    property bool muted: false
    property bool solo: false
    property bool silencedBySolo: false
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
    property real integrated: -70
    property bool integratedValid: false
    property string integratedText: "-70.0 LUFS"

    signal volumeEdited(real db)
    signal volumeCommitted()
    signal muteToggled()
    signal soloToggled(bool solo)
    signal monitorCycled()
    signal trackMaskEdited(int mask)
    signal delayChanged(int delayMs)

    // ------------------------------------------------------------ additions
    // Owned by MixerPanel: the latch survives delegate recycling there.
    property bool clipped: false
    // False while the dock is hidden: disables every Behavior (no idle work).
    property bool live: true
    // The master block is this same row with the channel-only controls gone.
    property bool master: false
    // The master fader is gated on ferrous_audio_set_master_volume.
    property bool volumeEnabled: true
    // Empty: the row composes its own fader tooltip.
    property string volumeTooltip: ""

    signal clipLatched()
    signal clipCleared()

    implicitWidth: 360
    implicitHeight: 34
    clip: true

    // ----------------------------------------------------------- ballistics
    readonly property int releaseDbPerSecond: 24
    readonly property int holdMs: 1500
    readonly property int muteFadeMs: 250
    readonly property real floorDb: -60
    readonly property real clipLinear: 0.999

    // The displayed body in dB (what the lit part of the meter shows).
    property real bodyDb: root.floorDb
    property int bodyDurationMs: 0
    property real holdDb: root.floorDb
    property real lastTickMs: 0

    property bool rowHovered: false

    // A row is 34 px by construction, so the old "short strip" branch no
    // longer drops anything; MixerPanel.shortPanel owns that decision now.
    // Kept because the property is part of the strip's published surface.
    readonly property bool compactStrip: height < 150

    readonly property real bodyFraction: root.dbFraction(root.bodyDb)
    readonly property real holdFraction: Math.max(root.bodyFraction,
                                                  root.dbFraction(root.holdDb))
    readonly property bool hotGain: root.volumeDb >= -6
    readonly property string gainText: root.volumeDb.toFixed(1) + " dB"

    // ---------------------------------------------------------- meter helpers
    // -60..0 dB maps to 0..1 (app/src/mixer.rs db_to_meter). Unchanged from the
    // old strip: this is the mapping every meter and every threshold uses.
    function meterFraction(linear) {
        if (linear <= 0.000001)
            return 0
        const db = 20 * Math.log(linear) / Math.Ln10
        return Math.max(0, Math.min(1, (db + 60) / 60))
    }

    // -70..0 LUFS -> 0..1. Retained unchanged: the row has no room for the
    // strip's loudness bar (the value lives in the tooltip and the accessible
    // description), but the function is part of the published surface.
    function loudnessFraction(lufs, valid) {
        if (!valid)
            return 0.04
        return Math.max(0.04, Math.min(1, (lufs + 70) / 70))
    }

    function dbFraction(db) {
        return Math.max(0, Math.min(1, (db + 60) / 60))
    }

    function dbFor(linear) {
        if (linear <= 0.000001)
            return root.floorDb
        return Math.max(root.floorDb, Math.min(0, 20 * Math.log(linear) / Math.Ln10))
    }

    function levelText(linear) {
        if (linear <= 0.000001)
            return "\u2212\u221E dB"
        return (20 * Math.log(linear) / Math.Ln10).toFixed(1) + " dB"
    }

    // ---------------------------------------------------------- a11y helpers
    // The live peak is reported as a bucket, never a number: the snapshot runs
    // at 30 Hz and a 30 Hz Accessible.name change floods a screen reader.
    readonly property string levelBucketText: {
        const f = root.meterFraction(root.peak)
        if (f <= 0.001)
            return qsTr("silent")
        if (f >= 0.90)
            return qsTr("hot")
        if (f >= 0.70)
            return qsTr("nominal")
        return qsTr("low")
    }

    readonly property string stateText: (root.muted ? qsTr("muted. ") : "")
                                        + (root.solo ? qsTr("soloed. ") : "")
                                        + (root.silencedBySolo ? qsTr("silenced by solo. ") : "")
                                        + (!root.active && !root.master ? qsTr("channel idle. ") : "")

    // Tooltip helpers (kept out of the bindings for clarity).
    readonly property string totalDelayText: (root.delayMs > 0
                                              ? " · " + root.delayMs + " ms delay" : "")
                                             + (root.bufferedMs > 0
                                                ? " · " + root.bufferedMs.toFixed(0)
                                                  + " ms buffered" : "")
    readonly property string loudnessTrackText: {
        for (let bit = 0; bit < 6; ++bit) {
            if (root.tracks & (1 << bit))
                return "" + (bit + 1)
        }
        return "none (channel is not mixed into a track)"
    }

    // ------------------------------------------------------------- envelope
    // Every write below is driven by a snapshot value or a state change, never
    // by a clock of our own.
    function pushPeak() {
        const db = root.dbFor(root.peak)
        const now = Date.now()

        if (!root.live || !root.visible) {
            // Hidden dock: land on the samples without animating anything.
            holdCycle.stop()
            root.bodyDurationMs = 0
            root.bodyDb = db
            root.holdDb = db
            root.lastTickMs = now
            return
        }

        root.lastTickMs = now

        if (root.muted) {
            // Mute fades instead of cutting: 250 ms to the floor, then still.
            holdCycle.stop()
            root.bodyDurationMs = root.muteFadeMs
            root.bodyDb = root.floorDb
            root.holdDb = root.floorDb
            return
        }

        if (db >= root.bodyDb) {
            // Attack is instant: a clipped word has to look clipped on the
            // frame it happens.
            root.bodyDurationMs = 0
            root.bodyDb = db
        } else {
            root.bodyDurationMs = Math.round((root.bodyDb - db)
                                             / root.releaseDbPerSecond * 1000)
            root.bodyDb = db
        }

        // Peak hold: 1.5 s above the body, then down at the release rate. The
        // ABI's own non-destructive hold is the floor for this marker, so a
        // slower engine hold still wins.
        const top = Math.max(root.bodyDb, root.dbFor(root.held))
        if (top <= root.holdDb + 0.01)
            return
        holdCycle.stop()
        root.holdDb = top
        holdFall.duration = Math.max(1, Math.round((top - root.floorDb)
                                                   / root.releaseDbPerSecond * 1000))
        holdCycle.start()
    }

    Behavior on bodyDb {
        enabled: root.live
        NumberAnimation {
            duration: root.bodyDurationMs
            easing.type: Easing.Linear
        }
    }

    SequentialAnimation {
        id: holdCycle
        // Restarted only when the hold rises; it pauses, falls, and ends.
        PauseAnimation { duration: root.holdMs }
        NumberAnimation {
            id: holdFall
            target: root
            property: "holdDb"
            to: root.floorDb
            duration: 1000
            easing.type: Easing.Linear
        }
    }

    onPeakChanged: {
        if (root.peak >= root.clipLinear && !root.clipped && root.live)
            root.clipLatched()
        root.pushPeak()
    }
    onHeldChanged: root.pushPeak()
    onMutedChanged: root.pushPeak()
    onLiveChanged: root.pushPeak()
    Component.onCompleted: root.pushPeak()

    // Solo does not touch the fader or mute: it only silences every channel
    // that is not soloed. 0.75 keeps the still-clickable keys readable
    // (0.52 measured 1.75:1 in Graphite, A11Y-AUDIT §4.6).
    opacity: root.silencedBySolo ? 0.75 : 1.0
    Behavior on opacity { NumberAnimation { duration: Theme.animMs } }

    // One grouping per channel, with the state a listener needs, in order.
    Accessible.role: Accessible.Grouping
    Accessible.name: root.master ? qsTr("Master") : root.label + qsTr(" channel")
    Accessible.description: root.stateText
                            + qsTr("Volume %1. ").arg(root.gainText)
                            + (root.master ? "" : qsTr("Integrated %1. ").arg(root.integratedText))
                            + qsTr("Peak %1.").arg(root.levelBucketText)

    // Keyboard: the row itself is a Tab stop so the tracks/delay menu has a
    // keyboard path (Shift+F10 / the menu key). Master has no channel menu.
    // Menu.popup(QPointF) is relative to the popup's parent, which is `root`.
    activeFocusOnTab: !root.master
    Keys.onMenuPressed: {
        if (!root.master)
            channelMenu.popup(Qt.point(root.width / 2, root.height))
    }
    Keys.onPressed: function (event) {
        if (root.master)
            return
        if (event.key === Qt.Key_F10 && (event.modifiers & Qt.ShiftModifier)) {
            channelMenu.popup(Qt.point(root.width / 2, root.height))
            event.accepted = true
        }
    }

    HoverHandler {
        id: rowHover
        onHoveredChanged: root.rowHovered = hovered
    }

    // Hover wash. No left accent bar: the mixer has no selected-channel model,
    // and an accent bar would claim one.
    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: root.rowHovered ? Theme.hover : "transparent"
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    // 2 px keyboard ring, inset so it cannot move the layout. A plain Item has
    // no `visualFocus` (that is a Control property), so the ring follows
    // activeFocus — which a mouse click on a non-focusable Item never takes.
    Rectangle {
        anchors.fill: parent
        anchors.margins: Theme.dividerWidth
        radius: Theme.radiusSm
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: Theme.text
        visible: root.activeFocus
    }

    TapHandler {
        acceptedButtons: Qt.RightButton
        enabled: !root.master
        onTapped: channelMenu.popup()
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space3
        anchors.rightMargin: Theme.space3
        spacing: Theme.space3

        // ------------------------------------------------------------ kind
        Item {
            Layout.preferredWidth: Theme.iconSm
            Layout.preferredHeight: Theme.iconSm
            Layout.alignment: Qt.AlignVCenter

            // Drawn marks rather than an icon font: a wrong MDL2 codepoint is
            // a tofu box, and the wave-1 icon set (Icon.qml) does not exist
            // yet. When it lands this becomes Icon { name: root.kindName }.
            Rectangle {
                visible: root.master
                x: 1; y: 4; width: 2; height: 8
                color: Theme.faint
            }
            Rectangle {
                visible: root.master
                x: 4; y: 1; width: 2; height: 11
                color: Theme.muted
            }
            Rectangle {
                visible: root.master
                x: 7; y: 6; width: 2; height: 6
                color: Theme.faint
            }
            Rectangle {
                visible: root.master
                x: 10; y: 2; width: 2; height: 10
                color: Theme.muted
            }

            // Desktop: a screen on a stand.
            Rectangle {
                visible: !root.master && root.kindLabel === "DESKTOP"
                x: 0; y: 1; width: 12; height: 8
                radius: 1
                color: "transparent"
                border.width: Theme.dividerWidth
                border.color: Theme.muted
            }
            Rectangle {
                visible: !root.master && root.kindLabel === "DESKTOP"
                x: 5; y: 9; width: 2; height: 2
                color: Theme.muted
            }
            Rectangle {
                visible: !root.master && root.kindLabel === "DESKTOP"
                x: 3; y: 11; width: 6; height: 1
                color: Theme.muted
            }

            // Mic: capsule, stem, base.
            Rectangle {
                visible: !root.master && root.kindLabel === "MIC/AUX"
                x: 4; y: 0; width: 4; height: 7
                radius: 2
                color: Theme.muted
            }
            Rectangle {
                visible: !root.master && root.kindLabel === "MIC/AUX"
                x: 5; y: 7; width: 2; height: 3
                color: Theme.muted
            }
            Rectangle {
                visible: !root.master && root.kindLabel === "MIC/AUX"
                x: 3; y: 10; width: 6; height: 1
                color: Theme.muted
            }

            // Soundboard: a 2 x 2 pad grid.
            Repeater {
                model: 4
                Rectangle {
                    visible: !root.master && root.kindLabel === "SOUNDBOARD"
                    x: (index % 2) * 7
                    y: Math.floor(index / 2) * 7
                    width: 5
                    height: 5
                    radius: 1
                    color: Theme.muted
                }
            }

            // Device and everything else: a jacked box.
            Rectangle {
                visible: !root.master && root.kindLabel !== "DESKTOP"
                         && root.kindLabel !== "MIC/AUX"
                         && root.kindLabel !== "SOUNDBOARD"
                x: 1; y: 2; width: 10; height: 8
                radius: 1
                color: "transparent"
                border.width: Theme.dividerWidth
                border.color: root.kindLabel === "DEVICE" ? Theme.muted : Theme.faint
            }
            Rectangle {
                visible: !root.master && root.kindLabel !== "DESKTOP"
                         && root.kindLabel !== "MIC/AUX"
                         && root.kindLabel !== "SOUNDBOARD"
                x: 4; y: 5; width: 4; height: 2
                radius: 1
                color: Theme.faint
            }
        }

        // ------------------------------------------------------------ name
        Text {
            id: nameText
            Layout.fillWidth: true
            Layout.minimumWidth: 48
            Layout.maximumWidth: 200
            Layout.alignment: Qt.AlignVCenter
            text: root.label
            elide: Text.ElideRight
            color: (root.muted || (!root.active && !root.master)) ? Theme.faint
                   : root.rowHovered ? Theme.text : Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            font.weight: Font.DemiBold
            Behavior on color { ColorAnimation { duration: Theme.animMs } }

            HoverHandler { id: nameHover }

            ToolTip.visible: nameHover.hovered
            ToolTip.text: root.master
                          ? qsTr("Master · post-mix gain, every track and the monitor mix")
                          : root.label + " · " + root.kindLabel
                            + (root.tracksLabel !== "" ? " · " + root.tracksLabel : "")
                            + root.totalDelayText
                            + (root.silencedBySolo ? " · silent: another channel is soloed" : "")
                            + "\npeak " + root.levelText(root.peak)
                            + " · rms " + root.levelText(root.rms)
                            + " · hold " + root.levelText(root.held)
                            + "\nI " + root.integratedText
            ToolTip.delay: 400
        }

        // ----------------------------------------------------------- meter
        Item {
            id: meter
            Layout.fillWidth: true
            Layout.minimumWidth: 48
            Layout.preferredHeight: Theme.space3
            Layout.alignment: Qt.AlignVCenter

            // A level is a value, not a shape: the bucket text comes from the
            // row so a 30 Hz name change never reaches the reader.
            Accessible.role: Accessible.ProgressBar
            Accessible.name: root.master ? qsTr("Master level meter")
                                         : root.label + qsTr(" level meter")
            Accessible.description: root.levelBucketText

            // The well: the scale painted once at 22 %, so the zones read even
            // with no signal. One pixel of inset keeps the hairline border on
            // the outside and the rounded ends intact.
            Rectangle {
                id: well
                anchors.fill: parent
                radius: Theme.radiusXs
                color: Theme.bg
                border.width: Theme.dividerWidth
                border.color: Theme.lineSoft
            }

            readonly property int inset: Theme.dividerWidth
            readonly property real trackWidth: Math.max(0, well.width - meter.inset * 2)
            readonly property real trackHeight: Math.max(0, well.height - meter.inset * 2)
            readonly property real trackRadius: Math.max(0, Theme.radiusXs - meter.inset)

            // Unlit scale.
            Rectangle {
                x: meter.inset
                y: meter.inset
                width: meter.trackWidth
                height: meter.trackHeight
                radius: meter.trackRadius
                opacity: 0.22
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.00; color: Theme.meter }
                    GradientStop { position: 0.58; color: Theme.meter }
                    GradientStop { position: 0.66; color: Theme.meterHot }
                    GradientStop { position: 0.82; color: Theme.meterHot }
                    GradientStop { position: 0.90; color: Theme.meterPeak }
                    GradientStop { position: 1.00; color: Theme.meterPeak }
                }
            }

            // The lit part is the same scale at full saturation, revealed by
            // clipping: the gradient is never compressed into the fill.
            Item {
                x: meter.inset
                y: meter.inset
                width: Math.round(meter.trackWidth * root.bodyFraction)
                height: meter.trackHeight
                clip: true

                Rectangle {
                    width: meter.trackWidth
                    height: meter.trackHeight
                    radius: meter.trackRadius
                    gradient: Gradient {
                        orientation: Gradient.Horizontal
                        GradientStop { position: 0.00; color: Theme.meter }
                        GradientStop { position: 0.58; color: Theme.meter }
                        GradientStop { position: 0.66; color: Theme.meterHot }
                        GradientStop { position: 0.82; color: Theme.meterHot }
                        GradientStop { position: 0.90; color: Theme.meterPeak }
                        GradientStop { position: 1.00; color: Theme.meterPeak }
                    }
                }
            }

            // Threshold hairlines: -18 dB (70 %) and -6 dB (90 %).
            Rectangle {
                x: meter.inset + Math.round(meter.trackWidth * root.dbFraction(-18))
                y: meter.inset
                width: Theme.dividerWidth
                height: meter.trackHeight
                color: Theme.text
                opacity: 0.28
            }
            Rectangle {
                x: meter.inset + Math.round(meter.trackWidth * root.dbFraction(-6))
                   - Theme.dividerWidth
                y: meter.inset
                width: Theme.dividerWidth
                height: meter.trackHeight
                color: Theme.text
                opacity: 0.28
            }

            // Peak hold. No glow: a blurred rect is a GPU pass.
            Rectangle {
                visible: root.holdFraction > 0.004
                x: meter.inset + Math.max(0, Math.min(meter.trackWidth - 2,
                                                      Math.round(meter.trackWidth
                                                                 * root.holdFraction) - 1))
                y: meter.inset
                width: 2
                height: meter.trackHeight
                color: Theme.text
            }

            // Clip lamp, latched at the right end of the track.
            Rectangle {
                x: meter.inset + meter.trackWidth - 4
                y: meter.inset
                width: 4
                height: meter.trackHeight
                color: root.clipped ? Theme.live
                                    : Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.16)
            }

            // 24 px hit target for the 4 px lamp: clicking clears the latch.
            Item {
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                width: Theme.controlSm
                height: Theme.controlSm

                TapHandler {
                    enabled: root.clipped
                    acceptedButtons: Qt.LeftButton
                    onTapped: root.clipCleared()
                }

                ToolTip.visible: clipHover.hovered && root.clipped
                ToolTip.text: qsTr("Clip latched — click to clear")
                ToolTip.delay: 400
                HoverHandler { id: clipHover }
            }
        }

        // ----------------------------------------------------------- fader
        // The one fader language (FerrousSlider). Drag writes go through
        // MixerBridge's ~50 ms coalescer; release commits.
        FerrousSlider {
            id: fader
            Layout.preferredWidth: 64
            Layout.preferredHeight: 20
            Layout.alignment: Qt.AlignVCenter
            dimmed: root.muted
            enabled: root.volumeEnabled
            from: -60
            to: 6
            value: root.volumeDb
            Accessible.role: Accessible.Slider
            Accessible.name: root.master ? qsTr("Master volume")
                                         : root.label + qsTr(" volume")
            Accessible.description: root.volumeDb.toFixed(1)
                                    + qsTr(" dB, minus 60 to plus 6")
            onMoved: root.volumeEdited(value)
            onPressedChanged: {
                if (!pressed)
                    root.volumeCommitted()
            }

            ToolTip.visible: faderHover.hovered
            ToolTip.text: root.volumeTooltip !== ""
                          ? root.volumeTooltip
                          : (root.muted ? qsTr("Unmute %1 to hear it").arg(root.label)
                                        : qsTr("Volume %1").arg(root.gainText))
            ToolTip.delay: 400
            HoverHandler { id: faderHover }
        }

        // ------------------------------------------------------------- gain
        Text {
            Layout.minimumWidth: 52
            Layout.preferredWidth: 52
            Layout.alignment: Qt.AlignVCenter
            horizontalAlignment: Text.AlignRight
            text: root.gainText
            // The value dims when muted; the M key says why.
            color: root.muted ? Theme.faint
                   : root.hotGain ? Theme.warn : Theme.text
            elide: Text.ElideRight
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontTable
            font.weight: Font.DemiBold
            Accessible.role: Accessible.StaticText
            Accessible.name: root.master ? qsTr("Master gain %1").arg(root.gainText)
                                         : qsTr("%1 gain %2").arg(root.label).arg(root.gainText)
        }

        // ------------------------------------------------------------- keys
        // 24 px minimum hit target (Theme.controlSm). M and S both use the
        // shared control's `selected` state; the letters and the row's own
        // dimming carry the difference (FerrousButton has no amber variant,
        // and red means on air/destructive only).
        RowLayout {
            visible: !root.master
            Layout.alignment: Qt.AlignVCenter
            spacing: Theme.space1

            FerrousButton {
                text: "M"
                compact: true
                implicitWidth: Theme.controlSm
                implicitHeight: Theme.controlSm
                leftPadding: 0
                rightPadding: 0
                selected: root.muted
                Accessible.name: root.muted ? qsTr("Unmute %1").arg(root.label)
                                            : qsTr("Mute %1").arg(root.label)
                onClicked: root.muteToggled()
                ToolTip.visible: muteHover.hovered
                ToolTip.text: root.muted ? "Unmute " + root.label : "Mute " + root.label
                ToolTip.delay: 400
                HoverHandler { id: muteHover }
            }

            FerrousButton {
                text: "S"
                compact: true
                implicitWidth: Theme.controlSm
                implicitHeight: Theme.controlSm
                leftPadding: 0
                rightPadding: 0
                selected: root.solo
                Accessible.name: root.solo ? qsTr("Un-solo %1").arg(root.label)
                                           : qsTr("Solo %1").arg(root.label)
                Accessible.description: qsTr("Solo silences every channel that is not soloed")
                onClicked: root.soloToggled(!root.solo)
                ToolTip.visible: soloHover.hovered
                ToolTip.text: root.solo
                              ? "Un-solo " + root.label
                              : "Solo " + root.label
                                + "\nSolo silences every channel that is not soloed; mute still wins"
                ToolTip.delay: 400
                HoverHandler { id: soloHover }
            }

            FerrousButton {
                text: "MON"
                compact: true
                implicitWidth: Theme.controlSm
                implicitHeight: Theme.controlSm
                leftPadding: 0
                rightPadding: 0
                font.pixelSize: Theme.fontMicro
                selected: root.monitor !== 0
                Accessible.name: qsTr("Monitor %1").arg(root.label)
                Accessible.description: qsTr("Monitoring: %1. Off, monitor only, monitor and output.")
                                        .arg(root.monitorLabel)
                onClicked: root.monitorCycled()
                ToolTip.visible: monitorHover.hovered
                ToolTip.text: "Monitoring: " + root.monitorLabel
                              + "\nOff \u2192 monitor only \u2192 monitor + output"
                ToolTip.delay: 400
                HoverHandler { id: monitorHover }
            }
        }
    }

    // ------------------------------------------------------------- menu
    Menu {
        id: channelMenu
        parent: root
        width: 190
        title: root.label

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusSm
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        MenuItem {
            text: "Mute channel"
            visible: !root.master
            checkable: true
            checked: root.muted
            onTriggered: root.muteToggled()
        }

        MenuItem {
            text: "Solo channel"
            visible: !root.master
            checkable: true
            checked: root.solo
            onTriggered: root.soloToggled(!root.solo)
        }

        MenuItem {
            text: "Solo silences every other channel; mute still wins"
            visible: !root.master
            enabled: false
        }

        Menu {
            title: "Mix tracks"
            visible: !root.master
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

        MenuSeparator { visible: !root.master }

        MenuItem {
            text: "Delay \u221210 ms"
            visible: !root.master
            enabled: root.delayMs > 0
            onTriggered: root.delayChanged(Math.max(0, root.delayMs - 10))
        }

        MenuItem {
            text: "Delay +10 ms"
            visible: !root.master
            enabled: root.delayMs < 5000
            onTriggered: root.delayChanged(Math.min(5000, root.delayMs + 10))
        }

        MenuItem {
            text: "Reset delay"
            visible: !root.master
            enabled: root.delayMs > 0
            onTriggered: root.delayChanged(0)
        }

        MenuSeparator { visible: !root.master }

        MenuItem {
            text: "Clear clip latch"
            enabled: root.clipped
            onTriggered: root.clipCleared()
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
