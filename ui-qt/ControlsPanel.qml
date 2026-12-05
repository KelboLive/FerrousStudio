import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Controls dock: the engine outputs (record, stream and its vertical
// destination, replay, virtual camera) on the FFI output ABI.
//
// Contract (see crates/ferrous-ffi/README.md "Outputs"):
//   * a start returns FERROUS_OK when it is *queued*, not when the output is
//     open, so every card shows STARTING/STOPPING until an output event or the
//     4 Hz snapshot confirms the transition;
//   * a stop issued while a start is still running is queued by the FFI, so the
//     stop button stays available while a card is pending;
//   * the stream session document is never echoed back. Custom credentials use
//     a masked key field and the C++ bridge builds/wipes the JSON, adding the
//     live destinations; the preset picker sends `{}` (saved settings). Keys
//     are never logged.
Rectangle {
    id: root

    // Session editor is collapsed by default; --verify opens it for the shot.
    property bool sessionExpanded: false
    // 0 = saved settings, 1 = custom server + key.
    property int sessionPreset: 0

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    component OutputCard: Rectangle {
        id: card

        property QtObject slot: null
        property bool bridgeAvailable: true
        property bool actionsEnabled: true
        // Only Record is an accent-filled primary action at rest (C08); the
        // other three outputs are neutral until they are running.
        property bool primaryAccent: false
        property string secondaryText: ""
        property bool showSecondary: false
        property bool secondaryEnabled: false

        signal primaryClicked()
        signal secondaryClicked()

        function slotState() {
            return card.slot ? card.slot.state : "idle"
        }

        function stateColor() {
            const state = card.slotState()
            if (state === "running")
                return Theme.ok
            if (state === "failed")
                return Theme.rec
            if (state === "starting" || state === "stopping")
                return Theme.warn
            return Theme.faint
        }

        function primaryLabel() {
            if (!card.slot)
                return "Start"
            if (card.slot.state === "running")
                return "Stop"
            if (card.slot.pending)
                return card.slot.stateLabel
            return "Start"
        }

        color: Theme.surface
        radius: Theme.radiusControl
        border.width: Theme.borderWidth
        border.color: card.slotState() === "running" ? Theme.accentDim : Theme.border

        implicitHeight: cardLayout.implicitHeight + Theme.space6

        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }

        ColumnLayout {
            id: cardLayout
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: Theme.space4
            spacing: Theme.space2

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Rectangle {
                    width: 6
                    height: 6
                    radius: 3
                    color: card.stateColor()
                }

                Text {
                    text: card.slot ? card.slot.title : ""
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    font.weight: Font.DemiBold
                }

                Text {
                    text: card.slot ? card.slot.stateLabel : ""
                    color: card.stateColor()
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: card.primaryLabel()
                    compact: true
                    implicitHeight: Theme.controlSm
                    implicitWidth: 74
                    accent: card.primaryAccent && card.slotState() !== "running"
                    danger: card.slotState() === "running"
                    enabled: card.bridgeAvailable && card.actionsEnabled
                             && (!card.slot || !card.slot.pending)
                    onClicked: card.primaryClicked()
                }

                FerrousButton {
                    visible: card.showSecondary
                    text: card.secondaryText
                    compact: true
                    implicitHeight: Theme.controlSm
                    enabled: card.secondaryEnabled
                    onClicked: card.secondaryClicked()
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Text {
                    Layout.fillWidth: true
                    text: card.slot ? card.slot.summary : ""
                    color: card.slot && card.slot.error !== "" ? Theme.warn : Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideRight
                }
            }

            Text {
                Layout.fillWidth: true
                visible: text !== ""
                text: card.slot && card.slot.path !== ""
                      ? card.slot.path : (card.slot ? card.slot.target : "")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideMiddle
                ToolTip.visible: cardPathHover.hovered && text !== ""
                ToolTip.text: text
                ToolTip.delay: 400

                HoverHandler { id: cardPathHover }
            }

            Text {
                Layout.fillWidth: true
                visible: card.slot && card.slot.id === "replay"
                         && card.slot.lastSavePath !== ""
                text: card.slot ? card.slot.lastSaveText : ""
                color: Theme.ok
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideMiddle
            }
        }
    }

    // A tally key: 34 × 30, fills with the output's colour when armed. This is
    // the controls dock's vertical-output key; the same size and foot as the
    // Record/Replay/Virtual camera keys in the dock's design.
    component TallyKey: AbstractButton {
        id: key

        property color tone: Theme.accent
        property bool armed: false
        // A start/stop is queued but not confirmed: ring, do not fill.
        property bool busy: false
        // An invalid configuration gets the amber treatment, never the red
        // used for a live/on-air output.
        property bool invalid: false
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

        ToolTip.visible: key.hovered
                         && (key.blockedReason !== "" || key.armed || key.busy)
        ToolTip.text: key.blockedReason !== "" ? key.blockedReason
                      : key.busy && !key.armed ? qsTr("Cancel the start")
                      : key.stopText
        ToolTip.delay: 400

        contentItem: Item {
            Text {
                anchors.centerIn: parent
                anchors.verticalCenterOffset: key.down ? 1 : 0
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
        }

        background: Rectangle {
            radius: Theme.radiusSm
            color: key.armed ? key.tone
                 : key.invalid && !key.armed ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.14)
                 : key.down ? Theme.pressed
                 : key.hovered && key.enabled ? Theme.hover
                 : Theme.surface
            border.width: key.visualFocus ? Theme.focusWidth
                        : key.busy ? Theme.focusWidth
                        : Theme.borderWidth
            border.color: key.visualFocus ? Theme.accent
                        : key.armed ? "transparent"
                        : key.invalid && !key.armed ? Theme.warn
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

    // The live settings' "Vertical" stream destination, reduced to the facts
    // this dock needs. The stream key is deliberately not copied here.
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
    // A start refused or rejected synchronously by the bridge carries its
    // reason in lastError; the row repeats it next to the disabled key.
    readonly property string verticalStartError: controlsBridge.lastError
                                                  .indexOf("stream_start:") === 0
                                                  ? controlsBridge.lastError : ""
    // The start warning names a failed destination ("partially started:
    // Vertical: no server URL"), so a live main stream does not make the
    // vertical key look live when its own destination failed.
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
        // Keep the facts the row shows; the stream key is never copied out.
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
        // Empty main server = the engine starts the destinations only. The C++
        // bridge fills the destinations map from the live settings, so the
        // Vertical destination is included (as are any other enabled ones).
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

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        DockRail {
            Layout.fillWidth: true
            active: root.dockActive
            label: !controlsBridge.available
                   ? qsTr("Outputs unavailable")
                   : controlsBridge.pendingCount > 0
                     ? qsTr("%1 pending").arg(controlsBridge.pendingCount)
                     : qsTr("Outputs")
            detail: controlsBridge.pendingCount > 0 ? "" : controlsBridge.engineState
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ScrollView {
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
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space3
            clip: true
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: parent.width
                spacing: Theme.space3

                OutputCard {
                    id: recordCard
                    Layout.fillWidth: true
                    slot: controlsBridge.record
                    bridgeAvailable: controlsBridge.available
                    primaryAccent: true
                    onPrimaryClicked: controlsBridge.record.state === "running"
                                      ? controlsBridge.stopRecord()
                                      : controlsBridge.startRecord()
                }

                OutputCard {
                    id: streamCard
                    Layout.fillWidth: true
                    slot: controlsBridge.stream
                    bridgeAvailable: controlsBridge.available
                    secondaryText: root.sessionExpanded ? "Hide" : "Session"
                    showSecondary: true
                    secondaryEnabled: true
                    onPrimaryClicked: {
                        if (controlsBridge.stream.state === "running") {
                            controlsBridge.stopStream()
                            return
                        }
                        if (root.sessionPreset === 0) {
                            controlsBridge.startStream("{}")
                        } else {
                            controlsBridge.startStreamWithCredentials(serverField.text,
                                                                      keyField.text)
                        }
                    }
                    onSecondaryClicked: root.sessionExpanded = !root.sessionExpanded
                }

                // Stream session editor. The key is a password field and is
                // never read back from the bridge (the ABI never echoes it).
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: 6
                    Layout.rightMargin: 6
                    spacing: Theme.space2
                    visible: root.sessionExpanded

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space3

                        Text {
                            text: "SESSION"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 1
                        }

                        FerrousCombo {
                            id: sessionCombo
                            Layout.fillWidth: true
                            compact: true
                            model: ["Saved stream settings", "Custom server + key"]
                            currentIndex: root.sessionPreset
                            onActivated: root.sessionPreset = currentIndex
                        }
                    }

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
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: root.sessionPreset === 1
                        text: "The key is sent to the engine only; it is not logged, "
                              + "saved in QML or echoed back by the bridge."
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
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
                                ToolTip.visible: verticalDetailHover.hovered
                                                 && (root.verticalInvalid
                                                     || root.verticalBlockedReason !== "")
                                ToolTip.text: root.verticalBlockedReason !== ""
                                              ? root.verticalBlockedReason
                                              : root.verticalDetailText
                                ToolTip.delay: 400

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

                OutputCard {
                    id: replayCard
                    Layout.fillWidth: true
                    slot: controlsBridge.replay
                    bridgeAvailable: controlsBridge.available
                    secondaryText: "Save"
                    showSecondary: true
                    secondaryEnabled: controlsBridge.replay.state === "running"
                                      && !controlsBridge.replay.pending
                    onPrimaryClicked: controlsBridge.replay.state === "running"
                                      ? controlsBridge.stopReplay()
                                      : controlsBridge.startReplay()
                    onSecondaryClicked: controlsBridge.saveReplay()
                }

                OutputCard {
                    id: vcamCard
                    Layout.fillWidth: true
                    slot: controlsBridge.vcam
                    bridgeAvailable: controlsBridge.available
                    onPrimaryClicked: controlsBridge.vcam.state === "running"
                                      ? controlsBridge.stopVcam()
                                      : controlsBridge.startVcam()
                }

                Text {
                    Layout.fillWidth: true
                    visible: controlsBridge.lastError !== ""
                    // No raw bridge JSON in the panel (C08): a failed start says
                    // what to do; the engine message is the tooltip.
                    text: controlsBridge.lastError.indexOf("stream_start:") !== -1
                          ? qsTr("Start failed — open Diagnostics")
                          : controlsBridge.lastError
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    lineHeight: 16
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                    ToolTip.visible: errorHover.hovered
                    ToolTip.text: controlsBridge.lastError
                    ToolTip.delay: 300

                    HoverHandler { id: errorHover }
                }

                Text {
                    Layout.fillWidth: true
                    visible: !controlsBridge.available
                    text: "The loaded ferrous_ffi.dll has no output entry points. "
                          + "Build it with: cargo build --release -p ferrous-ffi"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                }

                Item { Layout.fillHeight: true }
            }
        }
    }
}
