import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Controls dock: the four engine outputs (record, stream, replay, virtual
// camera) on the FFI output ABI.
//
// Contract (see crates/ferrous-ffi/README.md "Outputs"):
//   * a start returns FERROUS_OK when it is *queued*, not when the output is
//     open, so every card shows STARTING/STOPPING until an output event or the
//     4 Hz snapshot confirms the transition;
//   * a stop issued while a start is still running is queued by the FFI, so the
//     stop button stays available while a card is pending;
//   * the stream session document is never echoed back. Custom credentials use
//     a masked key field and the C++ bridge builds/wipes the JSON; the preset
//     picker sends `{}` (saved settings). Keys are never logged.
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

                        ComboBox {
                            id: sessionCombo
                            Layout.fillWidth: true
                            implicitHeight: 24
                            leftPadding: 8
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            model: ["Saved stream settings", "Custom server + key"]
                            currentIndex: root.sessionPreset
                            onActivated: root.sessionPreset = currentIndex

                            background: Rectangle {
                                color: Theme.surface
                                radius: Theme.radiusSm
                                border.width: 1
                                border.color: Theme.border
                            }

                            contentItem: Text {
                                text: sessionCombo.displayText
                                color: Theme.text
                                font: sessionCombo.font
                                elide: Text.ElideRight
                                verticalAlignment: Text.AlignVCenter
                            }
                        }
                    }

                    TextField {
                        id: serverField
                        Layout.fillWidth: true
                        visible: root.sessionPreset === 1
                        implicitHeight: 24
                        placeholderText: "rtmp://ingest.example/live"
                        Accessible.name: qsTr("Stream server URL")
                        Accessible.description: qsTr("Sent to the engine only; never logged")
                        color: Theme.text
                        placeholderTextColor: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        background: Rectangle {
                            color: Theme.surface
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: serverField.activeFocus ? Theme.accent : Theme.border
                        }
                    }

                    TextField {
                        id: keyField
                        Layout.fillWidth: true
                        visible: root.sessionPreset === 1
                        implicitHeight: 24
                        placeholderText: "Stream key (masked)"
                        echoMode: TextInput.Password
                        passwordCharacter: "•"
                        Accessible.name: qsTr("Stream key")
                        Accessible.description: qsTr("Sent to the engine only; never logged")
                        color: Theme.text
                        placeholderTextColor: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        background: Rectangle {
                            color: Theme.surface
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: keyField.activeFocus ? Theme.accent : Theme.border
                        }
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
