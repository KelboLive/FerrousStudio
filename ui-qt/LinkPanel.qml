import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Ferrous Link dock (`link`), closed by default beside Stats.
//
// Senders are the `link` entries of `ferrous_outputs_get_json` (1 Hz, the same
// snapshot the Stats table shows) joined with the saved `settings.links` values
// for target/codec/fps. Receivers are the additive `role:"receiver"` entries of
// the same array: the engine appends one per *running* receiver, so a hidden or
// stopped source simply removes its row; this panel never keeps stale zeros.
//
// The units are the engine's own (ferrous-link LinkQuality):
//   * loss_permille / late_permille are per mille (‰), not percent;
//   * samples == 0 means NO DATA ("waiting for frames"), not a perfect link;
//   * window_ms is the real span the 300-frame window covers, and decode times
//     are "no data" when `decodes == 0`.
// Health is good/warn/poor from loss, late and decode p95, and the live state
// overrides it: an errored receiver is "Error" (amber) and one with no session
// is "Disconnected", whatever its last window scored. The bands are printed at
// the bottom and documented in ui-qt/README.md.
//
// The window above survives a disconnect, so it cannot answer "is this link up":
// each receiver entry also carries the live state (`connected`, `error`, `fps`,
// `kbps`, `rtt_ms`, `latency_ms`, dropped counters). The card says
// "Connected" / "Disconnected" / "Error" first and dims the window when the
// link is down. An error is amber (warn); red stays on-air/destructive.
Rectangle {
    id: root

    // The ApplicationWindow that hosts the dock. A floating KDDW window has no
    // shared GlassBackdrop, so the panel falls back to the opaque Theme.panel
    // fill there instead of a translucent film over a white window.
    property var hostWindow: null
    readonly property bool detached: hostWindow !== null && root.window !== hostWindow

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)
    signal openSettingsRequested()

    color: detached ? Theme.panel : Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    function healthColor(health) {
        if (health === "ok")
            return Theme.ok
        if (health === "warn")
            return Theme.warn
        if (health === "error")
            return Theme.warn
        if (health === "bad")
            return Theme.live
        return Theme.faint
    }

    function senderCountText() {
        const count = statsBridge.linkSenderCount
        return count === 1 ? qsTr("1 sender") : qsTr("%1 senders").arg(count)
    }

    function receiverCountText() {
        const count = statsBridge.linkReceiverCount
        return count === 1 ? qsTr("1 receiver") : qsTr("%1 receivers").arg(count)
    }

    // Re-read the saved link settings when the dock opens (one settings read,
    // not a timer). The runtime numbers keep the 1 Hz outputs cadence.
    onVisibleChanged: {
        if (visible)
            statsBridge.refreshLinkSettings()
    }

    Component.onCompleted: statsBridge.refreshLinkSettings()

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        DockRail {
            Layout.fillWidth: true
            active: root.dockActive
            label: qsTr("Ferrous Link")
            detail: statsBridge.linkSummaryText
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ScrollView {
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Link senders")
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
            id: scroll
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space4
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: scroll.availableWidth
                spacing: Theme.space4

                // ---------------------------------------------------- senders
                RowLayout {
                    Layout.fillWidth: true
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0
                    spacing: Theme.space3

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("Senders")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontBody
                        font.weight: Font.DemiBold
                    }

                    Text {
                        text: root.senderCountText()
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }
                }

                Repeater {
                    model: statsBridge.linkSenders

                    delegate: Rectangle {
                        id: senderCard

                        required property string senderId
                        required property string senderName
                        required property string endpoint
                        required property string target
                        required property string codec
                        required property string fps
                        required property string bitrate
                        required property string clients
                        required property string dropped
                        required property string skipped
                        required property string senderState
                        required property bool senderActive

                        Layout.fillWidth: true
                        implicitHeight: senderBody.implicitHeight + Theme.space3 * 2
                        color: Theme.surface
                        radius: Theme.radiusControl
                        border.width: Theme.borderWidth
                        border.color: senderActive ? Theme.accentDim : Theme.lineSoft

                        ColumnLayout {
                            id: senderBody
                            anchors.fill: parent
                            anchors.margins: Theme.space3
                            spacing: Theme.space1

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space2

                                Rectangle {
                                    Layout.preferredWidth: 6
                                    Layout.preferredHeight: 6
                                    radius: 3
                                    color: senderCard.senderActive ? Theme.ok : Theme.faint
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: senderCard.senderName
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    font.weight: Font.DemiBold
                                    elide: Text.ElideRight
                                }

                                Text {
                                    text: senderCard.senderState
                                    color: senderCard.senderActive ? Theme.ok : Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    font.weight: Font.DemiBold
                                    font.letterSpacing: 0.8
                                }
                            }

                            Text {
                                Layout.fillWidth: true
                                text: senderCard.target + " · " + senderCard.codec
                                      + " · " + senderCard.fps + " · " + senderCard.bitrate
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                            }

                            Text {
                                Layout.fillWidth: true
                                text: senderCard.clients + " · " + senderCard.dropped
                                      + " · " + senderCard.skipped + " · "
                                      + senderCard.endpoint
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }
                    }
                }

                Text {
                    Layout.fillWidth: true
                    visible: statsBridge.linkSenderCount === 0
                             && statsBridge.linkReceiverCount > 0
                    text: qsTr("No senders are running. Receivers can still be listed below.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                }

                // -------------------------------------------------- receivers
                RowLayout {
                    Layout.fillWidth: true
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0
                    spacing: Theme.space3

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("Receivers")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontBody
                        font.weight: Font.DemiBold
                    }

                    Text {
                        text: root.receiverCountText()
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }
                }

                Repeater {
                    model: statsBridge.linkReceivers

                    delegate: Rectangle {
                        id: receiverCard

                        required property string receiverId
                        required property string receiverName
                        required property string sender
                        required property string health
                        required property string healthText
                        required property bool hasData
                        required property string jitterText
                        required property string ratesText
                        required property string decodeText
                        required property string windowText
                        required property string receiverState
                        required property string stateText
                        required property string errorText
                        required property string rateText

                        Layout.fillWidth: true
                        implicitHeight: receiverBody.implicitHeight + Theme.space3 * 2
                        color: Theme.surface
                        radius: Theme.radiusControl
                        border.width: Theme.borderWidth
                        border.color: receiverCard.hasData
                                      || receiverCard.receiverState !== "live"
                                      ? root.healthColor(receiverCard.health)
                                      : Theme.lineSoft

                        ColumnLayout {
                            id: receiverBody
                            anchors.fill: parent
                            anchors.margins: Theme.space3
                            spacing: Theme.space2

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space2

                                Rectangle {
                                    Layout.preferredWidth: 6
                                    Layout.preferredHeight: 6
                                    radius: 3
                                    color: root.healthColor(receiverCard.health)
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: receiverCard.receiverName
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    font.weight: Font.DemiBold
                                    elide: Text.ElideRight
                                }

                                // A pill, not a saturated fill: health is a
                                // status, the Reset button is the action.
                                Rectangle {
                                    implicitWidth: healthLabel.implicitWidth
                                                  + Theme.space3
                                    implicitHeight: 18
                                    radius: Theme.pill(height)
                                    color: Qt.rgba(root.healthColor(receiverCard.health).r,
                                                   root.healthColor(receiverCard.health).g,
                                                   root.healthColor(receiverCard.health).b,
                                                   receiverCard.hasData ? 0.16 : 0.08)

                                    Text {
                                        id: healthLabel
                                        anchors.centerIn: parent
                                        text: receiverCard.healthText
                                        color: root.healthColor(receiverCard.health)
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        font.weight: Font.DemiBold
                                    }
                                }

                                FerrousButton {
                                    text: qsTr("Reset")
                                    compact: true
                                    implicitHeight: Theme.controlSm
                                    Accessible.name: qsTr("Reset the quality window for %1")
                                                    .arg(receiverCard.receiverName)
                                    ToolTip.visible: hovered
                                    ToolTip.text: qsTr("Clear this receiver's measurement window; "
                                                       + "the receiver keeps running")
                                    ToolTip.delay: 400
                                    onClicked: statsBridge.resetLinkQuality(
                                                   receiverCard.receiverId,
                                                   receiverCard.receiverName)
                                }
                            }

                            Text {
                                Layout.fillWidth: true
                                text: qsTr("source %1 · sender %2")
                                      .arg(receiverCard.receiverId)
                                      .arg(receiverCard.sender)
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                            }

                            // Live state first, rates next: the quality rows below can
                            // be the last window of a link that dropped ten minutes ago.
                            Text {
                                Layout.fillWidth: true
                                text: receiverCard.receiverState === "live"
                                      && receiverCard.rateText !== "—"
                                      ? receiverCard.stateText + " · " + receiverCard.rateText
                                      : receiverCard.stateText
                                color: receiverCard.receiverState === "live"
                                       ? Theme.ok
                                       : receiverCard.receiverState === "error"
                                         ? Theme.warn
                                         : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontBody
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                            }

                            // The receiver's own error text, amber (never red: red is
                            // on-air/destructive).
                            Text {
                                Layout.fillWidth: true
                                visible: receiverCard.receiverState === "error"
                                         && receiverCard.errorText !== ""
                                text: receiverCard.errorText
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: receiverCard.receiverState === "offline"
                                text: qsTr("No connection to the sender. The receiver retries "
                                           + "every 2 s; the numbers below are its last window.")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                            }

                            // No samples is a state, not a zero row.
                            Text {
                                Layout.fillWidth: true
                                visible: !receiverCard.hasData
                                         && receiverCard.receiverState === "live"
                                text: qsTr("No data — waiting for frames (0 samples in "
                                           + "the measurement window).")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                            }

                            GridLayout {
                                Layout.fillWidth: true
                                visible: receiverCard.hasData
                                // Stale numbers must look stale: a dead link keeps its
                                // last window until it reconnects.
                                opacity: receiverCard.receiverState === "live" ? 1 : 0.55
                                columns: 2
                                columnSpacing: Theme.space4
                                rowSpacing: Theme.space1

                                Text {
                                    Layout.preferredWidth: 76
                                    text: qsTr("Jitter")
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: receiverCard.jitterText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 76
                                    text: qsTr("Loss / late")
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: receiverCard.ratesText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 76
                                    text: qsTr("Decode")
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: receiverCard.decodeText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 76
                                    text: qsTr("Window")
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: receiverCard.windowText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                    elide: Text.ElideRight
                                }
                            }
                        }
                    }
                }

                Text {
                    Layout.fillWidth: true
                    visible: statsBridge.linkReceiverCount === 0
                             && statsBridge.linkSenderCount > 0
                    text: qsTr("No running receivers. A receiver row appears while its "
                               + "Link source is running; a disconnected receiver stays "
                               + "listed and says so.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                }

                // ------------------------------------------------- empty state
                FerrousEmptyState {
                    Layout.fillWidth: true
                    Layout.preferredHeight: Math.max(240, scroll.availableHeight
                                                     - Theme.space6)
                    visible: statsBridge.linkSenderCount === 0
                             && statsBridge.linkReceiverCount === 0
                    glyph: "\uE71B"          // MDL2 link glyph
                    title: qsTr("Ferrous Link is idle")
                    body: qsTr("No Link sender or receiver is running. Enable a Link "
                               + "output in Settings, or add a Link receiver source to "
                               + "another scene.")
                    primaryText: qsTr("Open Settings")
                    onPrimaryClicked: root.openSettingsRequested()
                }

                // -------------------------------------------------- semantics
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0
                    spacing: Theme.space2

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("Rates are per mille (‰) of frames in the measured "
                                   + "window, not percentages. Samples 0 means no data: "
                                   + "the link has not measured a window yet, which is "
                                   + "not the same as a perfect link.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("Reset clears the quality window only. The receiver "
                                   + "keeps running and its lifetime frame counters are "
                                   + "untouched.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        text: statsBridge.linkHealthThresholdsText
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: statsBridge.lastLinkResetText !== ""
                        text: statsBridge.lastLinkResetText
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("A receiver's live state (connected, error, fps, kbps, "
                                   + "RTT, latency) comes from the running receiver. Its last "
                                   + "quality window survives a disconnect, so the card dims "
                                   + "those numbers while the link is down.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }
                }

                Text {
                    Layout.fillWidth: true
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0
                    text: qsTr("Sender codec and fps come from the saved Link settings; "
                               + "the runtime snapshot carries counters, the receiver's "
                               + "live state and its quality window.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                }
            }
        }
    }
}
