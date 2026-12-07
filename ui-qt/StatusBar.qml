import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

// Bottom status bar (docs/UI-REFRESH.md §4 C14, docs/mockups/ui-chrome.html "Status bar").
//
// Readings are mono; the engine state is the one semibold word. The last engine action shows
// at the trailing edge and fades 5 s after it arrives (one-shot timer, started by the event;
// nothing runs while it is hidden). Errors are not repeated there: they keep the warn line.
//
// The product line is short: state dot + "Engine ready"/"No engine", the last
// error (when there is one), the preview fps and a Diagnostics button. The old
// 13-item run-on (state/events/last event/scene count/soundboard/DLL path/
// dock status/theme/Qt renderer/window size) only renders when the diagnostics
// overlay is on (`diagnostics: true`, toggled from View or forced by --verify).
Rectangle {
    id: root

    property bool nativeFallback: false
    property bool diagnostics: false

    signal diagnosticsRequested()
    // The stream-health row's one action (open Stats). Forwarded to Main.qml the
    // same way the diagnostics toggle is, so the bar stays a passive view.
    signal statsRequested()

    // The row itself, so the evidence harness can assert on the real item.
    readonly property alias healthRow: streamHealth

    // One status bar for the whole window: the name is the product line, so a
    // screen reader can ask "where am I" and get the engine state, not silence.
    //
    // The bar is also the shell's one announcement channel (docs/A11Y-GAPS.md
    // §1: "nothing announces ready->none, record start/stop or last error").
    // Qt Quick has no live region, but Qt 6.8 has Accessible.announce(), the
    // QAccessibleAnnouncementEvent path, which the Windows backend turns into a
    // UIA notification that NVDA and Narrator speak without focus moving here.
    // The update path is the bridges' own NOTIFY signals (statusChanged /
    // OutputState.changed) and a last-value compare, so there is no timer and a
    // repaint that did not change the line speaks nothing.
    readonly property string statusLine: (engineBridge.ready ? qsTr("Engine ready")
                                         : engineBridge.loaded ? qsTr("Engine starting")
                                                               : qsTr("No engine"))
                                         + (controlsBridge.record.state === "running"
                                            ? qsTr(", recording") : "")
                                         + (engineBridge.lastError !== ""
                                            ? qsTr(", last error: %1").arg(
                                                  ErrorText.human(engineBridge.lastError))
                                            : "")
    property string lastAnnounced: ""

    // ---------------------------------------------------------- output lifecycle
    // The compact live output line: the active session's muxed bytes and phase (or the replay
    // ring's held seconds). It is a static, non-focusable readout, so it adds no Tab stop, and it
    // formats only what the 4 Hz outputs snapshot already carries (no timer, no FFI call).
    function formatBytes(bytes) {
        if (bytes === undefined || bytes === null || bytes < 0)
            return "—"
        if (bytes >= 1000000000)
            return (bytes / 1000000000).toFixed(2) + " GB"
        if (bytes >= 1000000)
            return (bytes / 1000000).toFixed(1) + " MB"
        if (bytes >= 1000)
            return Math.round(bytes / 1000) + " kB"
        return Math.round(bytes) + " B"
    }

    function outputPhrase(slot) {
        if (!slot)
            return ""
        const busy = slot.state === "running" || slot.state === "starting"
                     || slot.state === "stopping" || slot.pending
                     || slot.phase === "starting" || slot.phase === "stopping"
        if (!busy || slot.phase === "cancelled")
            return ""
        if (slot.phase === "stopping" || slot.state === "stopping")
            return qsTr("stopping…")
        if (slot.state === "starting" || slot.phase === "starting" || slot.pending)
            return qsTr("starting")
        if (slot.bytesOutput > 0)
            return root.formatBytes(slot.bytesOutput)
        return slot.phase
    }

    readonly property var outputEntries: [
        { id: "record", label: qsTr("REC"), name: qsTr("Recording"), slot: controlsBridge.record },
        { id: "stream", label: qsTr("STR"), name: qsTr("Stream"), slot: controlsBridge.stream },
        { id: "replay", label: qsTr("REP"), name: qsTr("Replay"), slot: controlsBridge.replay },
        { id: "vcam", label: qsTr("CAM"), name: qsTr("Virtual camera"), slot: controlsBridge.vcam }
    ]

    function outputPart(entry) {
        const slot = entry.slot
        if (!slot)
            return ""
        const phrase = root.outputPhrase(slot)
        if (phrase === "")
            return ""
        if (entry.id === "replay" && slot.replaySeconds > 0)
            return entry.label + " " + slot.replaySeconds + " s"
        // The camera has no useful byte count for a viewer; its lifecycle word is the reading.
        if (entry.id === "vcam")
            return entry.label + " " + (slot.phase === "stopping" || slot.state === "stopping"
                                        ? qsTr("stopping…") : slot.phase)
        return entry.label + " " + phrase
    }

    readonly property string outputLine: {
        const parts = []
        for (let i = 0; i < root.outputEntries.length; ++i) {
            const part = root.outputPart(root.outputEntries[i])
            if (part !== "")
                parts.push(part)
        }
        return parts.join(" · ")
    }

    readonly property string outputTooltip: {
        if (root.outputLine === "")
            return ""
        const parts = []
        for (let i = 0; i < root.outputEntries.length; ++i) {
            const entry = root.outputEntries[i]
            const slot = entry.slot
            if (!slot || root.outputPhrase(slot) === "")
                continue
            let line = entry.name + ": " + slot.stateLabel.toLowerCase()
            if (slot.bytesOutput > 0)
                line += ", " + root.formatBytes(slot.bytesOutput) + " written"
            if (entry.id === "replay" && slot.replaySeconds > 0)
                line += ", " + slot.replaySeconds + " s held"
            parts.push(line)
        }
        parts.push(qsTr("A stop finalises for up to %1 s.")
                   .arg(controlsBridge.stopBoundSecs.toFixed(0)))
        return parts.join("\n")
    }

    function announceStatus() {
        if (statusLine === lastAnnounced)
            return;
        lastAnnounced = statusLine;
        Accessible.announce(statusLine, engineBridge.lastError !== ""
                            ? Accessible.Assertive : Accessible.Polite);
    }

    Accessible.role: Accessible.StatusBar
    Accessible.name: statusLine

    Connections {
        target: engineBridge
        function onStatusChanged() { root.announceStatus() }
    }

    Connections {
        target: controlsBridge.record
        function onChanged() { root.announceStatus() }
    }

    // Launch state is not news: record it silently, so the first thing spoken
    // is a change (engine coming up, or a failure).
    Component.onCompleted: {
        root.lastAnnounced = root.statusLine
        root.updateHealthDemand()
    }

    // The health row is MixerBridge's loudness poll's second consumer
    // (docs/wip/ui-parity/STREAM-HEALTH.md §7). The bar is the ONLY writer of
    // that demand: the row's effective visibility (on screen and not a
    // minimised window) keeps the bridge's existing 4 Hz poll alive with the
    // Mixer dock closed; hiding the row withdraws it, so with both hidden the
    // poll stops as before. No second timer and no FFI call of its own.
    function updateHealthDemand() {
        mixerBridge.setHealthRowVisible(streamHealth.visible
                                        && Window.visibility !== Window.Minimized)
    }

    Connections {
        target: streamHealth
        function onVisibleChanged() { root.updateHealthDemand() }
    }

    Window.onVisibilityChanged: root.updateHealthDemand()

    property bool lastActionShown: false
    property string lastActionText: ""

    Timer {
        id: lastActionTimer
        interval: 5000
        repeat: false
        onTriggered: root.lastActionShown = false
    }

    Connections {
        target: engineBridge
        function onEventLogged(kind, message, error) {
            if (error)
                return
            root.lastActionText = ErrorText.sentence(message !== "" ? message : kind)
            root.lastActionShown = true
            lastActionTimer.restart()
        }
    }

    implicitHeight: Theme.scaled(26)
    // `.sbar{background:var(--shell)}`: the status bar shares the app bar's
    // shell on the flat themes (Glass keeps its chrome film).
    color: Theme.glassy ? Theme.chrome : Theme.mockShell

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        color: Theme.border
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space3
        spacing: Theme.space3

        Rectangle {
            width: 6
            height: 6
            radius: 3
            color: engineBridge.ready ? Theme.mockGood
                   : engineBridge.loaded ? Theme.mockWarn
                                         : Theme.faint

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
            visible: !root.diagnostics
            width: 1
            height: Theme.space3 + Theme.space1
            color: Theme.lineSoft
        }

        // Last error: one human sentence, click-through to Diagnostics. The
        // engine's raw text (paths, handles, cause chain) is the tooltip and
        // the Accessible description — it never reads as the sentence.
        Text {
            Layout.maximumWidth: 380
            visible: engineBridge.lastError !== ""
            text: ErrorText.human(engineBridge.lastError)
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Last error: %1").arg(text)
            Accessible.description: ErrorText.details(engineBridge.lastError)
            FerrousToolTip {
                text: ErrorText.details(engineBridge.lastError)
                shown: errorHover.hovered
            }

            HoverHandler { id: errorHover }

            TapHandler {
                onTapped: root.diagnosticsRequested()
            }
        }

        // Compact live output readout: muxed bytes + phase (replay: held seconds). Non-focusable,
        // so the 140-stop chain is unchanged; the tooltip carries the per-output detail and the
        // stop bound the shell uses for "stopping…".
        Text {
            id: outputLifecycle
            Layout.maximumWidth: Theme.scaled(250)
            visible: !root.diagnostics && root.outputLine !== ""
            text: root.outputLine
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Outputs: %1").arg(root.outputLine)
            Accessible.description: root.outputTooltip
            FerrousToolTip {
                text: root.outputTooltip
                shown: outputHover.hovered && root.outputTooltip !== ""
            }

            HoverHandler { id: outputHover }
        }

        Item { Layout.fillWidth: true }

        // Stream health glance (docs/wip/ui-parity/STREAM-HEALTH.md): loudness,
        // dropped frames, stream bitrate/state and the active encoder in the
        // trailing group, next to the engine/fps chips rather than replacing
        // them. One Tab stop; activating it opens Stats. The row hides below
        // 900 px so the bar's existing items keep their room instead of clipping;
        // updateHealthDemand() withdraws its loudness demand on the same change.
        StreamHealth {
            id: streamHealth
            visible: Window.width >= Theme.scaled(900)
            Layout.maximumWidth: Theme.scaled(250)
            Layout.minimumWidth: Theme.scaled(150)
            onActivated: root.statsRequested()
        }

        // Last engine action: faint, fades 5 s after it arrives.
        Text {
            id: lastAction
            Layout.maximumWidth: 360
            visible: opacity > 0 && !root.diagnostics
            opacity: root.lastActionShown ? 1 : 0
            text: root.lastActionText
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
            Accessible.ignored: true

            Behavior on opacity {
                NumberAnimation { duration: Theme.reduceMotion ? 0 : 240 }
            }
        }

        // ------------------------------------------------- diagnostics detail
        // One eliding line with the full text in a tooltip. The old design put
        // 13 separate items with 7 hard width clamps here, which clipped its
        // own last item at 1440 px; a single elided line cannot clip.
        Text {
            visible: root.diagnostics
            Layout.fillWidth: false
            Layout.maximumWidth: 560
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
            FerrousToolTip {
                text: parent.text
                shown: detailHover.hovered && parent.text !== ""
                hoverDelay: 300
            }

            HoverHandler { id: detailHover }
        }

        FerrousButton {
            visible: root.diagnostics
            text: qsTr("Re-scan")
            compact: true
            implicitHeight: Theme.controlSm
            onClicked: engineBridge.probe()
        }

        // ------------------------------------------------------ product line
        Text {
            visible: !root.diagnostics
            text: root.nativeFallback
                  ? (previewBridge.active ? qsTr("preview: native child")
                                          : qsTr("preview off"))
                  : (sharedPreview.active && sharedPreview.fps > 0.5
                     ? sharedPreview.fps.toFixed(0) + " fps" : "")
            // "60 fps" keeps its unit; the name spells it out for NVDA.
            Accessible.role: Accessible.StaticText
            Accessible.name: sharedPreview.active && sharedPreview.fps > 0.5
                             ? qsTr("Preview %1 frames per second")
                               .arg(sharedPreview.fps.toFixed(0))
                             : text
            // `.fps{color:var(--accent2)}`
            color: (root.nativeFallback ? previewBridge.active : sharedPreview.active)
                   ? Theme.accent2 : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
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
            iconName: "info"
            implicitHeight: Theme.scaled(20)
            implicitWidth: Theme.scaled(20)
            radius: Theme.radius3
            Accessible.name: qsTr("Diagnostics")
            FerrousToolTip {
                text: root.diagnostics ? qsTr("Hide diagnostics")
                                               : qsTr("Show diagnostics")
                shown: diagnosticsHover.hovered
            }
            onClicked: root.diagnosticsRequested()

            HoverHandler { id: diagnosticsHover }
        }
    }

    FerrousToolTip {
        text: engineBridge.detail
        shown: engineHover.hovered && engineBridge.detail !== ""
    }
}
