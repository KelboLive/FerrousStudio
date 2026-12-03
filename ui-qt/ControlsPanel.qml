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

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    component OutputCard: Rectangle {
        id: card

        property QtObject slot: null
        property bool bridgeAvailable: true
        property bool actionsEnabled: true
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
        radius: Theme.radiusSm
        border.width: 1
        border.color: card.slotState() === "running" ? Theme.accent : Theme.border

        implicitHeight: cardLayout.implicitHeight + 16

        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }

        ColumnLayout {
            id: cardLayout
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 8
            spacing: 3

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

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
                    font.pixelSize: 10
                    font.bold: true
                    font.letterSpacing: 0.8
                }

                Text {
                    text: card.slot ? card.slot.stateLabel : ""
                    color: card.stateColor()
                    font.family: Theme.monoFont
                    font.pixelSize: 9
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: card.primaryLabel()
                    compact: true
                    implicitHeight: 22
                    implicitWidth: 74
                    accent: card.slotState() !== "running"
                    danger: card.slotState() === "running"
                    enabled: card.bridgeAvailable && card.actionsEnabled
                             && (!card.slot || !card.slot.pending)
                    onClicked: card.primaryClicked()
                }

                FerrousButton {
                    visible: card.showSecondary
                    text: card.secondaryText
                    compact: true
                    implicitHeight: 22
                    enabled: card.secondaryEnabled
                    onClicked: card.secondaryClicked()
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                Text {
                    Layout.fillWidth: true
                    text: card.slot ? card.slot.summary : ""
                    color: card.slot && card.slot.error !== "" ? Theme.warn : Theme.muted
                    font.family: Theme.monoFont
                    font.pixelSize: 9
                    elide: Text.ElideRight
                }
            }

            Text {
                Layout.fillWidth: true
                visible: text !== ""
                text: card.slot && card.slot.path !== ""
                      ? card.slot.path : (card.slot ? card.slot.target : "")
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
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
                font.family: Theme.monoFont
                font.pixelSize: 9
                elide: Text.ElideMiddle
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                text: "CONTROLS"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                implicitWidth: outputChip.implicitWidth + 12
                height: 18
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: Theme.border

                Row {
                    id: outputChip
                    anchors.centerIn: parent
                    spacing: 5

                    Rectangle {
                        width: 5
                        height: 5
                        radius: 3
                        anchors.verticalCenter: parent.verticalCenter
                        color: !controlsBridge.available ? Theme.faint
                               : controlsBridge.pendingCount > 0 ? Theme.warn
                                                                 : Theme.ok
                    }

                    Text {
                        text: !controlsBridge.available
                              ? "NO OUTPUT FFI"
                              : controlsBridge.pendingCount > 0
                                ? controlsBridge.pendingCount + " PENDING"
                                : "4 HZ"
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: 9
                    }
                }

                ToolTip.visible: outputChipHover.hovered
                ToolTip.text: controlsBridge.detail
                ToolTip.delay: 400

                HoverHandler { id: outputChipHover }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: parent.width
                spacing: 6

                OutputCard {
                    id: recordCard
                    Layout.fillWidth: true
                    slot: controlsBridge.record
                    bridgeAvailable: controlsBridge.available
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
                    spacing: 4
                    visible: root.sessionExpanded

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        Text {
                            text: "SESSION"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: 9
                            font.letterSpacing: 1
                        }

                        ComboBox {
                            id: sessionCombo
                            Layout.fillWidth: true
                            implicitHeight: 24
                            leftPadding: 8
                            font.family: Theme.uiFont
                            font.pixelSize: 10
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
                        color: Theme.text
                        placeholderTextColor: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: 10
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
                        color: Theme.text
                        placeholderTextColor: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: 10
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
                        font.pixelSize: 9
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
                    text: controlsBridge.lastError
                    color: Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: 9
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.fillWidth: true
                    visible: !controlsBridge.available
                    text: "The loaded ferrous_ffi.dll has no output entry points. "
                          + "Build it with: cargo build --release -p ferrous-ffi"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    wrapMode: Text.WordWrap
                }

                Item { Layout.fillHeight: true }
            }
        }

        Text {
            Layout.fillWidth: true
            text: controlsBridge.statusText + " · engine " + controlsBridge.engineState
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 9
            elide: Text.ElideRight
        }
    }
}
