import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One engine mixer channel, as the approved row (docs/mockups/ui-studio-v4.html
// ".mrow" / ".who" / ".tr" / ".hmeter" / ".vol" / ".k", :110-141):
//
//   kind mark · name · track chips · hmeter · volcol · 22 px key   (34 px, one line)
//
// Three forms share this file, so the shell keeps exactly one meter painter and
// one fader (the inline components below are driven only by their own
// properties — they never reach into this file's ids):
//
//   "row"     the channel row (a band column)
//   "meter"   the band master's 9 px hmeter, no row chrome
//   "fader"   the band master's vol rail (the mockup draws only the -3.0 dB
//             readout in the master; the shipped post-mix gain control is kept
//             as the same rail the rows use)
//
// Everything the old strip had is still here and still calls the same bridge
// slots: fader (debounced by MixerBridge, flushed on release), mute, the
// engine's global solo, the three-state monitor, and the context menu for
// tracks and delay.
//
// ---------------------------------------------------------------- the meter
// The scale is painted once on the track and the lit part is *clipped*; a
// gradient is never squeezed into the fill (mockups/README.md, "Meters").
//   * the scale: green to 58 %, an 8 % blend, amber to 82 %, an 8 % blend, red
//     above 90 % — the mockup's --zone/--zonelit stops on the shell's -60..0 dB
//     mapping (app/src/mixer.rs db_to_meter) so a level lands on the same x on
//     every row;
//   * the unlit well is the same scale at 22 % (red 26 %), so the zones read
//     before any signal arrives;
//   * no threshold hairlines and no glow: the mockup's blurred shadows are
//     skipped, the colours stay solid (docs/GPU-BUDGET.md).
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
// menu's "Clear clip latch", or the header's clip chip clears it. The latch
// lives in the panel, so a recreated delegate cannot lose one.
//
// --------------------------------------------------------------- the one key
// The mockup draws exactly one 22 px key per row (.k m / .k mon / .k): mute,
// monitoring or solo. The engine keeps three independent per-channel states,
// so the key shows the one that is on (mute first, then monitor, then solo) and
// clicking it acts on exactly the state it shows. The two states it is not
// showing stay on the row menu (right-click, Shift+F10 or the menu key, which
// is also the only path that switches monitoring on) and in the tooltip.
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
    // The master forms (and their text) are the engine's post-mix strip.
    property bool master: false
    // The master fader is gated on ferrous_audio_set_master_volume.
    property bool volumeEnabled: true
    // Empty: the row composes its own fader tooltip.
    property string volumeTooltip: ""

    // "row" | "meter" | "fader" (see the header). A form is the row, the band
    // master's meter, or the band master's fader — one control each.
    property string form: "row"
    // UI-only selection (MixerPanel owns the selected id; no engine state).
    property bool selected: false
    // Track chips drawn in `.trs`: the mockup draws three (11 px each). The
    // real mask drives them, so a chip is never faked on; tracks past the third
    // are named in the tooltip and toggled from the row menu.
    property int trackChips: 3

    signal clipLatched()
    signal clipCleared()
    signal selectedClicked()

    implicitWidth: 360
    implicitHeight: 34
    clip: true

    // ----------------------------------------------------------- ballistics
    readonly property int releaseDbPerSecond: 24
    readonly property int holdMs: 1500
    readonly property int muteFadeMs: 250
    readonly property real floorDb: -60
    readonly property real clipLinear: 0.999
    // The engine fader range (MixerBridge::kMinDb..kMaxDb).
    readonly property real faderMinDb: -60
    readonly property real faderMaxDb: 6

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
    // The mockup's `.db` cell carries the number only, with a typographic
    // minus (U+2212) so the tabular column does not jump between signs.
    readonly property string gainLabel: (root.volumeDb < 0 ? "\u2212" : "")
                                        + Math.abs(root.volumeDb).toFixed(1)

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

    readonly property string stateText: (root.selected ? qsTr("selected. ") : "")
                                        + (root.muted ? qsTr("muted. ") : "")
                                        + (root.solo ? qsTr("soloed. ") : "")
                                        + (root.silencedBySolo ? qsTr("silenced by solo. ") : "")
                                        + (!root.active && !root.master ? qsTr("channel idle. ") : "")

    // Tooltip helpers (kept out of the bindings for clarity).
    readonly property string totalDelayText: (root.delayMs > 0
                                              ? " · " + root.delayMs + " ms delay" : "")
                                             + (root.bufferedMs > 0
                                                ? " · " + root.bufferedMs.toFixed(0)
                                                  + " ms buffered" : "")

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

    // One grouping per row channel, with the state a listener needs, in order.
    // The meter and fader forms carry their own control role instead.
    Accessible.role: root.form === "row" ? Accessible.Grouping : Accessible.StaticText
    Accessible.ignored: root.form !== "row"
    Accessible.name: root.master ? qsTr("Master") : root.label + qsTr(" channel")
    Accessible.description: root.stateText
                            + qsTr("Volume %1. ").arg(root.gainText)
                            + (root.master ? "" : qsTr("Integrated %1. ").arg(root.integratedText))
                            + qsTr("Peak %1.").arg(root.levelBucketText)

    // Keyboard: the row itself is a Tab stop so the tracks/delay menu has a
    // keyboard path (Shift+F10 / the menu key). Master has no channel menu.
    // Menu.popup(QPointF) is relative to the popup's parent, which is `root`.
    activeFocusOnTab: root.form === "row" && !root.master
    Keys.onMenuPressed: {
        if (root.form === "row" && !root.master)
            channelMenu.popup(Qt.point(root.width / 2, root.height))
    }
    Keys.onPressed: function (event) {
        if (root.form !== "row" || root.master)
            return
        if (event.key === Qt.Key_F10 && (event.modifiers & Qt.ShiftModifier)) {
            channelMenu.popup(Qt.point(root.width / 2, root.height))
            event.accepted = true
        }
    }

    HoverHandler {
        id: rowHover
        enabled: root.form === "row"
        onHoveredChanged: root.rowHovered = hovered
    }

    // ---------------------------------------------------------------- row bg
    // The mockup's `.mrow:hover` wash and its `.mrow.on` selection: accent-soft
    // fill plus the 2 px --accent left border. Selection is UI-only (clicking a
    // row selects it); the engine has no selected-channel concept.
    Rectangle {
        anchors.fill: parent
        radius: Theme.radius6
        color: root.selected ? Theme.accentSoft
                             : root.rowHovered ? Theme.hover
                                               : "transparent"
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    Rectangle {
        visible: root.selected && root.form === "row"
        anchors.left: parent.left
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        width: 2
        radius: 1
        color: Theme.accent
    }

    // 2 px keyboard ring, inset so it cannot move the layout. A plain Item has
    // no `visualFocus` (that is a Control property), so the ring follows
    // activeFocus — which a mouse click on a non-focusable Item never takes.
    Rectangle {
        anchors.fill: parent
        anchors.margins: Theme.dividerWidth
        radius: Theme.radius6
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: Theme.text
        visible: root.activeFocus && root.form === "row"
    }

    TapHandler {
        acceptedButtons: Qt.RightButton
        enabled: root.form === "row" && !root.master
        onTapped: channelMenu.popup()
    }

    TapHandler {
        acceptedButtons: Qt.LeftButton
        enabled: root.form === "row"
        onTapped: root.selectedClicked()
    }

    // ------------------------------------------------------------------ row
    RowLayout {
        visible: root.form === "row"
        anchors.fill: parent
        // `.mrow{padding:0 5px}` + its 2 px left border.
        anchors.leftMargin: 7
        anchors.rightMargin: 5
        // `.mrow{gap:7px}` — off the 2/4/8/12 scale on purpose.
        spacing: 7

        // ------------------------------------------------------------ who
        // `.who{display:flex;gap:5px}`: 12 px kind mark, 11 px name, `.trs`.
        RowLayout {
            id: who
            Layout.fillWidth: true
            Layout.preferredWidth: 116
            Layout.minimumWidth: 90
            Layout.maximumWidth: 142
            Layout.alignment: Qt.AlignVCenter
            spacing: 5

            Item {
                Layout.preferredWidth: Theme.iconSm
                Layout.preferredHeight: Theme.iconSm
                Layout.alignment: Qt.AlignVCenter

                // Drawn marks rather than an icon font: a wrong MDL2 codepoint
                // is a tofu box, and the wave-1 icon set (Icon.qml) does not
                // exist yet. When it lands this becomes Icon { name: kindName }.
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

            Text {
                id: nameText
                Layout.fillWidth: true
                Layout.minimumWidth: 30
                Layout.alignment: Qt.AlignVCenter
                text: root.label
                elide: Text.ElideRight
                // `.mrow.mute .nm{color:var(--faint)}` and the idle channel
                // (engine state) reads faint too; every other row is --text.
                color: (root.muted || (!root.active && !root.master)) ? Theme.faint
                                                                     : Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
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

            // `.trs`: the track chips. 11 x 11, radius 2, 2 px apart. A chip is
            // lit for the real track mask bit — never faked — and the numbers
            // are the engine's track numbers (bit 0 is track 1).
            Row {
                Layout.alignment: Qt.AlignVCenter
                spacing: 2

                Repeater {
                    model: root.trackChips

                    Rectangle {
                        required property int index
                        readonly property bool lit: (root.tracks & (1 << index)) !== 0

                        width: 11
                        height: 11
                        radius: Theme.radius2
                        color: lit ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                             Theme.accent.b, 0.22)
                                   : Theme.mockBox
                        border.width: Theme.borderWidth
                        border.color: lit ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                    Theme.accent.b, 0.6)
                                          : Theme.border

                        Text {
                            anchors.centerIn: parent
                            text: index + 1
                            color: parent.lit ? Theme.mockTrOn : Theme.mockTrOff
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.weight: Font.Bold
                            Accessible.ignored: true
                        }
                    }
                }
            }

            Accessible.ignored: true
        }

        // ----------------------------------------------------------- meter
        Meter {
            Layout.fillWidth: true
            Layout.minimumWidth: 40
            Layout.preferredHeight: 7
            Layout.alignment: Qt.AlignVCenter

            bodyFraction: root.bodyFraction
            holdFraction: root.holdFraction
            clipped: root.clipped
            accessibleName: root.master ? qsTr("Master level meter")
                                        : root.label + qsTr(" level meter")
            accessibleDescription: root.levelBucketText
            clearTooltip: qsTr("Clip latched \u2014 click to clear")
            onClipCleared: root.clipCleared()
        }

        // ----------------------------------------------------------- volcol
        // `.volcol{gap:8px}`: the rail (`.vol`, 12 px) and the `.db` cell.
        // `minmax(70px,104px)` from `.mrow`.
        RowLayout {
            Layout.preferredWidth: 104
            Layout.minimumWidth: 70
            Layout.maximumWidth: 104
            Layout.alignment: Qt.AlignVCenter
            spacing: 8

            Rail {
                Layout.fillWidth: true
                Layout.preferredHeight: 12

                volumeDb: root.volumeDb
                fromDb: root.faderMinDb
                toDb: root.faderMaxDb
                dimmed: root.muted
                controlEnabled: root.volumeEnabled
                accessibleName: root.master ? qsTr("Master volume")
                                            : root.label + qsTr(" volume")
                accessibleDescription: root.volumeDb.toFixed(1)
                                       + qsTr(" dB, minus 60 to plus 6")
                tooltipText: root.volumeTooltip !== ""
                             ? root.volumeTooltip
                             : (root.muted ? qsTr("Unmute %1 to hear it").arg(root.label)
                                           : qsTr("Volume %1").arg(root.gainText))
                onMoved: function (db) { root.volumeEdited(db) }
                onCommitted: root.volumeCommitted()
            }

            Text {
                Layout.preferredWidth: 40
                Layout.minimumWidth: 40
                Layout.alignment: Qt.AlignVCenter
                horizontalAlignment: Text.AlignRight
                text: root.gainLabel
                // The value dims when muted; the M key says why.
                color: root.muted ? Theme.faint
                       : root.hotGain ? Theme.mockWarn : Theme.text
                elide: Text.ElideRight
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
                Accessible.role: Accessible.StaticText
                Accessible.name: root.master ? qsTr("Master gain %1").arg(root.gainText)
                                             : qsTr("%1 gain %2").arg(root.label).arg(root.gainText)
            }
        }

        // ------------------------------------------------------------- key
        // One 22 px key, as the mockup draws it. `.k.m.on` is amber,
        // `.k.mon.on` (and solo, same routing family) is cyan.
        Key {
            id: rowKey
            Layout.alignment: Qt.AlignVCenter
            visible: !root.master

            glyph: root.muted ? "M" : root.monitor !== 0 ? "\u25C9"
                                                     : root.solo ? "S" : "M"
            lit: root.muted || root.monitor !== 0 || root.solo
            tone: root.muted ? "mute" : "route"

            accessibleName: root.muted ? qsTr("Unmute %1").arg(root.label)
                            : root.monitor !== 0 ? qsTr("Change monitoring for %1").arg(root.label)
                            : root.solo ? qsTr("Un-solo %1").arg(root.label)
                            : qsTr("Mute %1").arg(root.label)
            accessibleDescription: qsTr("Monitoring: %1. Mute and solo are also on the "
                                        + "row menu (Shift+F10).").arg(root.monitorLabel)
            tooltipText: root.muted
                         ? qsTr("Muted \u2014 click to unmute")
                         : root.monitor !== 0
                           ? qsTr("Monitoring: %1 \u2014 click to change").arg(root.monitorLabel)
                           : root.solo
                             ? qsTr("Soloed \u2014 click to un-solo")
                             : qsTr("Mute %1\nSolo and monitoring are on the row menu "
                                    + "(right-click or Shift+F10)").arg(root.label)
            onTriggered: {
                if (root.muted)
                    root.muteToggled()
                else if (root.monitor !== 0)
                    root.monitorCycled()
                else if (root.solo)
                    root.soloToggled(false)
                else
                    root.muteToggled()
            }
        }
    }

    // ------------------------------------------------------------- meter form
    // The band master's 9 px hmeter: the same painter and ballistics, no row.
    Meter {
        visible: root.form === "meter"
        anchors.fill: parent

        bodyFraction: root.bodyFraction
        holdFraction: root.holdFraction
        clipped: root.clipped
        accessibleName: qsTr("Master level meter")
        accessibleDescription: root.levelBucketText
        clearTooltip: qsTr("Clip latched \u2014 click to clear")
        onClipCleared: root.clipCleared()
    }

    // ------------------------------------------------------------- fader form
    // The band master's vol rail (the mockup's master draws its readout only;
    // the gain it reads is still adjustable here).
    Rail {
        visible: root.form === "fader"
        anchors.fill: parent

        volumeDb: root.volumeDb
        fromDb: root.faderMinDb
        toDb: root.faderMaxDb
        dimmed: root.muted
        controlEnabled: root.volumeEnabled
        accessibleName: qsTr("Master volume")
        accessibleDescription: root.volumeDb.toFixed(1) + qsTr(" dB, minus 60 to plus 6")
        tooltipText: root.volumeTooltip !== "" ? root.volumeTooltip
                                               : qsTr("Master gain %1").arg(root.gainText)
        onMoved: function (db) { root.volumeEdited(db) }
        onCommitted: root.volumeCommitted()
    }

    // ------------------------------------------------------------ components
    // `.hmeter` (:122-127): 7 px (9 px in the master), radius 3, the --zone
    // scale unlit, `--zonelit` clipped to the level, a 2 px hold line and a
    // 3 px clip cap. The ring is the mockup's inset box-shadow drawn as a
    // 1 px border in --mockInset; there is no glow (a blur is a GPU pass).
    component Meter: Item {
        id: meter

        property real bodyFraction: 0
        property real holdFraction: 0
        property bool clipped: false
        property string accessibleName: ""
        property string accessibleDescription: ""
        property string clearTooltip: ""

        signal clipCleared()

        implicitWidth: 120
        implicitHeight: 7

        Accessible.role: Accessible.ProgressBar
        Accessible.name: meter.accessibleName
        Accessible.description: meter.accessibleDescription

        // The unlit scale: the same stops at the mockup's --zone alphas.
        Rectangle {
            anchors.fill: parent
            radius: Theme.radius3
            gradient: Gradient {
                orientation: Gradient.Horizontal
                GradientStop {
                    position: 0.00
                    color: Qt.rgba(Theme.mockGood.r, Theme.mockGood.g, Theme.mockGood.b, 0.22)
                }
                GradientStop {
                    position: 0.58
                    color: Qt.rgba(Theme.mockGood.r, Theme.mockGood.g, Theme.mockGood.b, 0.22)
                }
                GradientStop {
                    position: 0.66
                    color: Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.22)
                }
                GradientStop {
                    position: 0.82
                    color: Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.22)
                }
                GradientStop {
                    position: 0.90
                    color: Qt.rgba(Theme.mockLive.r, Theme.mockLive.g, Theme.mockLive.b, 0.26)
                }
                GradientStop {
                    position: 1.00
                    color: Qt.rgba(Theme.mockLive.r, Theme.mockLive.g, Theme.mockLive.b, 0.26)
                }
            }
        }

        // The lit part is the same scale at full saturation, revealed by
        // clipping: the gradient is never compressed into the fill.
        Item {
            width: Math.max(0, Math.round(meter.width * meter.bodyFraction))
            height: meter.height
            clip: true

            Rectangle {
                width: meter.width
                height: meter.height
                radius: Theme.radius3
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.00; color: Theme.mockGood }
                    GradientStop { position: 0.58; color: Theme.mockGood }
                    GradientStop { position: 0.66; color: Theme.mockWarn }
                    GradientStop { position: 0.82; color: Theme.mockWarn }
                    GradientStop { position: 0.90; color: Theme.mockLive }
                    GradientStop { position: 1.00; color: Theme.mockLive }
                }
            }
        }

        // Peak hold: 2 px, --mockInk, no glow.
        Rectangle {
            visible: meter.holdFraction > 0.004
            x: Math.max(0, Math.min(meter.width - 2,
                                    Math.round(meter.width * meter.holdFraction) - 1))
            y: 0
            width: 2
            height: meter.height
            color: Theme.mockInk
        }

        // Clip cap: 3 px at the right end, --mockClipCap until it latches.
        Rectangle {
            x: meter.width - 3
            y: 0
            width: 3
            height: meter.height
            radius: Theme.radius2
            color: meter.clipped ? Theme.mockLive : Theme.mockClipCap
        }

        // The inset ring, drawn last so it rings the fill too.
        Rectangle {
            anchors.fill: parent
            radius: Theme.radius3
            color: "transparent"
            border.width: Theme.borderWidth
            border.color: Theme.mockInset
        }

        // 24 px hit target for the 3 px lamp: clicking clears the latch.
        Item {
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: Theme.controlSm
            height: Math.max(meter.height, Theme.controlSm)

            TapHandler {
                enabled: meter.clipped
                acceptedButtons: Qt.LeftButton
                onTapped: meter.clipCleared()
            }

            ToolTip.visible: clipHover.hovered && meter.clipped
            ToolTip.text: meter.clearTooltip
            ToolTip.delay: 400
            HoverHandler { id: clipHover }
        }
    }

    // `.vol` (:129-134): a 3 px well, the fill at rgba(accent,.6), a 1 px
    // unity tick and the 8 x 10 knob. The knob is one gradient (mockKnobA ->
    // mockKnobB) and one border; its drop shadow is skipped. The unity tick is
    // placed at the engine's own 0 dB (see unityFraction): the mockup's 78 %
    // assumes its own taper, and on the linear -60..+6 dB fader 78 % would
    // point at -8.5 dB.
    component Rail: Item {
        id: rail

        property real volumeDb: 0
        property real fromDb: -60
        property real toDb: 6
        property bool dimmed: false
        property bool controlEnabled: true
        property string accessibleName: ""
        property string accessibleDescription: ""
        property string tooltipText: ""

        signal moved(real db)
        signal committed()

        implicitWidth: 70
        implicitHeight: 12

        readonly property real span: rail.toDb - rail.fromDb
        readonly property real valueFraction: rail.span <= 0 ? 0
                                             : Math.max(0, Math.min(1, (rail.volumeDb - rail.fromDb)
                                                                       / rail.span))
        // While the pointer owns the rail the knob follows the pointer, not the
        // ~50 ms bridge round trip (`-1` means "not dragging").
        property real dragFraction: -1
        readonly property real shownFraction: rail.dragFraction >= 0 ? rail.dragFraction
                                                                     : rail.valueFraction
        readonly property real unityFraction: (0 - rail.fromDb) / Math.max(0.0001, rail.span)

        opacity: rail.controlEnabled ? 1.0 : Theme.disabledOpacity
        activeFocusOnTab: true

        Accessible.role: Accessible.Slider
        Accessible.name: rail.accessibleName
        Accessible.description: rail.accessibleDescription

        function dbAt(fraction) {
            return Math.max(rail.fromDb,
                            Math.min(rail.toDb, rail.fromDb + fraction * rail.span))
        }

        function setFromX(x) {
            const f = Math.max(0, Math.min(1, x / Math.max(1, rail.width)))
            rail.dragFraction = f
            rail.moved(rail.dbAt(f))
        }

        function setDb(db) {
            if (!rail.controlEnabled)
                return
            rail.moved(Math.max(rail.fromDb, Math.min(rail.toDb, db)))
            rail.committed()
        }

        Keys.onLeftPressed: rail.setDb(rail.volumeDb - 1)
        Keys.onRightPressed: rail.setDb(rail.volumeDb + 1)
        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Home)
                rail.setDb(rail.fromDb)
            else if (event.key === Qt.Key_End)
                rail.setDb(rail.toDb)
            else if (event.key === Qt.Key_PageUp)
                rail.setDb(rail.volumeDb + 6)
            else if (event.key === Qt.Key_PageDown)
                rail.setDb(rail.volumeDb - 6)
            else
                return
            event.accepted = true
        }

        MouseArea {
            id: volMouse
            // 24 px tall target around the 12 px rail, without moving the rail.
            anchors.fill: parent
            anchors.topMargin: -6
            anchors.bottomMargin: -6
            enabled: rail.controlEnabled
            hoverEnabled: true
            preventStealing: true
            cursorShape: Qt.PointingHandCursor

            onPressed: function (mouse) {
                rail.forceActiveFocus()
                rail.setFromX(mouse.x)
            }
            onPositionChanged: function (mouse) {
                if (pressed)
                    rail.setFromX(mouse.x)
            }
            onReleased: {
                rail.dragFraction = -1
                rail.committed()
            }
            onCanceled: rail.dragFraction = -1

            ToolTip.visible: volMouse.containsMouse && rail.tooltipText !== ""
            ToolTip.text: rail.tooltipText
            ToolTip.delay: 400
        }

        Rectangle {
            id: well
            anchors.verticalCenter: parent.verticalCenter
            width: parent.width
            height: 3
            radius: Theme.radius2
            color: Theme.mockWell
        }

        Rectangle {
            anchors.verticalCenter: parent.verticalCenter
            width: Math.round(parent.width * rail.shownFraction)
            height: 3
            radius: Theme.radius2
            color: rail.dimmed ? Theme.faint
                               : volMouse.pressed ? Theme.accent
                                                  : Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                            Theme.accent.b, 0.6)
        }

        Rectangle {
            visible: rail.unityFraction >= 0 && rail.unityFraction <= 1
            x: Math.round(parent.width * rail.unityFraction)
            anchors.verticalCenter: parent.verticalCenter
            width: 1
            height: 9
            color: Qt.rgba(1, 1, 1, 0.25)
        }

        Rectangle {
            x: Math.round(parent.width * rail.shownFraction) - 4
            anchors.verticalCenter: parent.verticalCenter
            width: 8
            height: 10
            radius: Theme.radius3
            border.width: Theme.borderWidth
            border.color: volMouse.containsMouse || volMouse.pressed ? Theme.accent
                                                                     : Theme.mockKnobEdge
            gradient: Gradient {
                GradientStop { position: 0.0; color: Theme.mockKnobA }
                GradientStop { position: 1.0; color: Theme.mockKnobB }
            }
        }

        Rectangle {
            visible: rail.activeFocus
            anchors.fill: parent
            anchors.topMargin: -2
            anchors.bottomMargin: -2
            radius: Theme.radius3
            color: "transparent"
            border.width: Theme.focusWidth
            border.color: Theme.focusRing
        }
    }

    // `.k` (:137-141): 22 x 22, radius 3, the key gradient, mono 9 px DemiBold.
    component Key: Rectangle {
        id: key

        property string glyph: "M"
        property bool lit: false
        // "mute" (amber) | "route" (cyan: monitor and solo)
        property string tone: "mute"
        property string accessibleName: ""
        property string accessibleDescription: ""
        property string tooltipText: ""

        signal triggered()

        // Layout children size from implicit hints (the row is a RowLayout).
        implicitWidth: 22
        implicitHeight: 22
        radius: Theme.radius3

        activeFocusOnTab: true
        Accessible.role: Accessible.Button
        Accessible.name: key.accessibleName
        Accessible.description: key.accessibleDescription
        Accessible.onPressAction: key.triggered()

        // The resting key: the mockup's vertical gradient over 1 px --line.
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

        // `.k.m.on` / `.k.mon.on`: the state fill over the same key.
        Rectangle {
            anchors.fill: parent
            radius: Theme.radius3
            visible: key.lit
            color: key.tone === "mute"
                   ? Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.18)
                   : Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.16)
            border.width: Theme.borderWidth
            border.color: key.tone === "mute"
                          ? Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.75)
                          : Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.7)
        }

        Text {
            anchors.centerIn: parent
            text: key.glyph
            color: !key.lit ? Theme.muted
                            : key.tone === "mute" ? Theme.mockHotInk : Theme.mockMonInk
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
            visible: key.activeFocus
        }

        MouseArea {
            id: keyMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: key.triggered()

            ToolTip.visible: keyMouse.containsMouse && key.tooltipText !== ""
            ToolTip.text: key.tooltipText
            ToolTip.delay: 400
        }

        Keys.onReturnPressed: key.triggered()
        Keys.onSpacePressed: key.triggered()
    }

    // ------------------------------------------------------------- menu
    FerrousMenu {
        id: channelMenu
        parent: root
        width: 190
        title: root.label

        FerrousMenuItem {
            text: "Mute channel"
            visible: !root.master
            checkable: true
            checked: root.muted
            onTriggered: root.muteToggled()
        }

        FerrousMenuItem {
            text: "Solo channel"
            visible: !root.master
            checkable: true
            checked: root.solo
            onTriggered: root.soloToggled(!root.solo)
        }

        // The row's single key cycles monitoring only while it is on; switching
        // monitoring on has to stay reachable.
        FerrousMenuItem {
            text: "Monitor: " + root.monitorLabel
            visible: !root.master
            onTriggered: root.monitorCycled()
        }

        FerrousMenuItem {
            text: "Solo silences every other channel; mute still wins"
            visible: !root.master
            enabled: false
        }

        FerrousMenu {
            title: "Mix tracks"
            visible: !root.master
            // FerrousMenuItem's floor is Theme.scaled(180); the plate adds its own
            // Theme.space2 inset on each side, so a 160 px menu clipped the rows
            // (and elided "Track N" at raised text sizes).
            width: Theme.scaled(180) + Theme.space2 * 2

            Repeater {
                model: 6

                FerrousMenuItem {
                    text: "Track " + (index + 1)
                    checkable: true
                    checked: (root.tracks & (1 << index)) !== 0
                    onTriggered: root.trackMaskEdited(root.tracks ^ (1 << index))
                }
            }
        }

        FerrousMenuRule { visible: !root.master }

        FerrousMenuItem {
            text: "Delay \u221210 ms"
            visible: !root.master
            enabled: root.delayMs > 0
            onTriggered: root.delayChanged(Math.max(0, root.delayMs - 10))
        }

        FerrousMenuItem {
            text: "Delay +10 ms"
            visible: !root.master
            enabled: root.delayMs < 5000
            onTriggered: root.delayChanged(Math.min(5000, root.delayMs + 10))
        }

        FerrousMenuItem {
            text: "Reset delay"
            visible: !root.master
            enabled: root.delayMs > 0
            onTriggered: root.delayChanged(0)
        }

        FerrousMenuRule { visible: !root.master }

        FerrousMenuItem {
            text: "Clear clip latch"
            enabled: root.clipped
            onTriggered: root.clipCleared()
        }
    }
}
