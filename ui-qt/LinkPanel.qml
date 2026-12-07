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
// overrides it: an errored receiver is "Error" and one with no session is
// "Disconnected", whatever its last window scored.
//
// Style: docs/mockups/ui-data-docks.html §2. A wide dock gets the sender and
// receiver tables with per-mille columns; a narrow (300 px default) dock gets
// the same numbers as a wrapped metric grid, because a nine-column table in a
// 300 px tab would only clip. Health is the worst of loss, late and decode p95,
// so a non-healthy row tints its numbers amber; red stays on air/destructive.
Rectangle {
    id: root

    // ------------------------------------------------------- bitrate history
    // The mockup's sender column is "bitrate over the last 60 s", and a
    // sparkline needs samples: this panel keeps its own 60-sample ring, one
    // sample per second while the dock is on screen. Nothing is invented —
    // with no sample there is no bar, and the tooltip says so.
    property var bitrateHistory: []
    // The newest bitrate string, published by the first sender's delegate (a
    // QAbstractListModel row is not readable from QML outside a delegate).
    property string lastBitrate: ""
    readonly property int sparkBarCount: 20

    function pushSample(text) {
        const value = parseFloat(String(text).replace(/[^0-9.]/g, ""))
        if (!isFinite(value) || value <= 0)
            return
        const next = root.bitrateHistory.slice(Math.max(0, root.bitrateHistory.length - 59))
        next.push(value)
        root.bitrateHistory = next
    }

    readonly property real sparkPeak: {
        let peak = 0
        for (let i = 0; i < root.bitrateHistory.length; ++i) {
            if (root.bitrateHistory[i] > peak)
                peak = root.bitrateHistory[i]
        }
        return peak
    }

    // 0..1 for bar `bar` of the bars currently drawn; the newest sample is the
    // rightmost bar, so a filling ring grows leftwards.
    function sparkHeight(bar, bars) {
        const samples = root.bitrateHistory
        if (samples.length === 0 || bars <= 0 || root.sparkPeak <= 0)
            return 0
        const per = samples.length / bars
        const start = Math.floor(bar * per)
        const end = Math.max(start + 1, Math.floor((bar + 1) * per))
        let peak = 0
        for (let s = start; s < end && s < samples.length; ++s) {
            if (samples[s] > peak)
                peak = samples[s]
        }
        return Math.max(0.08, Math.min(1, peak / root.sparkPeak))
    }

    function sparkSamples() {
        return Math.min(root.sparkBarCount, root.bitrateHistory.length)
    }

    function sparkTip() {
        if (root.bitrateHistory.length === 0)
            return qsTr("No bitrate sample yet; the sparkline fills at 1 Hz.")
        return qsTr("Bitrate over the last %1 s (%2 samples)")
        .arg(root.bitrateHistory.length).arg(root.bitrateHistory.length)
    }

    // ------------------------------------------------------------ dock state
    // The ApplicationWindow that hosts the dock. A floating KDDW window has no
    // shared GlassBackdrop, so the panel falls back to the opaque Theme.panel
    // fill there instead of a translucent film over a white window.
    property var hostWindow: null
    readonly property bool detached: hostWindow !== null && root.window !== hostWindow

    // Dock chrome: the KDDW title bar is this dock's single 30 px header
    // (mockup `.dockh`); Float/Close are its own keys. The rail's link summary
    // fact is dropped and the dock registers no header actions, so there is no
    // second row. `dockActive` stays the current-tab marker.
    property bool dockActive: false
    signal dockCommand(string command)
    signal openSettingsRequested()

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: detached ? Theme.panel : Theme.panelFill
    radius: 0
    border.width: 0

    // The table needs ~700 px before its columns stop eliding every cell. The
    // default dock is 300 px; the float in the verify run is 720. The threshold
    // reads the panel width, not the scroll area's: a scrollbar appearing must
    // not flip the layout back and forth.
    readonly property bool wide: root.width >= 700

    function healthColor(health) {
        if (health === "ok")
            return Theme.ok
        if (health === "warn")
            return Theme.warn
        if (health === "error")
            return Theme.warn
        // A failing link needs a decision, not a red alarm: red is reserved for
        // on-air and destructive actions (docs/mockups/README.md, "Colour").
        if (health === "bad")
            return Theme.warn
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

    // One sample per second while the dock is on screen with a live sender.
    // Hidden (the default for this dock) it does not tick.
    Timer {
        interval: 1000
        repeat: true
        running: root.visible && statsBridge.linkSenderCount > 0 && root.lastBitrate !== ""
        onTriggered: root.pushSample(root.lastBitrate)
    }

    // A sender that stops removes its row, so its history goes with it: the
    // sparkline never shows bars for a link that is gone.
    Connections {
        target: statsBridge
        function onLinkChanged() {
            if (statsBridge.linkSenderCount === 0 && root.bitrateHistory.length > 0) {
                root.bitrateHistory = []
                root.lastBitrate = ""
            }
        }
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1.0
    }

    component Rule: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.dividerWidth
        color: Theme.lineSoft
    }

    component StatusChip: Rectangle {
        id: chip
        property string text: ""
        property color tone: Theme.faint

        implicitWidth: chipText.implicitWidth + Theme.space3
        implicitHeight: Theme.scaled(16)
        radius: Theme.pill(height)
        color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.12)
        border.width: 1
        border.color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.38)

        Text {
            id: chipText
            anchors.centerIn: parent
            text: chip.text
            color: chip.tone
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
        }
    }

    // Table header cell: micro tracked mono, right-aligned numbers.
    component HeadCell: Text {
        property bool rightAlign: true

        horizontalAlignment: rightAlign ? Text.AlignRight : Text.AlignLeft
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 0.5
        elide: Text.ElideRight
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        ScrollView {
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Link senders and receivers")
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
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("SENDING")
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            text: root.senderCountText()
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    // Wide: the mockup's sender table.
                    RowLayout {
                        Layout.fillWidth: true
                        Layout.topMargin: Theme.space1
                        visible: root.wide && statsBridge.linkSenderCount > 0
                        spacing: Theme.space2

                        // The header's lead cell is the row's 6 px state dot
                        // plus the same 4 px gap — 10 px here put SENDER 4 px
                        // right of the name column (pixel audit #5).
                        Item { Layout.preferredWidth: 6 }
                        HeadCell {
                            Layout.fillWidth: true
                            rightAlign: false
                            text: qsTr("SENDER")
                        }
                        HeadCell {
                            Layout.preferredWidth: 96
                            rightAlign: false
                            text: qsTr("TARGET")
                        }
                        HeadCell {
                            Layout.preferredWidth: 104
                            rightAlign: false
                            text: qsTr("CODEC")
                        }
                        HeadCell {
                            Layout.preferredWidth: 84
                            text: qsTr("BITRATE")
                        }
                        HeadCell {
                            Layout.preferredWidth: 52
                            text: qsTr("CLIENTS")
                        }
                        HeadCell {
                            Layout.preferredWidth: 60
                            text: qsTr("DROPPED")
                        }
                        HeadCell {
                            Layout.preferredWidth: 54
                            text: qsTr("LAST 60 S")
                        }
                    }

                    Repeater {
                        model: statsBridge.linkSenders

                        delegate: ColumnLayout {
                            id: senderRow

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
                            required property int index

                            Layout.fillWidth: true
                            spacing: 0

                            // The sparkline reads the first sender's bitrate;
                            // a delegate is the only place a model row is
                            // readable (QAbstractListModel, no getter).
                            Component.onCompleted: {
                                if (senderRow.index === 0)
                                    root.lastBitrate = senderRow.bitrate
                            }
                            onBitrateChanged: {
                                if (senderRow.index === 0)
                                    root.lastBitrate = senderRow.bitrate
                            }

                            RowLayout {
                                Layout.fillWidth: true
                                Layout.preferredHeight: Theme.rowTable
                                spacing: Theme.space2

                                Rectangle {
                                    Layout.preferredWidth: 6
                                    Layout.preferredHeight: 6
                                    radius: 3
                                    color: senderRow.senderActive ? Theme.ok : Theme.faint
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    Text {
                                        Layout.fillWidth: true
                                        text: senderRow.senderName
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontTable
                                        font.weight: Font.DemiBold
                                        elide: Text.ElideRight
                                    }

                                    StatusChip {
                                        text: senderRow.senderState
                                        tone: senderRow.senderActive ? Theme.ok : Theme.faint
                                    }
                                }

                                Text {
                                    Layout.preferredWidth: 96
                                    visible: root.wide
                                    text: senderRow.target
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 104
                                    visible: root.wide
                                    text: senderRow.codec
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 84
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide
                                    text: senderRow.bitrate
                                    color: Theme.text
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 52
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide
                                    text: senderRow.clients
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }

                                Text {
                                    Layout.preferredWidth: 60
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide
                                    text: senderRow.dropped
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }

                                // 54 × 13 bitrate sparkline, the mockup's
                                // "last 60 s" column.
                                Item {
                                    Layout.preferredWidth: 54
                                    Layout.preferredHeight: 13
                                    visible: root.wide
                                    Accessible.role: Accessible.StaticText
                                    Accessible.name: qsTr("Bitrate, last 60 s")
                                    Accessible.description: root.sparkTip()

                                    Rectangle {
                                        anchors.fill: parent
                                        color: "transparent"

                                        Row {
                                            anchors.right: parent.right
                                            anchors.bottom: parent.bottom
                                            spacing: 0.7

                                            Repeater {
                                                model: root.sparkSamples()

                                                Rectangle {
                                                    required property int index

                                                    width: 2
                                                    height: Math.max(1, Math.round(
                                                                      root.sparkHeight(index,
                                                                                       root.sparkSamples())
                                                                      * 13))
                                                    radius: 1
                                                    color: Qt.rgba(Theme.accent2.r,
                                                                   Theme.accent2.g,
                                                                   Theme.accent2.b, 0.55)
                                                }
                                            }
                                        }

                                        HoverHandler { id: sparkHover }
                                    }

                                    FerrousToolTip {
                                        text: root.sparkTip()
                                        shown: sparkHover.hovered
                                        hoverDelay: 300
                                    }
                                }
                            }

                            // Narrow: the same fields as one wrapped mono line.
                            Text {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 6
                                visible: !root.wide
                                text: senderRow.target + " · " + senderRow.codec
                                      + " · " + senderRow.fps + " · " + senderRow.bitrate
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 6
                                text: (root.wide
                                       ? senderRow.endpoint
                                       : senderRow.clients + " · " + senderRow.dropped
                                         + " · " + senderRow.skipped + " · "
                                         + senderRow.endpoint)
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Rule { Layout.topMargin: 2 }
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
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }
                }

                // -------------------------------------------------- receivers
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("RECEIVING")
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            text: root.receiverCountText()
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    // Wide: the per-mille table header. Columns line up with the
                    // rows because every fixed width below is the same one.
                    RowLayout {
                        Layout.fillWidth: true
                        Layout.topMargin: Theme.space1
                        visible: root.wide && statsBridge.linkReceiverCount > 0
                        spacing: Theme.space2

                        Item { Layout.preferredWidth: 6 }
                        HeadCell {
                            Layout.preferredWidth: 170
                            rightAlign: false
                            text: qsTr("RECEIVER")
                        }
                        HeadCell {
                            Layout.preferredWidth: 56
                            text: qsTr("DECODE p50")
                        }
                        HeadCell {
                            Layout.preferredWidth: 56
                            text: qsTr("DECODE p95")
                        }
                        HeadCell {
                            Layout.preferredWidth: 48
                            text: qsTr("LOST ‰")
                        }
                        HeadCell {
                            Layout.preferredWidth: 48
                            text: qsTr("LATE ‰")
                        }
                        HeadCell {
                            Layout.preferredWidth: 52
                            text: qsTr("REORDER")
                        }
                        HeadCell {
                            Layout.preferredWidth: 56
                            text: qsTr("WINDOW")
                        }
                        Item { Layout.fillWidth: true }
                        HeadCell {
                            Layout.preferredWidth: 56
                            text: qsTr("SAMPLES")
                        }
                        Item { Layout.preferredWidth: 56 }
                    }

                    Repeater {
                        model: statsBridge.linkReceivers

                        delegate: ColumnLayout {
                            id: receiverRow

                            required property string receiverId
                            required property string receiverName
                            required property string sender
                            required property string health
                            required property string healthText
                            required property bool hasData
                            required property int samples
                            required property int lossPermille
                            required property int latePermille
                            required property real decodeP50
                            required property real decodeP95
                            required property int reordered
                            required property real windowMs
                            required property real jitterP95
                            required property string stateText
                            required property string receiverState
                            required property string errorText
                            required property string rateText

                            Layout.fillWidth: true
                            spacing: 0

                            // Numbers are the health rule's own inputs: tint the
                            // group when the worst of them is not healthy.
                            readonly property color metricColor: receiverRow.hasData
                                && receiverRow.health !== "ok" ? Theme.warn : Theme.text

                            property var metrics: [
                                { label: qsTr("DECODE p50"), value: receiverRow.decodeP50.toFixed(2) + " ms" },
                                { label: qsTr("DECODE p95"), value: receiverRow.decodeP95.toFixed(2) + " ms" },
                                { label: qsTr("JITTER p95"), value: receiverRow.jitterP95.toFixed(1) + " ms" },
                                { label: qsTr("LOST"), value: receiverRow.lossPermille + " ‰" },
                                { label: qsTr("LATE"), value: receiverRow.latePermille + " ‰" },
                                { label: qsTr("REORDER"), value: "" + receiverRow.reordered },
                                { label: qsTr("WINDOW"), value: (receiverRow.windowMs / 1000).toFixed(2) + " s" },
                                { label: qsTr("SAMPLES"), value: "" + receiverRow.samples }
                            ]

                            RowLayout {
                                Layout.fillWidth: true
                                // 38 px pitch, the mockup's receiver row: an
                                // 11 px name over a 9 px state line plus the
                                // padding the two-line cell needs. The old
                                // 22 px table row squeezed it to 27 px.
                                Layout.preferredHeight: Theme.scaled(38)
                                spacing: Theme.space2

                                Rectangle {
                                    Layout.preferredWidth: 6
                                    Layout.preferredHeight: 6
                                    radius: 3
                                    color: root.healthColor(receiverRow.health)
                                }

                                ColumnLayout {
                                    Layout.preferredWidth: root.wide ? 170 : -1
                                    Layout.fillWidth: !root.wide
                                    spacing: 0

                                    RowLayout {
                                        Layout.fillWidth: true
                                        spacing: Theme.space2

                                        Text {
                                            Layout.fillWidth: true
                                            text: receiverRow.receiverName
                                            color: Theme.text
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            font.weight: Font.DemiBold
                                            elide: Text.ElideRight
                                        }

                                        StatusChip {
                                            text: receiverRow.healthText
                                            tone: root.healthColor(receiverRow.health)
                                        }
                                    }

                                    Text {
                                        Layout.fillWidth: true
                                        text: receiverRow.stateText
                                              + (receiverRow.stateText !== ""
                                                 && receiverRow.sender !== ""
                                                 ? " · " + receiverRow.sender : "")
                                              + (receiverRow.receiverState === "live"
                                                 && receiverRow.rateText !== "—"
                                                 ? " · " + receiverRow.rateText : "")
                                        color: receiverRow.receiverState === "live"
                                               ? Theme.ok
                                               : receiverRow.receiverState === "error"
                                                 ? Theme.warn : Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }
                                }

                                // Wide numeric cells.
                                Text {
                                    Layout.preferredWidth: 56
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide && receiverRow.hasData
                                    text: receiverRow.decodeP50.toFixed(2)
                                    color: receiverRow.metricColor
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }
                                Text {
                                    Layout.preferredWidth: 56
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide && receiverRow.hasData
                                    text: receiverRow.decodeP95.toFixed(1)
                                    color: receiverRow.metricColor
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }
                                Text {
                                    Layout.preferredWidth: 48
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide && receiverRow.hasData
                                    text: "" + receiverRow.lossPermille
                                    color: receiverRow.metricColor
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }
                                Text {
                                    Layout.preferredWidth: 48
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide && receiverRow.hasData
                                    text: "" + receiverRow.latePermille
                                    color: receiverRow.metricColor
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }
                                Text {
                                    Layout.preferredWidth: 52
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide && receiverRow.hasData
                                    text: "" + receiverRow.reordered
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }

                                Text {
                                    Layout.fillWidth: true
                                    visible: root.wide && !receiverRow.hasData
                                    text: receiverRow.receiverState === "live"
                                          ? qsTr("no data — connected, waiting for frames")
                                          : qsTr("no data — last window unavailable")
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    font.italic: true
                                    elide: Text.ElideRight
                                }

                                Item {
                                    Layout.fillWidth: true
                                    visible: root.wide && receiverRow.hasData
                                }

                                Text {
                                    Layout.preferredWidth: 56
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide && receiverRow.hasData
                                    text: (receiverRow.windowMs / 1000).toFixed(2) + " s"
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }

                                Text {
                                    Layout.preferredWidth: 56
                                    horizontalAlignment: Text.AlignRight
                                    visible: root.wide
                                    text: "" + receiverRow.samples
                                    color: receiverRow.hasData ? Theme.muted : Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontTable
                                }

                                FerrousButton {
                                    text: qsTr("Reset")
                                    compact: true
                                    // Same width as the header's trailing spacer,
                                    // so SAMPLES header and value share an edge.
                                    Layout.preferredWidth: 56
                                    implicitHeight: Theme.controlSm
                                    Accessible.name: qsTr("Reset the quality window for %1")
                                                    .arg(receiverRow.receiverName)
                                    FerrousToolTip {
                                        text: qsTr("Clear this receiver's measurement window; "
                                                           + "the receiver keeps running")
                                        shown: parent.hovered
                                    }
                                    onClicked: statsBridge.resetLinkQuality(
                                                   receiverRow.receiverId,
                                                   receiverRow.receiverName)
                                }
                            }

                            // Narrow: the same numbers as wrapped metric cells.
                            GridLayout {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 6
                                Layout.topMargin: Theme.space1
                                columns: root.width >= 420 ? 4 : 2
                                columnSpacing: Theme.space3
                                rowSpacing: Theme.space2
                                visible: !root.wide && receiverRow.hasData
                                opacity: receiverRow.receiverState === "live" ? 1 : 0.55

                                Repeater {
                                    model: receiverRow.metrics

                                    delegate: ColumnLayout {
                                        required property var modelData
                                        Layout.fillWidth: true
                                        spacing: 0

                                        Text {
                                            Layout.fillWidth: true
                                            text: modelData.label
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            font.letterSpacing: 0.4
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            text: modelData.value
                                            color: receiverRow.metricColor
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            elide: Text.ElideRight
                                        }
                                    }
                                }
                            }

                            // The receiver's own error text, amber (never red: red is
                            // on-air/destructive).
                            Text {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 6
                                visible: receiverRow.receiverState === "error"
                                         && receiverRow.errorText !== ""
                                text: receiverRow.errorText
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                            }

                            Text {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 6
                                visible: receiverRow.receiverState === "offline"
                                text: qsTr("No connection to the sender. The receiver retries "
                                           + "every 2 s; the numbers above are its last window.")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                            }

                            // No samples is a state, not a zero row.
                            Text {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 6
                                visible: !receiverRow.hasData
                                         && receiverRow.receiverState === "live"
                                         && !root.wide
                                text: qsTr("No data — waiting for frames (0 samples in "
                                           + "the measurement window).")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                            }

                            Rule { Layout.topMargin: 2 }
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
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }

                    // The reset outcome, inline under the rows it applies to —
                    // it used to sit in the footer prose, a screen away from the
                    // button. Amber only when it failed; a success is quiet.
                    Text {
                        Layout.fillWidth: true
                        visible: statsBridge.lastLinkResetText !== ""
                        text: statsBridge.lastLinkResetText
                        color: statsBridge.lastLinkResetText.indexOf("failed") >= 0
                               ? Theme.warn : Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                // ------------------------------------------------- empty state
                // The mockup's one solid empty block is the "Not connected" cell;
                // no sender and no receiver is this panel's connection state.
                FerrousEmptyState {
                    Layout.fillWidth: true
                    Layout.preferredHeight: Math.max(240, scroll.availableHeight
                                                     - Theme.space6)
                    visible: statsBridge.linkSenderCount === 0
                             && statsBridge.linkReceiverCount === 0
                    solidFrame: true
                    glyph: "\uE71B"          // FerrousEmptyState maps this to "link"
                    title: qsTr("Ferrous Link is idle")
                    body: qsTr("No Link sender or receiver is running. Enable a Link "
                               + "output in Settings, or add a Link receiver source to "
                               + "another scene.")
                    primaryText: qsTr("Open Settings")
                    onPrimaryClicked: root.openSettingsRequested()
                }

                // --------------------------------------------------- legend
                // One 9 px legend footer instead of five prose paragraphs
                // (pixel audit #5). The bridge's full health sentence stays on
                // the row's tooltip, so no threshold is re-typed here.
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: statsBridge.linkSenderCount > 0
                             || statsBridge.linkReceiverCount > 0
                    spacing: Theme.space1

                    Rule {}

                    Flow {
                        Layout.fillWidth: true
                        Layout.topMargin: Theme.space1
                        spacing: Theme.space3

                        Row {
                            spacing: Theme.space1

                            Item {
                                width: 5
                                height: 9

                                Rectangle {
                                    anchors.centerIn: parent
                                    width: 5
                                    height: 5
                                    radius: 3
                                    color: Theme.ok
                                }
                            }

                            Text {
                                text: qsTr("healthy")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        Row {
                            spacing: Theme.space1

                            Item {
                                width: 5
                                height: 9

                                Rectangle {
                                    anchors.centerIn: parent
                                    width: 5
                                    height: 5
                                    radius: 3
                                    color: Theme.warn
                                }
                            }

                            Text {
                                text: qsTr("degraded")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        Row {
                            spacing: Theme.space1

                            Item {
                                width: 5
                                height: 9

                                Rectangle {
                                    anchors.centerIn: parent
                                    width: 5
                                    height: 5
                                    radius: 3
                                    color: Theme.live
                                }
                            }

                            Text {
                                text: qsTr("failing")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        Text {
                            text: qsTr("\u2030 of frames, not %")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        Text {
                            text: qsTr("0 samples = no data")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        Text {
                            text: qsTr("reset clears the window only")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }

                        HoverHandler { id: legendHover }
                    }

                    FerrousToolTip {
                        text: statsBridge.linkHealthThresholdsText
                        shown: legendHover.hovered
                        hoverDelay: 300
                    }
                }
            }
        }
    }
}
