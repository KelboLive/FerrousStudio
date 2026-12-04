import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One engine mixer channel: label/kind, vertical fader, stereo peak + RMS
// meter with the engine's decaying peak-hold, gain readout, mute, monitor and
// solo.
//
// Solo is the engine's global, per-channel solo: while any channel is soloed,
// every channel that is not is silent in all track sends and in the monitor
// mix. Mute and the fader are untouched, so clearing the last solo restores
// exactly the previous audible set; a muted channel stays silent even when
// soloed. Tracks and delay are in the right-click menu.
//
// The integrated LUFS readout is EBU R128 for the lowest track the channel is
// mixed into (the ABI exposes loudness per track, not per channel). A silent or
// stale reading is shown as the -70.0 floor, never -inf.
Item {
    id: root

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

    implicitWidth: 92
    implicitHeight: 118
    clip: true

    // A short dock (150 % on a 1366x768 panel, or a splitter dragged up) keeps
    // the controls that must stay reachable — label, fader, dB value, M/S/MON —
    // and drops the loudness readout + bar instead of clipping them.
    readonly property bool compactStrip: height < 150

    // Screen-reader shape: one grouping per channel with the state a listener
    // needs, in the order they need it. The live peak is reported as a bucket,
    // not a number: the meter updates at the snapshot rate and a 30 Hz name
    // change floods NVDA. The fader (below) carries the numeric value with its
    // dB unit, and the loudness text carries LUFS.
    Accessible.role: Accessible.Grouping
    Accessible.name: root.label + qsTr(" channel")
    Accessible.description: (root.muted ? qsTr("muted. ") : "")
                            + (root.solo ? qsTr("soloed. ") : "")
                            + (root.silencedBySolo ? qsTr("silenced by solo. ") : "")
                            + qsTr("Volume %1 dB. ").arg(root.volumeDb.toFixed(1))
                            + qsTr("Integrated %1. ").arg(root.integratedText)
                            + qsTr("Peak %1. ").arg(root.peak > 0.92 ? qsTr("hot")
                                   : root.peak > 0.5 ? qsTr("nominal")
                                   : root.peak > 0.02 ? qsTr("low") : qsTr("silent"))


    // Solo does not touch the fader or mute: it only silences every channel
    // that is not soloed. 0.75 keeps the still-clickable keys readable
    // (0.52 measured 1.75:1 in Graphite, A11Y-AUDIT §4.6).
    opacity: root.silencedBySolo ? 0.75 : 1.0
    Behavior on opacity { NumberAnimation { duration: Theme.animMs } }

    // -60..0 dB maps to 0..1 so the meter has useful resolution where it counts.
    function meterFraction(linear) {
        if (linear <= 0.000001)
            return 0
        const db = 20 * Math.log(linear) / Math.Ln10
        return Math.max(0, Math.min(1, (db + 60) / 60))
    }

    // -70..0 LUFS maps to the loudness bar, so the -70 silence floor is the
    // bottom. An invalid or stale reading keeps a visible dim nub instead.
    function loudnessFraction(lufs, valid) {
        if (!valid)
            return 0.04
        return Math.max(0.04, Math.min(1, (lufs + 70) / 70))
    }

    HoverHandler { id: hover }

    TapHandler {
        acceptedButtons: Qt.RightButton
        onTapped: channelMenu.popup()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: Theme.space1

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: root.label
                elide: Text.ElideRight
                color: root.silencedBySolo ? Theme.faint
                       : hover.hovered ? Theme.text : Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.weight: Font.DemiBold
                Behavior on color { ColorAnimation { duration: Theme.animMs } }

                ToolTip.visible: hover.hovered
                ToolTip.text: root.label + " · " + root.kindLabel
                              + (root.tracksLabel !== "" ? " · " + root.tracksLabel : "")
                              + (root.totalDelayText)
                              + (root.silencedBySolo ? " · silent: another channel is soloed" : "")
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
            spacing: Theme.space3

            Slider {
                id: fader
                Layout.fillHeight: true
                // The dock can be short: the fader gives way first so the
                // readouts and the M/S/MON row never spill past the dock edge.
                Layout.minimumHeight: 0
                Layout.preferredHeight: 32
                Layout.preferredWidth: 26
                orientation: Qt.Vertical
                hoverEnabled: true
                from: -60
                to: 6
                value: root.volumeDb
                Accessible.role: Accessible.Slider
                Accessible.name: root.label + " volume"
                Accessible.description: root.volumeDb.toFixed(1)
                                        + " dB, minus 60 to plus 6"
                onMoved: root.volumeEdited(value)
                onPressedChanged: {
                    if (!pressed)
                        root.volumeCommitted()
                }

                background: Rectangle {
                    x: (fader.width - 6) / 2
                    y: 0
                    width: 6
                    height: fader.height
                    radius: 3
                    color: Theme.track

                    Rectangle {
                        y: (1 - fader.visualPosition) * fader.height
                        width: parent.width
                        height: (1 - fader.visualPosition) * fader.height
                        radius: 3
                        color: root.muted ? Theme.faint
                                          : fader.pressed ? Theme.accent : Theme.accentDim
                        Behavior on color { ColorAnimation { duration: Theme.animMs } }
                    }
                }

                handle: Rectangle {
                    x: (fader.width - width) / 2
                    y: (1 - fader.visualPosition) * (fader.height - height)
                    width: 20
                    height: 10
                    radius: 3
                    color: fader.pressed ? Theme.accent
                                         : fader.hovered ? Qt.lighter(Theme.accent, 1.12)
                                                         : Theme.surface
                    border.width: Theme.borderWidth
                    border.color: fader.hovered ? Theme.accent : Theme.border
                    Behavior on color { ColorAnimation { duration: Theme.animMs } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
                }
            }

            Item {
                Layout.fillHeight: true
                Layout.preferredWidth: 10

                // A level meter is a value, not a shape: the role and the
                // bucketed description come from the channel group above.
                Accessible.role: Accessible.ProgressBar
                Accessible.name: root.label + qsTr(" level meter")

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
            text: root.muted ? qsTr("muted") : root.volumeDb.toFixed(1) + " dB"
            // Announced with its unit; the text itself already carries "dB".
            Accessible.role: Accessible.StaticText
            Accessible.name: text
            color: root.muted ? Theme.warn
                   : hover.hovered ? Theme.text : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        Text {
            Layout.alignment: Qt.AlignHCenter
            visible: !root.compactStrip
            text: "I " + root.integratedText
            // The visible line is abbreviated ("I -23.0"); the name spells the
            // unit so a screen reader never reads a bare number.
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Integrated loudness %1").arg(root.integratedText)
            // A silent track (valid bit clear) or a reading older than 5 s is
            // the dim -70.0 floor, never -inf.
            color: root.integratedValid ? Theme.muted : Theme.faint
            opacity: root.integratedValid ? 1.0 : 0.55
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro

            ToolTip.visible: loudnessHover.hovered
            ToolTip.text: "EBU R128 integrated loudness for track " + root.loudnessTrackText
                          + (root.integratedValid
                             ? ""
                             : "\nNo valid reading (silence or older than 5 s): shown as -70.0")
            ToolTip.delay: 400

            HoverHandler { id: loudnessHover }
        }

        // Loudness bar: -40..0 LUFS maps across the strip. An invalid/stale
        // reading keeps a dim nub at the floor instead of disappearing or
        // reading -inf.
        Rectangle {
            Layout.alignment: Qt.AlignHCenter
            visible: !root.compactStrip
            Layout.preferredWidth: 56
            Layout.preferredHeight: 4
            radius: 2
            color: Theme.track

            Rectangle {
                width: parent.width * root.loudnessFraction(root.integrated, root.integratedValid)
                height: parent.height
                radius: 2
                color: root.integratedValid ? Theme.accent : Theme.faint
                opacity: root.integratedValid ? 0.85 : 0.5
            }
        }

        // M/S/MON: 24 px high (the 24 px minimum hit target), 24 + 24 + 40 +
        // 2 x 2 px = 92 px exactly, so MON never elides inside the 92 px strip
        // (C09). The extra 2 px come out of the fader, which fills height.
        RowLayout {
            Layout.alignment: Qt.AlignHCenter
            spacing: Theme.space1

            FerrousButton {
                text: "M"
                compact: true
                implicitWidth: 24
                implicitHeight: Theme.controlSm
                leftPadding: Theme.space1
                rightPadding: Theme.space1
                checkable: false
                danger: root.muted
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
                implicitWidth: 24
                implicitHeight: Theme.controlSm
                leftPadding: Theme.space1
                rightPadding: Theme.space1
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
                implicitWidth: 40
                implicitHeight: Theme.controlSm
                leftPadding: Theme.space1
                rightPadding: Theme.space1
                selected: root.monitor !== 0
                Accessible.name: qsTr("Monitor %1").arg(root.label)
                Accessible.description: qsTr("Monitoring: %1. Off, monitor only, monitor and output.")
                                        .arg(root.monitorLabel)
                onClicked: root.monitorCycled()
                ToolTip.visible: monitorHover.hovered
                ToolTip.text: "Monitoring: " + root.monitorLabel
                              + "\nOff → monitor only → monitor + output"
                ToolTip.delay: 400
                HoverHandler { id: monitorHover }
            }
        }
    }

    // Helpers used by the tooltips above (kept out of the bindings for clarity).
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

        MenuItem {
            text: "Solo channel"
            checkable: true
            checked: root.solo
            onTriggered: root.soloToggled(!root.solo)
        }

        MenuItem {
            text: "Solo silences every other channel; mute still wins"
            enabled: false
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
    }

    Connections {
        target: root
        function onVolumeDbChanged() {
            if (!fader.pressed)
                fader.value = root.volumeDb
        }
    }
}
