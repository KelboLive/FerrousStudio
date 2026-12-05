import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

// Bottom status bar — docs/mockups/ui-chrome.html §03 ("26 px · resting surface")
// and docs/mockups/ui-kit.html (Status bar cell: "26 px · mono 10.5 · warning wins").
//
// One 26 px line: engine state, frame rate, encoder, bitrate, dropped frames,
// warnings that open the dock that owns them, and the last action, which is one
// sentence that fades out instead of a log that grows.
//
// Binding contract with Main.qml (do not rename or drop these):
//   property bool nativeFallback     Main.qml:1646  ->  root.nativeFallback
//   property bool diagnostics        Main.qml:1647  ->  root.diagnosticsMode
//   signal diagnosticsRequested()    Main.qml:1648  ->  root.toggleDiagnostics()
// The diagnostics run-on, the Re-scan button and the Diagnostics button are the
// same product surface as before; only the resting line is new.
//
// Honesty (docs/mockups/README.md): an absent reading prints an em dash, never
// zero. Encoder and bitrate come from the saved output settings and the live
// output snapshot, so with no engine and no output the bar reads "—", not "0".
//
// No timer runs in the idle path: the only clock is the one-shot dwell started
// by a new action (mockup: 4 s dwell, 600 ms fade, then the slot is empty).
Rectangle {
    id: root

    // ------------------------------------------------------- public surface
    property bool nativeFallback: false
    property bool diagnostics: false

    signal diagnosticsRequested()

    // ------------------------------------------------------- last action
    // A sentence written by the action that just happened; it is overwritten,
    // never appended. Empty string == empty slot.
    property string lastActionText: ""
    property string lastActionStamp: ""
    property real lastActionOpacity: 1

    readonly property int actionDwellMs: 4000
    // Mockup: 600 ms fade. Motion comes from the action, never from the bar.
    readonly property int actionFadeMs: Theme.reduceMotion ? 0 : 600
    // Mockup B: two chips, then "+N". More than two and the bar starts to eat
    // the readings it exists to report.
    readonly property int maxWarningChips: 2

    // ------------------------------------------------------- live readings
    // Which outputs are actually producing frames. Each reading below reads the
    // bridge directly (not through a `var` holder) so QML tracks every notify
    // signal itself. A stopped output has no sample, so there is nothing to
    // print and the bar says so with an em dash.
    readonly property bool recording: controlsBridge.record.active
    readonly property bool streaming: controlsBridge.stream.active
    readonly property bool replaying: controlsBridge.replay.active
    readonly property bool hasOutput: root.recording || root.streaming || root.replaying

    readonly property bool hasFrameRate: sharedPreview.active && sharedPreview.fps > 0.5

    // Saved settings, not the running session: the encoder id the next (or
    // current) session uses. `revision`/`documentLoaded` are read so the
    // binding re-evaluates when the settings document changes; value() itself
    // is not reactive.
    readonly property string encoderId: {
        const settingsRevision = configBridge.revision
        const settingsLoaded = configBridge.documentLoaded
        const streamId = String(configBridge.value("stream.encoder.encoder") || "")
        const recordId = configBridge.value("record.same_as_stream") === true
                         ? streamId
                         : String(configBridge.value("record.encoder.encoder") || "")
        if (controlsBridge.stream.active && streamId !== "")
            return streamId
        return recordId !== "" ? recordId : streamId
    }

    readonly property string encoderLabel: root.friendlyEncoder(root.encoderId)

    readonly property real bitrateKbps: {
        if (root.recording)
            return controlsBridge.record.bitrateKbps
        if (root.streaming)
            return controlsBridge.stream.bitrateKbps
        if (root.replaying)
            return controlsBridge.replay.bitrateKbps
        return 0
    }

    readonly property string bitrateText: root.bitrateKbps > 0
                                          ? (root.bitrateKbps / 1000).toFixed(2) + " Mb/s"
                                          : qsTr("— Mb/s")

    readonly property real droppedFrames: {
        if (root.recording)
            return controlsBridge.record.framesSkipped
        if (root.streaming)
            return controlsBridge.stream.framesSkipped
        if (root.replaying)
            return controlsBridge.replay.framesSkipped
        return -1
    }

    readonly property string droppedText: root.droppedFrames >= 0
                                          ? root.droppedFrames + " dropped"
                                          : qsTr("dropped —")

    readonly property bool droppedWarning: root.droppedFrames > 0

    // Warning wins over healthy (ui-kit): one amber dot is enough to say the
    // bar is not clean, even when the engine itself is ready.
    readonly property color stateColor: !engineBridge.loaded
                                        ? Theme.faint
                                        : (root.activeWarnings.length > 0
                                           ? Theme.warn
                                           : (engineBridge.ready ? Theme.good : Theme.warn))

    // ------------------------------------------------------- warnings
    // Every warning carries the dock that owns it. `dock` is a KDDW uniqueName
    // ("" means the existing Diagnostics click-through). Nothing here invents a
    // condition: each row is read from a bridge that already reports it.
    readonly property var activeWarnings: {
        const list = []

        // The engine's own last error. Kept clickable through the existing
        // signal (Main.qml's toggleDiagnostics), exactly as before.
        if (engineBridge.lastError !== "")
            list.push({ text: root.oneLine(engineBridge.lastError), dock: "",
                        dockLabel: qsTr("Diagnostics") })

        // Device loss / CPU compositor fallback, folded from the engine stats.
        // Stats is the dock that reports the compositor and the GPU rows.
        if (sharedPreview.gpuBannerVisible && sharedPreview.gpuBannerText !== "")
            list.push({ text: root.oneLine(sharedPreview.gpuBannerText), dock: "stats",
                        dockLabel: qsTr("Stats") })

        // The FFmpeg / encoder gate: Start is refused in Controls, so Controls
        // is where the fix lives (its banner carries the same text).
        if (controlsBridge.mediaBannerVisible && controlsBridge.mediaProblem !== "")
            list.push({ text: root.oneLine(controlsBridge.mediaProblem), dock: "controls",
                        dockLabel: qsTr("Controls") })

        // A preset (or a chain) can point at a file that is not on this PC.
        if (filtersBridge.warnings.length > 0)
            list.push({ text: root.firstWarning(filtersBridge.warnings), dock: "filters",
                        dockLabel: qsTr("Filters") })

        // Geometry problems are owned by the dock that draws the grid.
        if (multiviewBridge.warnings.length > 0)
            list.push({ text: root.firstWarning(multiviewBridge.warnings), dock: "multiview",
                        dockLabel: qsTr("Multiview") })

        // Validation of the vertical plan; the panel shows the same rows.
        if (verticalBridge.warningCount > 0)
            list.push({ text: root.firstWarning(verticalBridge.warnings), dock: "vertical",
                        dockLabel: qsTr("Vertical") })

        return list
    }

    // The bar is 26 px and every segment is one line: an engine string with
    // newlines in it would render as lines the bar clips. The full text stays
    // in the chip's tooltip.
    function oneLine(text) {
        return String(text).replace(/\s*\n+\s*/g, " ").replace(/\s+/g, " ").trim()
    }

    function firstWarning(warnings) {
        if (!warnings || warnings.length === 0)
            return ""
        const first = warnings[0]
        const message = first && first.message ? root.oneLine(first.message) : ""
        if (message !== "")
            return message
        return qsTr("%1 warnings").arg(warnings.length)
    }

    // Show the encoder's marketing name only for ids we recognise; anything
    // else prints the engine's own id rather than a guess.
    function friendlyEncoder(id) {
        switch (id) {
        case "h264_nvenc": return "NVENC H.264"
        case "hevc_nvenc": return "NVENC HEVC"
        case "av1_nvenc": return "NVENC AV1"
        case "h264_amf": return "AMF H.264"
        case "hevc_amf": return "AMF HEVC"
        case "av1_amf": return "AMF AV1"
        case "h264_qsv": return "QSV H.264"
        case "hevc_qsv": return "QSV HEVC"
        case "av1_qsv": return "QSV AV1"
        case "libx264": return "x264"
        case "libx265": return "x265"
        case "libsvtav1": return "SVT-AV1"
        case "libaom-av1": return "aom AV1"
        default: return id
        }
    }

    // Existing mechanism, not a new one: DockLayoutController::activatePanel
    // opens the dock if needed and makes it the current tab (the same call the
    // View menu handlers make). The engine error keeps its Diagnostics route.
    function openWarning(warning) {
        if (!warning)
            return
        if (warning.dock === "") {
            root.diagnosticsRequested()
            return
        }
        dockLayout.activatePanel(warning.dock)
    }

    function noteAction(text) {
        const line = root.oneLine(text)
        if (line === "")
            return
        actionFade.stop()
        root.lastActionText = line
        root.lastActionStamp = Qt.formatTime(new Date(), "HH:mm")
        root.lastActionOpacity = 1
        actionDwell.restart()
    }

    // The engine's event stream is the app's action stream. `eventLogged` is
    // the per-event signal Main.qml already uses for its receipt; `fail()`
    // also pokes eventsChanged, so that is not the one to listen to. Errors are
    // not receipts: they are already in the warning slot above, so they do not
    // overwrite the last thing that worked.
    Connections {
        target: engineBridge
        function onEventLogged(kind, message, error) {
            if (error || message === "")
                return
            root.noteAction(message)
        }
    }

    Connections {
        target: soundboardStore
        function onLastActionChanged() {
            if (soundboardStore.lastAction === "")
                return
            root.noteAction(soundboardStore.lastAction)
        }
    }

    // One-shot dwell, started by an action only.
    Timer {
        id: actionDwell
        interval: root.actionDwellMs
        repeat: false
        onTriggered: actionFade.start()
    }

    NumberAnimation {
        id: actionFade
        target: root
        property: "lastActionOpacity"
        from: 1
        to: 0
        duration: root.actionFadeMs
        easing.type: Easing.Linear
        onFinished: {
            root.lastActionText = ""
            root.lastActionStamp = ""
            root.lastActionOpacity = 1
        }
    }

    // One status bar for the whole window: the name is the product line, so a
    // screen reader can ask "where am I" and get the engine state, not silence.
    Accessible.role: Accessible.StatusBar
    Accessible.name: (engineBridge.ready ? qsTr("Engine ready") : qsTr("No engine"))
                     + (sharedPreview.active && sharedPreview.fps > 0.5
                        ? qsTr(", preview %1 fps").arg(sharedPreview.fps.toFixed(0)) : "")
                     + (engineBridge.lastError !== ""
                        ? qsTr(", last error: %1").arg(engineBridge.lastError) : "")
                     + (root.activeWarnings.length > 0
                        ? qsTr(", %1 warning%2").arg(root.activeWarnings.length)
                                               .arg(root.activeWarnings.length === 1 ? "" : "s")
                        : "")

    implicitHeight: 26
    color: Theme.chrome

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        color: Theme.line
    }

    RowLayout {
        anchors.fill: parent
        // Mockup: 0 8px 0 10px.
        anchors.leftMargin: 10
        anchors.rightMargin: 8
        spacing: Theme.space3

        // ---------------------------------------------------------- engine
        Rectangle {
            implicitWidth: 6
            implicitHeight: 6
            radius: 3
            Layout.alignment: Qt.AlignVCenter
            color: root.stateColor

            HoverHandler { id: engineHover }
        }

        Text {
            text: engineBridge.ready ? qsTr("Engine ready")
                  : engineBridge.loaded ? qsTr("Engine starting…")
                                        : qsTr("No engine")
            Accessible.role: Accessible.StaticText
            Accessible.name: text
            color: engineBridge.ready ? Theme.muted : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            elide: Text.ElideRight
            Layout.maximumWidth: 160
        }

        Rectangle {
            Layout.preferredWidth: 1
            Layout.preferredHeight: 10
            Layout.alignment: Qt.AlignVCenter
            color: Theme.line
        }

        // ------------------------------------------------------------- fps
        Text {
            text: root.hasFrameRate
                  ? sharedPreview.fps.toFixed(1) + " fps"
                  : qsTr("— fps")
            // "59.8 fps" keeps its unit; the name spells it out for NVDA.
            Accessible.role: Accessible.StaticText
            Accessible.name: root.hasFrameRate
                             ? qsTr("Preview %1 frames per second")
                               .arg(sharedPreview.fps.toFixed(0))
                             : text
            color: root.hasFrameRate ? Theme.accent2 : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.maximumWidth: 90
        }

        Rectangle {
            Layout.preferredWidth: 1
            Layout.preferredHeight: 10
            Layout.alignment: Qt.AlignVCenter
            color: Theme.line
        }

        // --------------------------------------------------------- encoder
        Text {
            text: root.encoderId === "" ? qsTr("encoder —") : root.encoderLabel
            Accessible.role: Accessible.StaticText
            Accessible.name: root.encoderId === ""
                             ? qsTr("Encoder not configured")
                             : qsTr("Encoder: %1").arg(root.encoderLabel)
            color: root.encoderId === "" ? Theme.faint : Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.maximumWidth: 140

            HoverHandler { id: encoderHover }
            ToolTip.visible: encoderHover.hovered && root.encoderId !== ""
            ToolTip.text: qsTr("Encoder in the saved output settings; it applies to the next session.")
            ToolTip.delay: 400
        }

        // --------------------------------------------------------- bitrate
        Text {
            text: root.bitrateText
            Accessible.role: Accessible.StaticText
            Accessible.name: root.bitrateKbps > 0
                             ? qsTr("Output bitrate %1 megabits per second")
                               .arg((root.bitrateKbps / 1000).toFixed(2))
                             : qsTr("Output bitrate: no data")
            color: root.hasOutput ? Theme.muted : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.maximumWidth: 90
        }

        // --------------------------------------------------------- dropped
        Text {
            text: root.droppedText
            Accessible.role: Accessible.StaticText
            Accessible.name: root.droppedFrames >= 0
                             ? qsTr("%1 frames dropped").arg(root.droppedFrames)
                             : qsTr("Dropped frames: no data")
            color: root.droppedWarning ? Theme.warn : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.maximumWidth: 110
        }

        // ---------------------------------------------------- preview path
        // A value the mockup has no slot for, kept because the shell reports it
        // today: only the native-child fallback needs the sentence, the shared
        // texture path says nothing and matches the mockup.
        Text {
            visible: root.nativeFallback
            text: previewBridge.active ? qsTr("preview: native child")
                                       : qsTr("preview off")
            Accessible.role: Accessible.StaticText
            Accessible.name: text
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Layout.maximumWidth: 160
        }

        // -------------------------------------------------------- warnings
        Repeater {
            model: root.activeWarnings.slice(0, root.maxWarningChips)

            delegate: Rectangle {
                id: chip

                readonly property var info: modelData
                readonly property bool hot: chipHover.hovered
                // Mockup `.wlink .dock` ink: warn lifted towards the body text.
                readonly property color dockInk: Theme.lerp(Theme.warn, Theme.text, 0.45)

                implicitWidth: chipRow.implicitWidth + 10
                implicitHeight: 18
                Layout.alignment: Qt.AlignVCenter
                Layout.maximumWidth: 220
                Layout.minimumWidth: 96
                radius: Theme.radiusXs
                color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, chip.hot ? 0.17 : 0.09)
                border.width: 1
                border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b,
                                      chip.hot ? 0.55 : 0.30)

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("%1. Opens the %2 dock")
                                  .arg(chip.info.text).arg(chip.info.dockLabel)
                Accessible.onPressAction: root.openWarning(chip.info)

                HoverHandler {
                    id: chipHover
                    cursorShape: Qt.PointingHandCursor
                }

                TapHandler {
                    onTapped: root.openWarning(chip.info)
                }

                ToolTip.visible: chip.hot && chip.info.text !== ""
                ToolTip.text: chip.info.text
                ToolTip.delay: 400

                RowLayout {
                    id: chipRow
                    anchors.fill: parent
                    anchors.leftMargin: 5
                    anchors.rightMargin: 5
                    spacing: 5

                    Rectangle {
                        implicitWidth: 6
                        implicitHeight: 6
                        radius: 3
                        Layout.alignment: Qt.AlignVCenter
                        color: Theme.warn
                    }

                    Text {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: chip.info.text
                        color: Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }

                    Rectangle {
                        Layout.preferredWidth: 1
                        Layout.preferredHeight: 10
                        Layout.alignment: Qt.AlignVCenter
                        color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.35)
                    }

                    Text {
                        text: chip.info.dockLabel
                        color: chip.dockInk
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    Text {
                        text: "\u203A"
                        color: chip.dockInk
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                    }
                }
            }
        }

        Text {
            visible: root.activeWarnings.length > root.maxWarningChips
            text: "+" + (root.activeWarnings.length - root.maxWarningChips)
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro

            ToolTip.visible: overflowHover.hovered
            ToolTip.text: {
                const rest = root.activeWarnings.slice(root.maxWarningChips)
                const lines = []
                for (let i = 0; i < rest.length; ++i)
                    lines.push(rest[i].text)
                return lines.join("\n")
            }
            ToolTip.delay: 400

            HoverHandler { id: overflowHover }
        }

        Item {
            Layout.fillWidth: true
            Layout.minimumWidth: Theme.space3
        }

        // ------------------------------------------------ diagnostics detail
        // One eliding line with the full text in a tooltip (the old design put
        // 13 items with 7 hard width clamps here and clipped its own last item).
        Text {
            visible: root.diagnostics
            Layout.fillWidth: true
            Layout.preferredWidth: 560
            Layout.maximumWidth: 560
            Layout.minimumWidth: 0
            text: {
                const parts = []
                if (engineBridge.state !== "")
                    parts.push("state: " + engineBridge.state)
                if (engineBridge.eventCount > 0)
                    parts.push("events: " + engineBridge.eventCount
                               + (engineBridge.droppedEvents > 0
                                  ? " (dropped " + engineBridge.droppedEvents + ")" : ""))
                if (engineBridge.lastEvent !== "")
                    parts.push(engineBridge.lastEventKind + ": " + engineBridge.lastEvent)
                if (engineBridge.ready)
                    parts.push(engineBridge.sceneCount + " scenes")
                if (soundboardStore.lastAction !== "")
                    parts.push("soundboard: " + soundboardStore.lastAction)
                if (engineBridge.loaded)
                    parts.push(engineBridge.libraryPath)
                parts.push("dock: " + dockLayout.statusText)
                parts.push(Theme.themeName)
                parts.push("Qt 6 · Direct3D 11")
                parts.push(Window.width + " × " + Window.height)
                return parts.join(" · ")
            }
            color: engineBridge.droppedEvents > 0 ? Theme.warn : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            ToolTip.visible: detailHover.hovered && text !== ""
            ToolTip.text: text
            ToolTip.delay: 300

            HoverHandler { id: detailHover }
        }

        // ------------------------------------------------------ last action
        // One sentence + the wall-clock time it happened. The slot is empty
        // until an action arrives and empty again after the fade.
        Text {
            visible: !root.diagnostics && root.lastActionText !== ""
            opacity: root.lastActionOpacity
            text: root.lastActionText
                  + (root.lastActionStamp !== "" ? " · " + root.lastActionStamp : "")
            Accessible.role: Accessible.StaticText
            Accessible.name: text
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            horizontalAlignment: Text.AlignRight
            elide: Text.ElideRight
            Layout.maximumWidth: 320
            Layout.minimumWidth: 0
        }

        FerrousButton {
            visible: root.diagnostics
            text: qsTr("Re-scan")
            compact: true
            implicitHeight: Theme.controlSm
            onClicked: engineBridge.probe()
        }

        Text {
            visible: root.diagnostics
            text: Theme.themeName + " · " + Window.width + " × " + Window.height
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
        }

        FerrousButton {
            iconOnly: true
            glyph: "\uE946"
            implicitHeight: Theme.controlSm
            implicitWidth: 24
            Accessible.name: qsTr("Diagnostics")
            ToolTip.visible: diagnosticsHover.hovered
            ToolTip.text: root.diagnostics ? qsTr("Hide diagnostics")
                                           : qsTr("Show diagnostics")
            ToolTip.delay: 400
            onClicked: root.diagnosticsRequested()

            HoverHandler { id: diagnosticsHover }
        }
    }

    ToolTip.visible: engineHover.hovered && engineBridge.detail !== ""
    ToolTip.text: engineBridge.detail
    ToolTip.delay: 400
}
