import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Controls dock — the four engine outputs (record, stream, replay, virtual
// camera) on the FFI output ABI.
//
// Design: docs/mockups/ui-controls-settings.html §1 (idle + live) and
// docs/mockups/ui-switches.html "A · tally key" (the decision record). An
// output is *armed* with a 34 × 30 tally key that fills with its own colour:
// red = record, accent = replay buffer, accent2 = virtual camera. The stream is
// the dock's one primary action ("Go live" → "End stream", red while live); a
// second key for it would give one output two controls, which is exactly what
// the switch/one-primary decision removed.
//
// Contract (see crates/ferrous-ffi/README.md "Outputs"):
//   * a start returns FERROUS_OK when it is *queued*, not when the output is
//     open, so every key shows its pending label (STARTING/STOPPING) until an
//     output event or the 4 Hz snapshot confirms the transition;
//   * a stop issued while a start is still running is queued by the FFI, so the
//     stop key stays available while an output is pending;
//   * the stream session document is never echoed back. Custom credentials use
//     a masked key field and the C++ bridge builds/wipes the JSON; the preset
//     picker sends `{}` (saved settings). Keys are never logged.
//
// A disabled key always says why: the row repeats the blocking fact (FFmpeg
// missing, output ABI absent) and the tooltip carries the engine's own text.
Rectangle {
    id: root

    // ---------------------------------------------------------------- surface
    // Public surface, unchanged: Main.qml and the --verify cases read/write
    // sessionExpanded and sessionPreset and bind dockActive. The KDDW title bar
    // is this dock's single 30 px header (mockup `.dockh`); Float/Close are its
    // own keys, and the rail's output tally ("Ready", "1 output live") is
    // dropped, so there is no second row.
    property bool sessionExpanded: false
    // 0 = saved settings, 1 = custom server + key.
    property int sessionPreset: 0

    // ---- vertical output tally (ported from the wave-3 preview batch) -------------------------
    property var verticalDestination: null
    property bool verticalCanvasOn: false
    property bool verticalSettingsPending: true
    property string verticalSetupReason: qsTr("Waiting for the engine settings.")
    property bool lastEngineReady: false

    readonly property bool verticalStarting: controlsBridge.stream
                                             && controlsBridge.stream.stateLabel === "STARTING"
    readonly property bool verticalStopping: controlsBridge.stream
                                             && controlsBridge.stream.stateLabel === "STOPPING"
    readonly property string verticalStreamError: controlsBridge.stream
                                                   ? controlsBridge.stream.error : ""
    readonly property string verticalStartError: controlsBridge.lastError
                                                  .indexOf("stream_start:") === 0
                                                  ? controlsBridge.lastError : ""
    readonly property bool verticalFailed: verticalStreamError.toLowerCase()
                                           .indexOf("vertical") !== -1
                                           || (controlsBridge.stream
                                               && controlsBridge.stream.state === "failed")
    readonly property bool verticalLive: verticalDestination !== null
                                         && verticalSetupReason === ""
                                         && controlsBridge.stream
                                         && controlsBridge.stream.state === "running"
                                         && !verticalFailed
    readonly property bool verticalInvalid: verticalSetupReason !== ""
                                            || verticalFailed
                                            || verticalStartError !== ""

    readonly property string verticalState: !controlsBridge.available ? "UNAVAILABLE"
                                           : verticalSetupReason !== "" ? "SETUP NEEDED"
                                           : verticalFailed ? "FAILED"
                                           : verticalStartError !== "" ? "START FAILED"
                                           : verticalStarting ? "STARTING"
                                           : verticalStopping ? "STOPPING"
                                           : verticalLive ? "LIVE"
                                           : "OFF"

    readonly property color verticalStateColor: verticalLive ? Theme.accent2
                                                : verticalInvalid ? Theme.warn
                                                : verticalStarting || verticalStopping ? Theme.warn
                                                : Theme.faint

    readonly property string verticalDetailText: !controlsBridge.available
                                                 ? qsTr("The loaded ferrous_ffi.dll has no output entry points.")
                                                 : verticalSetupReason !== ""
                                                   ? verticalSetupReason
                                                   : verticalStartError !== ""
                                                     ? verticalStartError
                                                     : verticalFailed
                                                       ? (verticalStreamError !== ""
                                                          ? verticalStreamError
                                                          : qsTr("The vertical start failed."))
                                                       : verticalStarting
                                                         ? qsTr("Starting the vertical destination…")
                                                         : verticalStopping
                                                           ? qsTr("Stopping the stream session…")
                                                           : verticalLive
                                                             ? qsTr("Vertical destination live — %1")
                                                               .arg(controlsBridge.stream.summary === "idle"
                                                                    ? controlsBridge.stream.elapsedText
                                                                    : controlsBridge.stream.summary)
                                                             : qsTr("Vertical destination ready — starts the 9:16 stream and any other enabled destination.")

    readonly property string verticalBlockedReason: !controlsBridge.available
                                                  ? qsTr("Output FFI unavailable.")
                                                  : verticalSetupReason !== ""
                                                    ? verticalSetupReason
                                                    : verticalStopping
                                                      ? qsTr("The engine is stopping this output.")
                                                      : ""

    readonly property bool verticalKeyEnabled: controlsBridge.available
                                              && verticalSetupReason === ""
                                              && !verticalStopping
                                              && (verticalLive || verticalStarting
                                                  || !controlsBridge.stream.pending)

    function refreshVerticalDestination() {
        const text = engineBridge.settingsJson()
        if (text.length === 0) {
            root.verticalDestination = null
            root.verticalCanvasOn = false
            root.verticalSettingsPending = true
            root.verticalSetupReason = qsTr("Waiting for the engine settings.")
            return
        }
        let document = null
        try {
            document = JSON.parse(text)
        } catch (error) {
            document = null
        }
        if (!document || typeof document !== "object") {
            root.verticalDestination = null
            root.verticalCanvasOn = false
            root.verticalSettingsPending = true
            root.verticalSetupReason = qsTr("The engine settings could not be read.")
            return
        }
        root.verticalSettingsPending = false
        const canvas = document.video ? document.video.vertical : null
        root.verticalCanvasOn = Array.isArray(canvas) && canvas.length >= 2
                                && Number(canvas[0]) > 0 && Number(canvas[1]) > 0
        const list = Array.isArray(document.destinations) ? document.destinations : []
        let destination = null
        for (let i = 0; i < list.length; ++i) {
            const candidate = list[i]
            if (candidate && candidate.name === "Vertical") {
                destination = candidate
                break
            }
        }
        if (destination === null) {
            root.verticalDestination = null
            root.verticalSetupReason = qsTr("No \"Vertical\" destination. Add one in Settings > Multistream and set its canvas to Vertical.")
            return
        }
        root.verticalDestination = {
            name: "Vertical",
            enabled: destination.enabled !== false,
            canvas: destination.canvas === "Vertical",
            askEachTime: destination.ask_each_time === true
        }
        if (destination.enabled === false) {
            root.verticalSetupReason = qsTr("The \"Vertical\" destination is disabled in Settings > Multistream.")
        } else if (destination.canvas !== "Vertical") {
            root.verticalSetupReason = qsTr("The \"Vertical\" destination uses the main canvas. Set its canvas to Vertical.")
        } else if (!root.verticalCanvasOn) {
            root.verticalSetupReason = qsTr("Turn on the vertical canvas in Settings > Video.")
        } else if (destination.ask_each_time === true) {
            root.verticalSetupReason = qsTr("The \"Vertical\" destination asks for its key each time; this dock has no per-destination key field.")
        } else if (typeof destination.server !== "string" || destination.server.trim() === "") {
            root.verticalSetupReason = qsTr("The \"Vertical\" destination has no server URL.")
        } else {
            root.verticalSetupReason = ""
        }
    }

    function toggleVertical() {
        refreshVerticalDestination()
        if (!controlsBridge.available || verticalStopping)
            return
        if (verticalLive || verticalStarting || controlsBridge.stream.state === "running") {
            controlsBridge.stopStream()
            return
        }
        if (verticalSetupReason !== "")
            return
        controlsBridge.startStream("{\"main\":[\"\",\"\"]}")
    }

    Component.onCompleted: refreshVerticalDestination()

    Connections {
        target: engineBridge
        function onStatusChanged() {
            if (engineBridge.ready !== root.lastEngineReady
                || root.verticalSettingsPending) {
                root.lastEngineReady = engineBridge.ready
                root.refreshVerticalDestination()
            }
        }
        function onEventLogged(kind) {
            if (kind === "settings_applied")
                root.refreshVerticalDestination()
        }
    }

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)

    // Custom-destination state, mirrored out of the session fields. The root
    // must not bind to a field's `text` directly: a root binding is evaluated
    // before the fields exist, so the binding would break at load. The server
    // URL is not secret; the stream key is only remembered as "typed", never
    // copied out of the masked field.
    property string customServer: ""
    property bool customKeySet: false

    // ---------------------------------------------------------------- derived
    readonly property string unavailableText: qsTr("The loaded ferrous_ffi.dll has no output entry points. "
                                                   + "Build it with: cargo build --release -p ferrous-ffi")
    // One-line form for a row's sub-line; the tooltip keeps the full sentence.
    readonly property string unavailableShort: qsTr("cannot start — the output ABI is missing")
    // The cached pre-flight verdict: an output start is refused before it
    // reaches the engine while this is true. A WARN never blocks.
    readonly property bool mediaBlocked: controlsBridge.mediaChecked
                                         && !controlsBridge.mediaReady
    readonly property bool streamLive: controlsBridge.stream.state === "running"
    readonly property bool streamFailed: controlsBridge.stream.state === "failed"
    readonly property bool streamWorking: controlsBridge.stream.pending
                                          || controlsBridge.stream.state === "starting"
                                          || controlsBridge.stream.state === "stopping"
    // OUTPUT-LIFECYCLE.md §2: the stream's muxed counter (empty until FFmpeg's first size= line)
    // and the terminal report, which decides whether the stop line is a warning.
    readonly property string streamWritten: root.writtenText(controlsBridge.stream)
    readonly property bool streamStopError: controlsBridge.stream.hasLastStop
                                            && String(controlsBridge.stream.lastStop.status)
                                               === "stopped-with-error"
    readonly property int runningCount: (controlsBridge.record.state === "running" ? 1 : 0)
                                        + (controlsBridge.stream.state === "running" ? 1 : 0)
                                        + (controlsBridge.replay.state === "running" ? 1 : 0)
                                        + (controlsBridge.vcam.state === "running" ? 1 : 0)
    readonly property int failedCount: (controlsBridge.record.state === "failed" ? 1 : 0)
                                       + (controlsBridge.stream.state === "failed" ? 1 : 0)
                                       + (controlsBridge.replay.state === "failed" ? 1 : 0)
                                       + (controlsBridge.vcam.state === "failed" ? 1 : 0)
    // Both custom fields must hold something before a custom start is offered.
    readonly property bool customReady: root.customServer.trim() !== ""
                                        && root.customKeySet
    readonly property bool canStartOutputs: controlsBridge.available && !root.mediaBlocked
    readonly property bool canStartStream: root.canStartOutputs
                                           && (root.sessionPreset === 0 || root.customReady)
    // Why the primary action is unavailable, in the engine's own words.
    readonly property string streamBlockReason: !controlsBridge.available ? root.unavailableText
                                               : root.mediaBlocked ? controlsBridge.mediaProblem
                                               : (root.sessionPreset === 1 && !root.customReady)
                                                 ? qsTr("Enter the server URL and stream key, "
                                                        + "or use the saved settings.")
                                                 : ""
    readonly property color streamTone: root.streamLive || root.streamFailed ? Theme.rec
                                        : root.streamWorking ? Theme.warn
                                        : Theme.accent

    // An output's colour is its identity, not a status word.
    readonly property color recordTone: Theme.rec
    readonly property color replayTone: Theme.accent
    readonly property color vcamTone: Theme.accent2

    // Tints are the only literal numbers here: the mockup's fills, flattened
    // onto the panel at the documented alphas (fill 0.08, border 0.40).
    function tint(c, alpha) {
        return Qt.rgba(c.r, c.g, c.b, alpha)
    }

    function humanBytes(value) {
        if (value === undefined || value === null || value < 0)
            return ""
        const gb = value / 1073741824
        if (gb >= 1)
            return gb.toFixed(1) + " GB"
        return (value / 1048576).toFixed(1) + " MB"
    }

    // OUTPUT-LIFECYCLE.md §2: the muxed counter (`bytes_output`) is the number the shell shows as
    // "written". It is 0 until FFmpeg's first `size=` line, so nothing is claimed before it exists
    // — and `bytes` (the historical piped/file counter) is not printed next to it, so one output
    // never shows two sizes.
    function writtenText(slot) {
        return slot && slot.bytesOutput > 0 ? root.humanBytes(slot.bytesOutput) : ""
    }

    // The engine's own stop bound from the outputs document (17 s in a release build), never a
    // shell constant. It is the tooltip's last line wherever a stop can be pending or reported.
    function stopBoundLine() {
        return qsTr("A stop finalises for up to %1 s.").arg(controlsBridge.stopBoundSecs.toFixed(0))
    }

    function rateText(kbps) {
        if (!(kbps > 0))
            return ""
        return kbps >= 1000 ? (kbps / 1000).toFixed(2) + " Mb/s"
                            : Math.round(kbps) + " kb/s"
    }

    // "record_start: The FFmpeg path in Settings (…) does not exist…" becomes
    // one honest sentence. The raw bridge line stays in lastError (status bar
    // and diagnostics log) rather than being printed in the dock.
    function startProblemText() {
        const line = controlsBridge.lastError
        if (line === "")
            return ""
        const marker = "_start: "
        const at = line.indexOf(marker)
        if (at <= 0)
            return line
        return qsTr("Could not start %1 - %2").arg(line.substring(0, at))
                                           .arg(line.substring(at + marker.length))
    }

    // What "To" points at. The session key is never part of this; a running
    // stream reports the real ingest target from the engine.
    function destinationText() {
        if (!controlsBridge.available)
            return qsTr("no outputs available")
        const target = controlsBridge.stream.target
        if (target !== "")
            return target
        if (root.sessionPreset === 1)
            return root.customServer.trim() !== ""
                   ? root.customServer.trim()
                   : qsTr("custom server, not set")
        return qsTr("saved stream settings")
    }

    // The bridge titles are transport labels ("RECORD", "VIRTUAL CAMERA"). The
    // dock reads them as the mockup does: sentence case, one name per output.
    function outputName(slot) {
        if (!slot)
            return ""
        if (slot.id === "record")
            return qsTr("Record")
        if (slot.id === "replay")
            return qsTr("Replay buffer")
        if (slot.id === "vcam")
            return qsTr("Virtual camera")
        if (slot.id === "stream")
            return qsTr("Stream")
        return slot.title
    }

    function toggleStream() {
        if (controlsBridge.stream.state === "running") {
            controlsBridge.stopStream()
            return
        }
        if (root.sessionPreset === 0) {
            controlsBridge.startStream("{}")
        } else {
            controlsBridge.startStreamWithCredentials(serverField.text, keyField.text)
        }
    }

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    // Keeping the combo and the public int in sync in both directions: the
    // verify case writes sessionPreset from outside, a click writes it here.
    onSessionPresetChanged: sessionCombo.currentIndex = root.sessionPreset

    // ------------------------------------------------------------------ parts

    // A tally key: 34 × 30, fills with the output's colour when armed. The kit
    // also defines a 26 × 24 compact key for the mixer; this dock only uses the
    // full size. Height is the 30 px dock-row token, width adds one 4 px step.
    component TallyKey: AbstractButton {
        id: key

        property color tone: Theme.accent
        property bool armed: false
        // A start/stop is queued but not confirmed: ring, do not fill.
        property bool busy: false
        // Invalid state (a setup problem, a failed destination): amber, never red.
        property bool invalid: false
        // A sheet icon name (ui-qt/icons, via Icon.qml); when set it replaces
        // `glyph`. Only the vertical key's text mark ("9:16") still uses glyph.
        property string iconName: ""
        property string glyph: ""
        property string glyphFont: Theme.iconFont
        property int glyphPixelSize: Theme.iconMd
        property string outputTitle: ""
        property string startText: qsTr("Start")
        property string stopText: qsTr("Stop")
        // Why the key is not pressable. Never a silent grey-out.
        property string blockedReason: ""

        implicitWidth: Theme.rowDock + Theme.space2
        implicitHeight: Theme.rowDock

        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        opacity: enabled ? 1.0 : Theme.disabledOpacity

        Accessible.role: Accessible.Button
        Accessible.checkable: true
        Accessible.name: key.outputTitle
        Accessible.checked: key.armed
        Accessible.description: key.blockedReason !== "" ? key.blockedReason
                                 : key.busy && !key.armed ? qsTr("Press to cancel the start")
                                 : (key.armed ? key.stopText : key.startText)
        Accessible.onPressAction: key.clicked()

        FerrousToolTip {
            text: key.blockedReason !== "" ? key.blockedReason
                          : key.busy && !key.armed ? qsTr("Cancel the start")
                          : key.stopText
            shown: key.hovered
                             && (key.blockedReason !== "" || key.armed || key.busy)
        }

        contentItem: Item {
            Text {
                anchors.centerIn: parent
                anchors.verticalCenterOffset: key.down ? 1 : 0
                visible: key.iconName === ""
                text: key.glyph
                font.family: key.glyphFont
                font.pixelSize: key.glyphPixelSize
                color: key.armed ? Theme.inkOn(key.tone)
                     : key.invalid && !key.armed ? Theme.warn
                     : key.busy ? key.tone
                     : !key.enabled ? Theme.faint
                     : key.hovered ? Theme.text
                     : Theme.muted
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
            }

            // The tally mark is a sheet icon on every output key: same ink
            // ladder as the text above, so the two can never disagree.
            Icon {
                anchors.centerIn: parent
                anchors.verticalCenterOffset: key.down ? 1 : 0
                visible: key.iconName !== ""
                name: key.iconName
                size: Theme.iconMd
                color: key.armed ? Theme.inkOn(key.tone)
                     : key.invalid && !key.armed ? Theme.warn
                     : key.busy ? key.tone
                     : !key.enabled ? Theme.faint
                     : key.hovered ? Theme.text
                     : Theme.muted
                tinted: true
            }
        }

        background: Rectangle {
            radius: Theme.radiusSm
            color: key.armed ? key.tone
                 : key.down ? Theme.pressed
                 : key.hovered && key.enabled ? Theme.hover
                 : Theme.surface
            border.width: key.visualFocus ? Theme.focusWidth
                        : key.busy ? Theme.focusWidth
                        : Theme.borderWidth
            border.color: key.visualFocus ? Theme.accent
                        : key.armed ? "transparent"
                        : key.busy ? key.tone
                        : key.hovered && key.enabled ? Theme.hoverBorder
                        : Theme.border
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
            Behavior on border.color { ColorAnimation { duration: Theme.animMs } }

            // The key's 2 px foot: dark on a lit key, the hairline on a dark one.
            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                anchors.leftMargin: Theme.space2 + Theme.space1
                anchors.rightMargin: Theme.space2 + Theme.space1
                anchors.bottomMargin: Theme.space2
                height: 2
                radius: height / 2
                color: key.armed ? Qt.rgba(0, 0, 0, 0.35) : Theme.lineSoft
            }
        }
    }

    // One output row: identity and state on the left, the tally key on the
    // right. When running the sub-line is the timer plus the bridge's own
    // metrics; when stopped it is the arming state (and why it cannot arm).
    component OutputRow: Rectangle {
        id: row

        property QtObject slot: null
        // Sentence-case output name ("Record", "Replay buffer", …).
        property string name: ""
        property color tone: Theme.accent
        // The row's and the key's mark: a sheet icon name (ui-qt/icons).
        property string iconName: ""
        // Arming state when stopped: "recording off", "buffer off", …
        property string offText: ""
        // Set when the key is disabled; repeated in the sub-line, not hidden.
        property string blockedReason: ""
        // The engine's full reason for the key's tooltip.
        property string blockedDetail: ""
        // May this output be started right now (bridge, media gate)?
        property bool canArm: true
        // Replay only: Save appears beside the key while the buffer is armed.
        property bool showSave: false

        signal startRequested()
        signal stopRequested()
        signal saveRequested()

        readonly property string state: row.slot ? row.slot.state : "stopped"
        readonly property bool running: row.state === "running"
        // stateLabel() is STARTING for a pending start *and* for the starting
        // state, so a queued start can be cancelled and a start that the
        // snapshot reports late is treated the same way.
        readonly property bool starting: row.slot !== null
                                         && row.slot.stateLabel === "STARTING"
        readonly property bool stopping: row.slot !== null
                                         && row.slot.stateLabel === "STOPPING"
        readonly property bool failed: row.state === "failed"
        // The sub-line warns only while the output is *not* working: a media
        // problem found mid-recording must not turn the live timer amber.
        readonly property bool warningLine: row.failed || row.stopError
                                            || (!row.running && !row.starting && !row.stopping
                                                && row.blockedReason !== "")
        // A running output can always be stopped; a starting one can be
        // cancelled. The media gate only blocks *new* starts.
        readonly property bool keyEnabled: row.slot !== null && !row.stopping
                                           && (row.running || row.starting || row.canArm)
        readonly property string keyReason: row.stopping
                                            ? qsTr("The engine is stopping this output.")
                                            : row.keyEnabled ? ""
                                            : row.blockedDetail !== "" ? row.blockedDetail
                                            : row.blockedReason

        // OUTPUT-LIFECYCLE.md §2: the lifecycle the existing 4 Hz outputs snapshot already carries,
        // merged into this row's one sub-line (the whole sentence is in its tooltip). Nothing new
        // is sampled — no timer, no FFI call — and the line is a static Text, not a Tab stop.
        readonly property bool working: row.starting || row.stopping
        readonly property bool live: row.running || row.working
        // The muxed "written" counter. The camera has no useful byte count for a viewer (the status
        // bar made the same call), so it keeps the lifecycle word instead.
        readonly property string written: row.slot !== null && row.slot.id !== "vcam"
                                          ? root.writtenText(row.slot) : ""
        // Replay only: the ring's whole held history is what this output has instead of a file, and
        // the retained segments are the ring's real shape (`seconds` alone hides that).
        readonly property string held: row.slot !== null && row.slot.id === "replay"
                                       && row.slot.replaySeconds > 0
                                       ? qsTr("%1 s held").arg(row.slot.replaySeconds) : ""
        readonly property bool hasLastStop: row.slot !== null && row.slot.hasLastStop
        // A stopped-with-error is `phase: failed` with `state: stopped`; the terminal report is the
        // authority, and it is the one that stays amber.
        readonly property bool stopError: row.hasLastStop
                                          && String(row.slot.lastStop.status)
                                             === "stopped-with-error"

        implicitHeight: Math.max(Theme.rowForm, Theme.rowDock + Theme.space2 * 2)
        color: Theme.surface
        radius: Theme.radiusSm
        border.width: Theme.borderWidth
        border.color: Theme.lineSoft

        // The terminal stop report as the sub-line. `lastStopText` is display-ready and opens with
        // the bridge's uppercase title; the row already names the output, so the title is dropped
        // (never the size, the drift or the error, which are the whole point of the line).
        function stopText() {
            if (!row.slot || !row.slot.hasLastStop)
                return ""
            const text = row.slot.lastStopText
            const prefix = row.slot.title + " "
            return prefix.length > 1 && text.indexOf(prefix) === 0
                   ? text.substring(prefix.length) : text
        }

        // The whole line plus the facts it elides: the engine phase, the muxed size, the replay
        // ring's segments and the stop report, closed by the engine's stop bound.
        function factsTooltip() {
            if (!row.slot)
                return ""
            const lines = []
            lines.push(root.outputName(row.slot) + ": "
                       + (row.slot.phase !== "" ? row.slot.phase : row.state))
            if (row.slot.bytesOutput > 0 && row.slot.id !== "vcam")
                lines.push(qsTr("Muxed: %1").arg(root.humanBytes(row.slot.bytesOutput)))
            if (row.slot.id === "replay" && row.slot.replaySeconds > 0) {
                lines.push(qsTr("Held: %1 s · %2 of %3 segments · %4 s each")
                           .arg(row.slot.replaySeconds)
                           .arg(row.slot.replaySegmentsRetained)
                           .arg(row.slot.replaySegments)
                           .arg(row.slot.replaySegmentSecs))
                lines.push(qsTr("Ring: %1").arg(root.humanBytes(row.slot.replayBytes)))
            }
            if (row.hasLastStop && row.slot.lastStopText !== "")
                lines.push(row.slot.lastStopText)
            // A stop report replaces the arming line on screen, never the fact it carried.
            if (!row.live && row.offText !== "" && row.blockedReason === "")
                lines.push(row.offText)
            lines.push(root.stopBoundLine())
            return lines.join("\n")
        }

        function detailText() {
            if (!row.slot)
                return ""
            if (row.failed)
                return row.slot.error !== "" ? row.slot.error : qsTr("start failed")
            if (row.starting || row.stopping)
                return row.written !== ""
                       ? row.slot.stateLabel + " · " + row.written
                       : row.slot.stateLabel
            if (row.running) {
                let text = row.slot.summary
                if (text === "idle")
                    text = row.slot.elapsedText
                if (row.written !== "")
                    text += (text !== "" ? " · " : "") + row.written
                if (row.held !== "")
                    text += (text !== "" ? " · " : "") + row.held
                return text
            }
            if (row.blockedReason !== "")
                return row.blockedReason
            // Stopped: the newest fact is the stop report (final size, drift, or the error and
            // "not retried"). The completion toast is transient; this line is the dock's record.
            const stopped = row.stopText()
            if (stopped !== "")
                return stopped
            return row.offText
        }

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: Theme.space3
            anchors.rightMargin: Theme.space3
            spacing: Theme.space3

            // Identity mark: a sheet icon, decorative (the row's name and the
            // key's Accessible.name say what it is).
            Icon {
                Layout.alignment: Qt.AlignVCenter
                name: row.iconName
                size: Theme.iconMd
                color: row.running ? row.tone : row.failed ? Theme.rec : Theme.faint
                tinted: true
            }

            ColumnLayout {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                spacing: 0

                Text {
                    Layout.fillWidth: true
                    text: row.name
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    font.weight: row.running ? Font.DemiBold : Font.Normal
                    elide: Text.ElideRight
                }

                Text {
                    id: detail
                    Layout.fillWidth: true
                    text: row.detailText()
                    color: row.warningLine ? Theme.warn : Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideRight
                    FerrousToolTip {
                        text: row.factsTooltip()
                        shown: detailHover.hovered
                                         && (row.warningLine || detail.truncated || row.live
                                             || row.hasLastStop)
                    }

                    HoverHandler { id: detailHover }
                }
            }

            FerrousButton {
                Layout.alignment: Qt.AlignVCenter
                visible: row.showSave && row.running && !row.starting && !row.stopping
                text: qsTr("Save")
                compact: true
                implicitHeight: Theme.controlSm
                Accessible.name: qsTr("Save the replay buffer")
                onClicked: row.saveRequested()
            }

            TallyKey {
                Layout.alignment: Qt.AlignVCenter
                tone: row.tone
                armed: row.running
                busy: row.starting || row.stopping
                iconName: row.iconName
                outputTitle: row.name
                startText: qsTr("Start %1").arg(row.name.toLowerCase())
                stopText: qsTr("Stop %1").arg(row.name.toLowerCase())
                enabled: row.keyEnabled
                blockedReason: row.keyReason
                onClicked: (row.running || row.starting) ? row.stopRequested()
                                                         : row.startRequested()
            }
        }
    }

    // "LABEL  value" — one 9 px tracked label, one 11 px tabular value.
    component StatLine: RowLayout {
        id: line

        property string label: ""
        property string value: ""
        property color valueColor: Theme.text

        Layout.fillWidth: true
        spacing: Theme.space3

        Text {
            text: line.label
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 1
        }

        Item { Layout.fillWidth: true }

        Text {
            text: line.value
            color: line.valueColor
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontTable
        }
    }

    // ----------------------------------------------------------------- layout
    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        ScrollView {
            id: controlsScroll
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Outputs")
            Keys.onPressed: function (event) {
                if (!contentItem)
                    return
                const page = Math.max(40, height * 0.9)
                const maxY = Math.max(0, contentItem.contentHeight - contentItem.height)
                if (event.key === Qt.Key_PageDown) {
                    contentItem.contentY = Math.min(maxY, contentItem.contentY + page)
                    event.accepted = true
                } else if (event.key === Qt.Key_PageUp) {
                    contentItem.contentY = Math.max(0, contentItem.contentY - page)
                    event.accepted = true
                } else if (event.key === Qt.Key_Home) {
                    contentItem.contentY = 0
                    event.accepted = true
                } else if (event.key === Qt.Key_End) {
                    contentItem.contentY = maxY
                    event.accepted = true
                }
            }
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space3
            Layout.bottomMargin: Theme.space3
            clip: true
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                // The viewport width, not `parent.width`: inside a ScrollView the parent is the
                // flickable's contentItem, whose width is the content's implicit width at first,
                // so binding to it collapses every fillWidth row (names elide to nothing).
                width: controlsScroll.availableWidth
                spacing: Theme.space3

                // -------------------------------------------------- go live
                // The stream output. One primary action for the whole dock; its
                // red fill while live is the stream's tally.
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: Theme.controlMd
                            radius: Theme.radiusControl
                            color: Theme.bg
                            border.width: Theme.borderWidth
                            border.color: Theme.lineSoft

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: Theme.space3
                                anchors.rightMargin: Theme.space3
                                spacing: Theme.space3

                                // The stream's own mark: the sheet's network glyph
                                // (was Segoe MDL2 broadcast, \uE93E).
                                Icon {
                                    name: "wifi"
                                    size: Theme.iconSm
                                    color: Theme.muted
                                    tinted: true
                                }

                                Text {
                                    text: qsTr("To")
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: root.destinationText()
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    elide: Text.ElideMiddle
                                    FerrousToolTip {
                                        text: parent.text
                                        shown: destHover.hovered && parent.text !== ""
                                    }

                                    HoverHandler { id: destHover }
                                }
                            }
                        }

                        FerrousButton {
                            text: root.sessionExpanded ? qsTr("Hide") : qsTr("Session")
                            compact: true
                            implicitHeight: Theme.controlMd
                            Accessible.name: qsTr("Stream session")
                            Accessible.description: qsTr("Saved settings or a custom server and key")
                            onClicked: root.sessionExpanded = !root.sessionExpanded
                        }
                    }

                    // Live / pending / failed session strip. No sparkline and no
                    // network row: the bridge exposes no RTT, and a drawn average
                    // would be an invented number.
                    Rectangle {
                        Layout.fillWidth: true
                        visible: root.streamLive || root.streamWorking || root.streamFailed
                        implicitHeight: sessionColumn.implicitHeight + Theme.space3 * 2
                        radius: Theme.radiusSm
                        color: root.tint(root.streamTone, 0.08)
                        border.width: Theme.borderWidth
                        border.color: root.tint(root.streamTone, 0.40)

                        ColumnLayout {
                            id: sessionColumn
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.margins: Theme.space3
                            spacing: Theme.space2

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space3

                                Rectangle {
                                    // 6 px status dot: two spacing steps, so the
                                    // layout owns the size (width/height would be
                                    // discarded inside a RowLayout).
                                    implicitWidth: Theme.space2 + Theme.space1
                                    implicitHeight: Theme.space2 + Theme.space1
                                    radius: height / 2
                                    color: root.streamTone
                                }

                                Text {
                                    text: root.streamLive
                                          ? controlsBridge.stream.elapsedText
                                          : controlsBridge.stream.stateLabel
                                    color: Theme.text
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontHeading
                                    font.weight: Font.DemiBold

                                    FerrousToolTip {
                                        text: qsTr("Stream phase: %1").arg(controlsBridge.stream.phase)
                                              + (root.streamWritten !== ""
                                                 ? qsTr("\n%1 written").arg(root.streamWritten) : "")
                                              + "\n" + root.stopBoundLine()
                                        shown: streamStateHover.hovered
                                    }

                                    HoverHandler { id: streamStateHover }
                                }

                                Item { Layout.fillWidth: true }

                                Text {
                                    visible: root.streamLive
                                    text: controlsBridge.stream.stateLabel
                                          + (root.streamWritten !== "" ? " · " + root.streamWritten : "")
                                    color: root.streamTone
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 1
                                }
                            }

                            StatLine {
                                visible: root.streamLive && controlsBridge.stream.bitrateKbps > 0
                                label: qsTr("BITRATE")
                                value: root.rateText(controlsBridge.stream.bitrateKbps)
                            }

                            StatLine {
                                visible: root.streamLive && controlsBridge.stream.frames > 0
                                label: qsTr("DROPPED")
                                value: String(controlsBridge.stream.framesSkipped)
                            }

                            StatLine {
                                visible: root.streamLive && controlsBridge.stream.reconnecting
                                label: qsTr("STATUS")
                                value: qsTr("reconnecting")
                                valueColor: Theme.warn
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: root.streamFailed && text !== ""
                                text: controlsBridge.stream.error
                                color: Theme.warn
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }
                    }

                    // The stream's terminal stop line (OUTPUT-LIFECYCLE §2): the completion toast is
                    // transient, this is the dock's record of it — final size, drift, or the error
                    // and "not retried". One line, a static Text (no Tab stop, no timer); the
                    // tooltip repeats the report and carries the engine's stop bound.
                    Text {
                        Layout.fillWidth: true
                        visible: !root.streamLive && !root.streamWorking && !root.streamFailed
                                 && controlsBridge.stream.hasLastStop
                        text: controlsBridge.stream.lastStopText
                        color: root.streamStopError ? Theme.warn : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight

                        FerrousToolTip {
                            text: controlsBridge.stream.lastStopText + "\n" + root.stopBoundLine()
                            shown: streamStopHover.hovered
                        }

                        HoverHandler { id: streamStopHover }
                    }

                    FerrousButton {
                        id: goLive

                        Layout.fillWidth: true
                        implicitHeight: Theme.rowForm
                        font.pixelSize: Theme.fontTitle
                        text: root.streamLive ? qsTr("End stream")
                              : root.streamWorking ? controlsBridge.stream.stateLabel
                              : qsTr("Go live")
                        accent: !root.streamLive
                        danger: root.streamLive
                        enabled: controlsBridge.available && !root.streamWorking
                                 && (root.streamLive || root.canStartStream)
                        Accessible.name: text
                        Accessible.description: root.streamBlockReason
                        onClicked: root.toggleStream()

                        FerrousToolTip {
                            text: root.streamBlockReason
                            shown: goLive.hovered && !goLive.enabled
                                             && root.streamBlockReason !== ""
                            hoverDelay: 200
                        }
                    }

                    // A custom destination with an empty field is the one
                    // disabled case whose reason is not already on screen: say
                    // it here, not only in a tooltip.
                    Text {
                        Layout.fillWidth: true
                        visible: root.sessionPreset === 1 && !root.customReady
                        text: qsTr("Open Session and add the server URL and stream key, "
                                   + "or switch back to the saved settings.")
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                        wrapMode: Text.WordWrap
                    }

                    // Stream session editor. The key is a password field and is
                    // never read back from the bridge (the ABI never echoes it).
                    Rectangle {
                        Layout.fillWidth: true
                        visible: root.sessionExpanded
                        implicitHeight: sessionEdit.implicitHeight + Theme.space3 * 2
                        radius: Theme.radiusSm
                        color: Theme.surface
                        border.width: Theme.borderWidth
                        border.color: Theme.lineSoft

                        ColumnLayout {
                            id: sessionEdit
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.margins: Theme.space3
                            spacing: Theme.space3

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space3

                                Text {
                                    text: qsTr("DESTINATION")
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 1
                                }

                                FerrousCombo {
                                    id: sessionCombo
                                    Layout.fillWidth: true
                                    compact: true
                                    model: [qsTr("Saved stream settings"), qsTr("Custom server + key")]
                                    currentIndex: root.sessionPreset
                                    Accessible.name: qsTr("Stream destination")
                                    onActivated: root.sessionPreset = currentIndex
                                }
                            }

                            // The placeholder strings are part of the verify
                            // contract (Main.qml finds these two fields by them).
                            FerrousField {
                                id: serverField
                                Layout.fillWidth: true
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMono
                                compact: true
                                visible: root.sessionPreset === 1
                                placeholderText: "rtmp://ingest.example/live"
                                Accessible.name: qsTr("Stream server URL")
                                Accessible.description: qsTr("Sent to the engine only; never logged")
                                onTextChanged: root.customServer = text
                            }

                            FerrousField {
                                id: keyField
                                Layout.fillWidth: true
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMono
                                compact: true
                                visible: root.sessionPreset === 1
                                placeholderText: "Stream key (masked)"
                                echoMode: TextInput.Password
                                passwordCharacter: "•"
                                Accessible.name: qsTr("Stream key")
                                Accessible.description: qsTr("Sent to the engine only; never logged")
                                // Only "something was typed" leaves this field.
                                onTextChanged: root.customKeySet = text.length > 0
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: root.sessionPreset === 1
                                text: qsTr("The key is sent to the engine only; it is not logged, "
                                           + "saved in QML or echoed back by the bridge.")
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }
                    }
                }

                // -------------------------------------------------- honesty
                // The media gate sits directly under the primary action it
                // disables: the check's own text, and a re-run of the check.
                FerrousBanner {
                    Layout.fillWidth: true
                    active: root.mediaBlocked
                    tone: "warn"
                    title: qsTr("FFmpeg is not usable, so recording and streaming cannot start.")
                    body: controlsBridge.mediaProblem
                    actionText: controlsBridge.mediaChecking ? qsTr("Checking…")
                                                             : qsTr("Check again")
                    actionAccessibleName: qsTr("Check the FFmpeg install again")
                    actionEnabled: !controlsBridge.mediaChecking
                    onActionTriggered: controlsBridge.recheckMedia()
                }

                // A start the bridge refused or an FFI call that failed. The
                // media strip above already carries the FFmpeg case.
                FerrousBanner {
                    Layout.fillWidth: true
                    active: root.startProblemText() !== "" && !root.mediaBlocked
                    tone: "error"
                    title: root.startProblemText()
                }

                // -------------------------------------------------- outputs
                OutputRow {
                    id: recordRow

                    Layout.fillWidth: true
                    slot: controlsBridge.record
                    name: root.outputName(controlsBridge.record)
                    tone: root.recordTone
                    iconName: "record"
                    offText: controlsBridge.record.target !== ""
                             ? qsTr("recording off · %1").arg(controlsBridge.record.target)
                             : qsTr("recording off · saved recording settings")
                    blockedReason: !controlsBridge.available ? root.unavailableShort
                                   : root.mediaBlocked ? qsTr("cannot start — FFmpeg is not available")
                                   : ""
                    blockedDetail: !controlsBridge.available ? root.unavailableText
                                   : root.mediaBlocked ? controlsBridge.mediaProblem
                                   : ""
                    canArm: root.canStartOutputs
                    onStartRequested: controlsBridge.startRecord()
                    onStopRequested: controlsBridge.stopRecord()
                }

                OutputRow {
                    id: replayRow

                    Layout.fillWidth: true
                    slot: controlsBridge.replay
                    name: root.outputName(controlsBridge.replay)
                    tone: root.replayTone
                    iconName: "replay"
                    offText: qsTr("buffer off")
                    blockedReason: !controlsBridge.available ? root.unavailableShort
                                   : root.mediaBlocked ? qsTr("cannot start — FFmpeg is not available")
                                   : ""
                    blockedDetail: !controlsBridge.available ? root.unavailableText
                                   : root.mediaBlocked ? controlsBridge.mediaProblem
                                   : ""
                    canArm: root.canStartOutputs
                    showSave: true
                    onStartRequested: controlsBridge.startReplay()
                    onStopRequested: controlsBridge.stopReplay()
                    onSaveRequested: controlsBridge.saveReplay()
                }

                // Last saved clip: the one fact that survives the buffer going off.
                Text {
                    Layout.fillWidth: true
                    Layout.leftMargin: Theme.space3 + Theme.iconMd + Theme.space3
                    visible: controlsBridge.replay.lastSavePath !== ""
                    text: controlsBridge.replay.lastSaveText
                    color: Theme.ok
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideMiddle
                    FerrousToolTip {
                        text: parent.text
                        shown: clipHover.hovered
                    }

                    HoverHandler { id: clipHover }
                }

                OutputRow {
                    id: vcamRow

                    Layout.fillWidth: true
                    slot: controlsBridge.vcam
                    name: root.outputName(controlsBridge.vcam)
                    tone: root.vcamTone
                    iconName: "vcam"
                    offText: qsTr("camera off")
                    blockedReason: !controlsBridge.available ? root.unavailableShort : ""
                    blockedDetail: !controlsBridge.available ? root.unavailableText : ""
                    canArm: controlsBridge.available
                    onStartRequested: controlsBridge.startVcam()
                    onStopRequested: controlsBridge.stopVcam()
                }

                // Vertical output tally. The "Vertical" stream destination is
                // what the key arms; the engine composes its 9:16 canvas once
                // for every output that needs it, so this adds no second pass.
                Rectangle {
                    id: verticalRow
                    Layout.fillWidth: true
                    implicitHeight: Math.max(Theme.rowForm, Theme.rowDock + Theme.space2 * 2)
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: Theme.borderWidth
                    border.color: root.verticalLive ? Theme.accent2 : Theme.lineSoft

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: Theme.space4
                        anchors.rightMargin: Theme.space4
                        spacing: Theme.space3

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space2

                                Rectangle {
                                    Layout.preferredWidth: 6
                                    Layout.preferredHeight: 6
                                    radius: 3
                                    color: root.verticalStateColor
                                }

                                Text {
                                    text: qsTr("Vertical output")
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    font.weight: Font.DemiBold
                                }

                                Text {
                                    text: root.verticalState
                                    color: root.verticalStateColor
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                }
                            }

                            Text {
                                Layout.fillWidth: true
                                text: root.verticalDetailText
                                color: root.verticalInvalid ? Theme.warn : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                                wrapMode: Text.NoWrap
                                FerrousToolTip {
                                    text: root.verticalBlockedReason !== ""
                                                  ? root.verticalBlockedReason
                                                  : root.verticalDetailText
                                    shown: verticalDetailHover.hovered
                                                     && (root.verticalInvalid
                                                         || root.verticalBlockedReason !== "")
                                }

                                HoverHandler { id: verticalDetailHover }
                            }
                        }

                        TallyKey {
                            tone: Theme.accent2
                            armed: root.verticalLive
                            busy: root.verticalStarting || root.verticalStopping
                            invalid: root.verticalInvalid
                            glyph: "9:16"
                            glyphFont: Theme.monoFont
                            glyphPixelSize: Theme.fontMicro
                            outputTitle: qsTr("Vertical output")
                            startText: qsTr("Start the vertical output")
                            stopText: qsTr("Stop the vertical output — ends the stream session")
                            blockedReason: root.verticalBlockedReason
                            enabled: root.verticalKeyEnabled
                            onClicked: root.toggleVertical()
                        }
                    }
                }

                // Missing output ABI: the dev-build case, kept as one sentence.
                Text {
                    Layout.fillWidth: true
                    visible: !controlsBridge.available
                    text: root.unavailableText
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    lineHeight: Theme.leadingTable
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                }

                Item { Layout.fillHeight: true }
            }
        }
    }
}
