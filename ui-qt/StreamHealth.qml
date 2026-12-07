import QtQuick
import QtQuick.Layouts

// Status-bar stream health glance (docs/wip/ui-parity/STREAM-HEALTH.md).
//
// Four one-glance readings on the trailing side of the status bar: the loudness
// verdict, the active output's dropped-frame count, the live stream
// bitrate/state and the active encoder. The whole row is ONE Tab stop;
// activating it opens the Stats dock (the Mixer when a layout has no Stats),
// where the numbers behind each reading live. Every item also carries its own
// Accessible name and description plus a one-sentence tooltip, so a pointer user
// and a screen-reader user get the same four facts.
//
// Data comes only from bridges that already poll:
//   * loudness - MixerBridge's 4 Hz loudness reading (loudnessLive /
//     loudnessState / loudnessVerdictText / loudnessHint / loudnessTarget /
//     peaksClipping). The row itself asks the bridge to keep that one poll
//     running while it is visible (StatusBar -> setHealthRowVisible), so the
//     verdict is live with the Mixer dock closed. The loudness lane owns the
//     calculation and the freshness rule; the reads here are defensive, so a
//     bridge without them shows "—" with no state colour instead of breaking.
//   * dropped  - ControlsBridge's live output skip count (the same 4 Hz snapshot
//     the Session cards read), 0 while nothing runs.
//   * network  - ControlsBridge's 4 Hz outputs snapshot (state, reconnect, kbps).
//   * encoder  - the saved stream/record encoder, read once per engine status
//     change (engineBridge.settingsJson()); no timer and no per-frame parse.
//
// No timer of its own, no FFI call per frame, no GPU work: the row formats values
// the shell already has. Below `narrowAt` the last two items fold into the
// tooltip so the status bar never clips (see STREAM-HEALTH.md §3).
Item {
    id: health

    signal activated()

    // The four values fit in ~230 px at 100 %; below ~208 the row keeps the two
    // most urgent readings and the tooltip carries the rest.
    readonly property int narrowAt: Theme.scaled(208)
    readonly property bool compact: width < narrowAt

    // ------------------------------------------------------------------ loudness
    // The loudness lane (MixerBridge) owns the verdict: this row reads
    // loudnessState, loudnessVerdictText, loudnessHint, loudnessTarget and
    // peaksClipping, and never repeats the calculation. The reads stay
    // defensive, so a build whose DLL predates the lane leaves the row on
    // "Loudness —" with no state colour instead of a broken binding.
    function laneValue(name) {
        try {
            const value = mixerBridge[name]
            return value !== undefined ? value : undefined
        } catch (e) {
            return undefined
        }
    }

    function laneText(name) {
        const value = health.laneValue(name)
        if (typeof value === "string")
            return value
        return typeof value === "number" ? String(value) : ""
    }

    // The bridge's freshness gate: true only while its ONE loudness poll is running and the
    // engine's own reading timestamp is younger than the bridge's stale bound (5 s). The poll
    // keeps running for this row while the Mixer dock is closed; when both are hidden, or the
    // engine stops, the bridge withdraws the verdict (loudnessVerdictText reads "no reading
    // yet") instead of freezing the last one. No timer here: the bridge re-emits on every poll
    // and on the poll's start/stop transition, so this binding follows its reading timestamp.
    readonly property bool loudnessLive: {
        if (!mixerBridge.loudnessAvailable)
            return false
        const live = health.laneValue("loudnessLive")
        if (typeof live === "boolean")
            return live
        // A bridge without the property can still report the same bound directly.
        return health.laneValue("loudnessStale") !== true
    }

    readonly property bool loudnessClipping: {
        if (!health.loudnessLive)
            return false
        return health.laneValue("peaksClipping") === true
    }

    readonly property string loudnessState: {
        if (!health.loudnessLive)
            return "unknown"
        const value = health.laneValue("loudnessState")
        return typeof value === "string" ? value.toLowerCase() : "unknown"
    }

    // `loudnessLive` notifies through the bridge's loudnessChanged, and the bridge's verdict
    // itself reads "Loudness: no reading yet" when the poll is not live, so the row follows every
    // 4 Hz reading and withdraws a stopped one.
    readonly property string loudnessVerdict: {
        if (!mixerBridge.loudnessAvailable)
            return "—"
        const value = health.laneValue("loudnessVerdictText")
        return (typeof value === "string" && value !== "") ? value : "—"
    }

    // The bridge's verdict opens with its own subject ("Loudness: 12 too
    // quiet"). The row's dot already marks the item and the Accessible name
    // says "Loudness", so the duplicate prefix is dropped for display.
    function verdictValue(text) {
        const prefix = qsTr("Loudness:")
        return text.indexOf(prefix) === 0 ? text.slice(prefix.length).trim() : text
    }

    // The visible value is the short form; the tooltip and the Accessible name
    // keep the full verdict.
    function shorten(text, maxChars) {
        if (text.length <= maxChars)
            return text
        let cut = text.lastIndexOf(" ", maxChars)
        if (cut < Math.floor(maxChars / 2))
            cut = maxChars
        return text.slice(0, cut) + "…"
    }

    readonly property string loudnessValueText: health.verdictValue(health.loudnessVerdict)
    readonly property string loudnessText: health.shorten(health.loudnessValueText, 18)

    // The mixer's verdict vocabulary is onTarget / quiet / loud / unknown; the
    // row keeps it (plus "clip" for peaks), so the dock and the bar cannot
    // disagree about what a state looks like. The verdict text always carries
    // the meaning; the colour and the dot only make it glanceable (never colour
    // alone).
    readonly property string loudnessTone: {
        if (health.loudnessClipping)
            return "clip"
        const state = health.loudnessState
        if (state === "ontarget")
            return "onTarget"
        if (state === "quiet" || state === "loud")
            return state
        // A bridge without the state string: judge only from the verdict words,
        // and stay "unknown" rather than inventing a colour.
        const verdict = health.loudnessValueText.toLowerCase()
        if (verdict.indexOf("too quiet") >= 0)
            return "quiet"
        if (verdict.indexOf("too loud") >= 0)
            return "loud"
        if (verdict.indexOf("on target") >= 0)
            return "onTarget"
        return "unknown"
    }

    readonly property color loudnessInk: health.loudnessTone === "clip" ? Theme.mockLive
                                       : health.loudnessTone === "loud" ? Theme.mockWarn
                                       : health.loudnessTone === "quiet" ? Theme.accent2
                                       : health.loudnessTone === "onTarget" ? Theme.mockGood
                                       : Theme.muted

    readonly property string loudnessTargetText: health.laneText("loudnessTarget")

    function fallbackHint() {
        return qsTr("Aim for the green band%1.")
            .arg(health.loudnessTargetText !== ""
                 ? qsTr(": the target is %1 LUFS").arg(health.loudnessTargetText) : "")
    }

    readonly property string loudnessHintText: {
        if (!mixerBridge.loudnessAvailable)
            return health.fallbackHint()
        const hint = health.laneText("loudnessHint")
        return hint !== "" ? hint : health.fallbackHint()
    }

    readonly property string loudnessItemName: qsTr("Loudness, %1").arg(health.loudnessValueText)
    readonly property string loudnessItemDescription: health.loudnessHintText

    // ------------------------------------------------------------------- dropped
    // The live output's own skip counter (ControlsBridge polls the outputs JSON at
    // 4 Hz whether or not a dock is open), not the engine-wide encoder-drops
    // counter the app bar chip shows: "dropped" here answers "is the stream
    // keeping up", and it reads 0 while nothing runs.
    function outputSkippedFrames() {
        if (controlsBridge.stream.state === "running")
            return controlsBridge.stream.framesSkipped
        if (controlsBridge.record.state === "running")
            return controlsBridge.record.framesSkipped
        if (controlsBridge.replay.state === "running")
            return controlsBridge.replay.framesSkipped
        if (controlsBridge.vcam.state === "running")
            return controlsBridge.vcam.framesSkipped
        return 0
    }

    readonly property real droppedValue: health.outputSkippedFrames()
    readonly property string droppedCountText: String(Math.round(health.droppedValue))
    readonly property string droppedText: health.droppedCountText + " dropped"

    // ------------------------------------------------------------------- network
    readonly property string networkText: {
        const stream = controlsBridge.stream
        if (stream.reconnecting)
            return qsTr("reconnecting")
        if (stream.pending)
            return stream.state === "running" ? qsTr("stopping…") : qsTr("starting…")
        if (stream.state === "running")
            return Math.round(stream.bitrateKbps) + " kbps"
        if (stream.state === "failed")
            return qsTr("failed")
        return qsTr("idle")
    }

    function networkDescription() {
        const stream = controlsBridge.stream
        if (stream.reconnecting)
            return qsTr("The stream lost its connection and is trying to reconnect.")
        if (stream.state === "failed")
            return qsTr("The stream failed to start; the Session dock shows the error.")
        if (stream.pending)
            return qsTr("A stream start or stop is in flight.")
        if (stream.state === "running")
            return qsTr("Live stream bitrate, measured by the output.")
        return qsTr("Nothing is streaming; start a stream to see the live bitrate.")
    }

    readonly property color networkInk: {
        const stream = controlsBridge.stream
        if (stream.state === "failed")
            return Theme.warn
        if (stream.reconnecting)
            return Theme.mockWarn
        return stream.state === "running" ? Theme.accent2 : Theme.faint
    }

    // ------------------------------------------------------------------- encoder
    // The saved encoder is read when the engine first reports ready and after
    // each applied settings document (see maybeReadEncoder). The ABI's outputs
    // snapshot does not carry an encoder name and the FFI has no per-output
    // encoder getter, so settings is the only honest source; "no output" covers
    // "nothing is running" without inventing one.
    property string streamEncoderId: ""
    property string recordEncoderId: ""

    readonly property bool streamOutputActive: controlsBridge.stream.state === "running"
                                               || controlsBridge.stream.pending
    readonly property bool recordOutputActive: controlsBridge.record.state === "running"
                                               || controlsBridge.record.pending
    readonly property bool outputActive: health.streamOutputActive || health.recordOutputActive

    readonly property string activeEncoderId: health.streamOutputActive ? health.streamEncoderId
                                             : health.recordOutputActive ? health.recordEncoderId
                                             : ""

    function encoderName(id) {
        const enc = String(id === undefined || id === null ? "" : id).toLowerCase()
        if (enc === "")
            return ""
        if (enc.indexOf("nvenc") >= 0)
            return "NVENC"
        if (enc.indexOf("x264") >= 0)
            return "x264"
        if (enc.indexOf("x265") >= 0)
            return "x265"
        if (enc.indexOf("qsv") >= 0)
            return "QSV"
        if (enc.indexOf("amf") >= 0)
            return "AMF"
        if (enc.indexOf("videotoolbox") >= 0)
            return "VideoToolbox"
        if (enc.indexOf("vaapi") >= 0)
            return "VAAPI"
        return String(id)
    }

    function encoderDescription() {
        if (health.streamOutputActive) {
            return health.activeEncoderId !== ""
                    ? qsTr("The live stream's encoder (%1).").arg(health.activeEncoderId)
                    : qsTr("The live stream's encoder.")
        }
        if (health.recordOutputActive) {
            return health.activeEncoderId !== ""
                    ? qsTr("The recording's encoder (%1).").arg(health.activeEncoderId)
                    : qsTr("The recording's encoder.")
        }
        return qsTr("No output is running.")
    }

    readonly property string encoderText: health.outputActive
                                          ? (health.encoderName(health.activeEncoderId) !== ""
                                             ? health.encoderName(health.activeEncoderId)
                                             : qsTr("encoder"))
                                          : qsTr("no output")

    function readEncoderSetting() {
        if (!engineBridge.ready)
            return
        let text = ""
        try {
            text = engineBridge.settingsJson()
        } catch (e) {
            return
        }
        if (text === "")
            return
        let document = null
        try {
            document = JSON.parse(text)
        } catch (e) {
            return
        }
        const stream = document !== null && document.stream !== undefined
                       ? document.stream.encoder : undefined
        health.streamEncoderId = stream !== undefined && stream !== null
                && typeof stream.encoder === "string" ? stream.encoder : ""
        // `same_as_stream` makes the engine use stream.encoder for recordings;
        // mirror that here so the row cannot name the wrong box.
        const record = document !== null && document.record !== undefined
                       ? document.record : undefined
        const sameAsStream = record === undefined || record === null
                             || record.same_as_stream !== false
        const recordEncoder = record !== undefined && record !== null
                              && record.encoder !== undefined && record.encoder !== null
                              && typeof record.encoder.encoder === "string"
                              ? record.encoder.encoder : ""
        health.recordEncoderId = sameAsStream ? health.streamEncoderId : recordEncoder
    }

    // One settings read when the engine first becomes ready and one per applied
    // settings document; a statusChanged for a scene/source mutation must not
    // re-read (or risk a "busy" warning) for a value that did not change.
    property bool encoderReadDone: false
    property bool lastEngineReady: false

    function maybeReadEncoder(force) {
        const ready = engineBridge.ready
        const becameReady = ready && !health.lastEngineReady
        health.lastEngineReady = ready
        if (!ready)
            return
        if (!force && !becameReady && health.encoderReadDone)
            return
        health.readEncoderSetting()
        // A busy engine returns an empty document: leave the read pending so the
        // next status change retries instead of showing a bare "encoder" forever.
        health.encoderReadDone = health.streamEncoderId !== "" || health.recordEncoderId !== ""
    }

    Connections {
        target: engineBridge
        function onStatusChanged() {
            health.maybeReadEncoder(false)
        }
        function onEventLogged(kind, message, error) {
            if (kind === "settings_applied")
                health.maybeReadEncoder(true)
        }
    }

    // -------------------------------------------------------------------- a11y
    readonly property string summaryText: qsTr("Stream health: %1, %2, %3, %4")
                                          .arg(health.loudnessItemName)
                                          .arg(health.droppedText)
                                          .arg(health.networkText)
                                          .arg(health.encoderText)

    // One array for the verify harness and the tooltip: id, visible label, the
    // value shown, the full spoken name/description and whether it is on screen
    // at the current width.
    function healthItems() {
        const items = []
        items.push({ id: "loudness", label: qsTr("Loudness"), value: health.loudnessText,
                     name: health.loudnessItemName,
                     description: health.loudnessItemDescription, shown: true })
        items.push({ id: "dropped", label: qsTr("Dropped"), value: health.droppedText,
                     name: qsTr("Dropped, %1").arg(health.droppedText),
                     description: qsTr("Frames the active output could not keep up with since it started."),
                     shown: true })
        items.push({ id: "network", label: qsTr("Network"), value: health.networkText,
                     name: qsTr("Network, %1").arg(health.networkText),
                     description: health.networkDescription(), shown: !health.compact })
        items.push({ id: "encoder", label: qsTr("Encoder"), value: health.encoderText,
                     name: qsTr("Encoder, %1").arg(health.encoderText),
                     description: health.encoderDescription(),
                     shown: !health.compact })
        return items
    }

    readonly property string tooltipText: [
        qsTr("Loudness (%1): %2").arg(health.loudnessValueText).arg(health.loudnessHintText),
        qsTr("Dropped frames: %1 since the active output started (frames its encoder could not keep "
              + "up with).").arg(health.droppedCountText),
        qsTr("Network: %1. %2").arg(health.networkText).arg(health.networkDescription()),
        qsTr("Encoder: %1. %2").arg(health.encoderText).arg(health.encoderDescription())
    ].join("\n")

    // --------------------------------------------------------------- activation
    // One action for the whole row. The StatusBar forwards `activated` to the
    // shell (Main.qml opens the Stats dock, or the Mixer when a layout has no
    // Stats), so the row itself owns no dock logic and stays a readout.
    function activate() {
        health.activated()
    }

    // A fixed preferred width: if implicitWidth followed `compact`, collapsing
    // the last two items would shrink the row's own preferred width and it could
    // never grow back when the window widened again.
    implicitWidth: Theme.scaled(232)
    implicitHeight: Theme.scaled(20)

    activeFocusOnTab: true
    Accessible.role: Accessible.Button
    Accessible.name: health.summaryText
    Accessible.description: qsTr("Opens the Stats dock.")
    Accessible.onPressAction: health.activate()

    Keys.onReturnPressed: health.activate()
    Keys.onEnterPressed: health.activate()
    Keys.onSpacePressed: health.activate()

    TapHandler {
        onTapped: health.activate()
    }

    // A focus stop needs a visible ring; without it the row focused silently.
    Rectangle {
        anchors.fill: parent
        anchors.margins: -Theme.focusWidth
        radius: Theme.radius3 + Theme.focusWidth
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: Theme.focusRing
        visible: health.activeFocus
        z: 2
    }

    RowLayout {
        id: content
        anchors.fill: parent
        spacing: Theme.space3

        // Loudness: dot + verdict. The dot repeats the verdict's state, it does
        // not carry it: the words say what is wrong.
        RowLayout {
            spacing: Theme.space1
            Layout.maximumWidth: Theme.scaled(112)

            Accessible.role: Accessible.StaticText
            Accessible.name: health.loudnessItemName
            Accessible.description: health.loudnessItemDescription

            Rectangle {
                implicitWidth: Theme.scaled(6)
                implicitHeight: Theme.scaled(6)
                radius: Theme.pill(height)
                color: health.loudnessInk
                Accessible.ignored: true
            }

            Text {
                text: health.loudnessText
                color: health.loudnessInk
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
                font.weight: Font.DemiBold
                elide: Text.ElideRight
                Layout.maximumWidth: Theme.scaled(100)
                Accessible.ignored: true
            }
        }

        Text {
            text: health.droppedText
            color: health.droppedValue > 0 ? Theme.warn : Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            elide: Text.ElideRight
            Layout.maximumWidth: Theme.scaled(64)

            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Dropped, %1").arg(health.droppedText)
            Accessible.description: qsTr("Frames the active output could not keep up with since it started.")
        }

        Text {
            visible: !health.compact
            text: health.networkText
            color: health.networkInk
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            elide: Text.ElideRight
            Layout.maximumWidth: Theme.scaled(72)

            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Network, %1").arg(health.networkText)
            Accessible.description: health.networkDescription()
        }

        Text {
            visible: !health.compact
            text: health.encoderText
            color: health.outputActive ? Theme.muted : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            elide: Text.ElideRight
            Layout.maximumWidth: Theme.scaled(64)

            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Encoder, %1").arg(health.encoderText)
            Accessible.description: health.encoderDescription()
        }
    }

    HoverHandler {
        id: rowHover
    }

    FerrousToolTip {
        text: health.tooltipText
        shown: rowHover.hovered
    }

    Component.onCompleted: health.maybeReadEncoder(false)
}
