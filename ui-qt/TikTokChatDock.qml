import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// TikTok LIVE Chat dock: the public room feed as an event stream — comments,
// gifts, follows, likes, joins, shares and viewers — plus the six folded room
// numbers.
//
// Refreshed against docs/mockups/ui-tiktok.html (§2): six live stats in one
// strip, rows by kind with a 20 px kind chip, gift counts as a gem pill, 13 px
// message text, and moderation on the row (copy, hide that sender) instead of a
// dialog. Rows come from `tiktokChat`, a bounded QAbstractListModel fed by
// TikTokBridge from FT_TIKTOK_EVENT_ROOM; the newest row is at the bottom and
// the oldest rows drop off after 400.
//
// Nothing here filters server-side: "hide" mutes a sender in this dock for this
// session and says how many are hidden, so the room is untouched.
//
// Closed by default; open it from View → TikTok LIVE Chat. Connecting needs a
// public @handle (the signed-in account's handle is filled in by default).
Rectangle {
    id: root

    readonly property int kindCount: tiktokChat.count

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    // The bridge's kind → glyph map, kept for anything that reads it.
    function glyph(kind) {
        switch (kind) {
        case "gift": return "\uD83C\uDF81"
        case "follow": return "\u2605"
        case "like": return "\u2665"
        case "join": return "\u2192"
        case "share": return "\u21AA"
        case "viewers": return "\u25C9"
        case "error": return "!"
        default: return "\u00B7"
        }
    }

    // The bridge's kind → colour map, kept verbatim. Every row tint below reads
    // it, so a kind is coloured in exactly one place.
    function tint(kind) {
        switch (kind) {
        case "gift": return Theme.accent2
        case "follow": return Theme.ok
        case "like": return Theme.live
        case "viewers": return Theme.accent
        case "error": return Theme.warn
        case "system": return Theme.faint
        default: return Theme.muted
        }
    }

    // ------------------------------------------------------------ dock state
    // Panel-local only (not part of the public surface): the follow switch, the
    // senders hidden in this session, and the words for each chat status.
    QtObject {
        id: room

        property bool following: true
        property bool giftsOnly: false
        property var mutedUsers: ({})

        readonly property int mutedCount: Object.keys(mutedUsers).length
        readonly property bool live: tiktokBridge.chatStatus === 3
        readonly property bool connecting: tiktokBridge.chatStatus === 2

        readonly property string chip:
            live ? qsTr("\u25CF live")
            : tiktokBridge.chatStatus === 5 ? qsTr("room feed problem")
            : tiktokBridge.chatStatus === 4 ? qsTr("reconnecting")
            : tiktokBridge.chatStatus === 2 ? qsTr("connecting")
            : tiktokBridge.chatStatus === 1 ? qsTr("waiting for the LIVE")
            : qsTr("not live")

        readonly property color chipTone:
            tiktokBridge.chatStatus === 5 ? Theme.warn
            : live ? Theme.live
            : tiktokBridge.chatStatus === 0 ? Theme.muted
            : Theme.accent

        readonly property bool chipFilled: live

        readonly property string emptyTitle:
            tiktokBridge.chatStatus === 0 ? qsTr("Chat opens with the LIVE")
            : tiktokBridge.chatStatus === 1 ? qsTr("Waiting for the LIVE to start")
            : tiktokBridge.chatStatus === 2 ? qsTr("Connecting to the room\u2026")
            : tiktokBridge.chatStatus === 4 ? qsTr("Reconnecting\u2026")
            : tiktokBridge.chatStatus === 5 ? qsTr("Room feed problem")
            : qsTr("Connected")

        readonly property string emptyBody:
            tiktokBridge.chatStatus === 0
                ? qsTr("Comments, gifts and follows appear here once you are on air. Enter a public @handle above to watch a room.")
            : tiktokBridge.chatStatus === 5
                ? (tiktokBridge.chatProblem.length > 0 ? tiktokBridge.chatProblem
                                                       : tiktokBridge.chatStatusText)
            : tiktokBridge.chatStatus === 3
                ? qsTr("Nothing has happened in the room yet.")
            : tiktokBridge.chatStatusText

        readonly property string emptyAction:
            tiktokBridge.chatStatus === 0 && tiktokBridge.username.length > 0
                ? qsTr("Watch @") + tiktokBridge.username
            : tiktokBridge.chatStatus === 5
              && (tiktokBridge.watching.length > 0 || handleField.text.length > 0)
                ? qsTr("Retry")
            : ""

        function isMuted(user, nickname) {
            const key = user !== "" ? user : nickname
            return key !== "" && mutedUsers[key] === true
        }

        function mute(user, nickname) {
            const key = user !== "" ? user : nickname
            if (key === "")
                return
            let next = Object.assign({}, mutedUsers)
            next[key] = true
            mutedUsers = next
        }

        function unmuteAll() {
            mutedUsers = ({})
        }

        // One or two characters for the 20 px kind chip. The mockup's C/G/J/F/L.
        function chipLetter(kind) {
            switch (kind) {
            case "chat": return "C"
            case "gift": return "G"
            case "join": return "J"
            case "follow": return "F"
            case "like": return "L"
            case "share": return "S"
            case "viewers": return "V"
            case "error": return "!"
            default: return "\u00B7"
            }
        }

        function handle(user, nickname) {
            if (user !== "")
                return "@" + user
            if (nickname !== "")
                return nickname
            return ""
        }

        // 742, 1.2k, 18.4k — the same compacting as the LIVE dock's tiles.
        function compact(value) {
            const n = Number(value)
            if (!(n > 0))
                return "0"
            if (n >= 1000000)
                return trimOne(n / 1000000) + "m"
            if (n >= 1000)
                return trimOne(n / 1000) + "k"
            return "" + Math.round(n)
        }

        function trimOne(x) {
            const s = x.toFixed(1)
            return s.substring(s.length - 2) === ".0" ? s.substring(0, s.length - 2) : s
        }

        // Row and footer "Copy" both go through one off-screen TextEdit: QML has
        // no clipboard object, and TextEdit.copy() is the only copy path.
        function copyText(text) {
            if (text === "")
                return
            copyBuffer.text = text
            copyBuffer.selectAll()
            copyBuffer.copy()
        }

        function copyFeed() {
            const lines = []
            for (let i = 0; i < tiktokChat.count; ++i)
                lines.push(tiktokChat.summaryAt(i))
            copyText(lines.join("\n"))
        }

        // A row title is who did it, plus what they sent when that is the point.
        function rowTitle(kind, user, nickname, gift, count, kindLabel) {
            const who = handle(user, nickname)
            if (kind === "gift") {
                const sent = gift !== "" ? count + "\u00d7 " + gift : qsTr("a gift")
                return who !== "" ? who + " \u00b7 " + sent : sent
            }
            if (kind === "viewers")
                return qsTr("Viewers")
            if (kind === "join")
                return who !== "" ? who : qsTr("A viewer")
            if (who !== "")
                return who
            return kindLabel !== "" ? kindLabel : qsTr("Room")
        }

        // The second line. The bridge already writes a full sentence in
        // `summary`; the structured fields let a row say the same thing without
        // repeating the handle twice.
        function rowText(kind, text, summary, count, total, gift, diamonds) {
            if (kind === "chat")
                return text !== "" ? text : summary
            if (kind === "join")
                return qsTr("joined")
            if (kind === "follow")
                return qsTr("followed")
            if (kind === "share")
                return qsTr("shared the LIVE")
            if (kind === "like")
                return qsTr("liked \u00d7%1 \u00b7 %2 total").arg(room.compact(count)).arg(room.compact(total))
            if (kind === "viewers")
                return qsTr("%1 watching \u00b7 %2 total").arg(room.compact(count)).arg(room.compact(total))
            if (kind === "gift") {
                let sentence = qsTr("sent %1\u00d7 %2").arg(room.compact(count))
                        .arg(gift !== "" ? gift : qsTr("a gift"))
                if (diamonds > 0)
                    sentence += qsTr(" \u00b7 %1 diamonds").arg(room.compact(count * diamonds))
                return text !== "" ? text : sentence
            }
            return summary
        }
    }

    // ---------------------------------------------------------------- pieces
    // 20 px pill for every state label (chip radius = h / 2).
    component Pill: Rectangle {
        id: pill
        property string label: ""
        property color tone: Theme.muted
        property bool filled: false

        implicitWidth: pillText.implicitWidth + Theme.space3 * 2
        // 20 px at 100 %; the label is 10 px text, so the pill follows the ramp.
        implicitHeight: Math.max(20, Theme.scaled(20))
        radius: Theme.pill(implicitHeight)
        color: pill.filled ? pill.tone : Qt.rgba(pill.tone.r, pill.tone.g, pill.tone.b, 0.10)
        border.width: pill.filled ? 0 : Theme.borderWidth
        border.color: Qt.rgba(pill.tone.r, pill.tone.g, pill.tone.b, 0.45)

        Text {
            id: pillText
            anchors.centerIn: parent
            text: pill.label
            color: pill.filled ? Theme.accentInk : pill.tone
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            font.letterSpacing: 0.5
        }
    }

    component Field: FerrousField {
        Layout.fillWidth: true
        fill: Theme.mockWell
    }

    // One cell of the six-number strip: 9 px tracked key over a mono value.
    component Stat: Rectangle {
        id: stat
        property string label: ""
        property string value: "\u2014"

        Layout.fillWidth: true
        Layout.fillHeight: true
        color: Theme.panelFill

        Column {
            anchors.centerIn: parent
            spacing: Theme.space1

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: stat.value
                color: Theme.text
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontTitle
                font.weight: Font.DemiBold
            }

            Text {
                width: Math.min(implicitWidth, stat.width - Theme.space2)
                anchors.horizontalCenter: parent.horizontalCenter
                text: stat.label
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 0.7
                horizontalAlignment: Text.AlignHCenter
                elide: Text.ElideRight
            }
        }
    }

    // The gift count people actually look at: a number in a pill with a gem.
    component GemPill: Rectangle {
        id: gem
        property string value: "0"

        implicitWidth: gemRow.implicitWidth + Theme.space3 * 2
        // 22 px at 100 %; the value is text, so the pill follows the ramp.
        implicitHeight: Math.max(22, Theme.scaled(22))
        radius: Theme.pill(implicitHeight)
        color: Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.16)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.40)

        Row {
            id: gemRow
            anchors.centerIn: parent
            spacing: Theme.space2

            Text {
                text: "\u25C6"
                color: Theme.accent2
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
            }

            Text {
                text: gem.value
                color: Theme.text
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontBody
                font.weight: Font.DemiBold
            }
        }
    }

    // Row and footer "Copy" both go through one off-screen TextEdit: QML has no
    // clipboard object, and TextEdit.copy() is the shell's only copy path.
    TextEdit {
        id: copyBuffer
        visible: false
        width: 0
        height: 0
    }

    // ------------------------------------------------------------------ frame
    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // The KDDW title bar is this dock's single 30 px header (mockup
        // `.dockh`): it carries Float/Close, the rail's row-count/handle fact is
        // dropped, and there are no header actions.

        // ------------------------------------------------------- six numbers
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 50
            color: Theme.line

            RowLayout {
                anchors.fill: parent
                spacing: Theme.borderWidth

                Stat { label: qsTr("WATCHING"); value: room.live ? room.compact(tiktokBridge.viewers) : "\u2014" }
                Stat { label: qsTr("PEAK"); value: room.live ? room.compact(tiktokBridge.peakViewers) : "\u2014" }
                Stat { label: qsTr("LIKES"); value: room.live ? room.compact(tiktokBridge.likes) : "\u2014" }
                Stat { label: qsTr("DIAMONDS"); value: room.live ? room.compact(tiktokBridge.diamonds) : "\u2014" }
                Stat { label: qsTr("FOLLOWS"); value: room.live ? room.compact(tiktokBridge.follows) : "\u2014" }
                Stat { label: qsTr("GIFTS"); value: room.live ? room.compact(tiktokBridge.gifts) : "\u2014" }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space4
            Layout.topMargin: Theme.space3
            Layout.bottomMargin: Theme.space3
            spacing: Theme.space3

            // ------------------------------------------------- feed header
            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Pill {
                    Layout.alignment: Qt.AlignVCenter
                    label: room.chip
                    tone: room.chipTone
                    filled: room.chipFilled
                }

                Item { Layout.fillWidth: true }

                Pill {
                    Layout.alignment: Qt.AlignVCenter
                    visible: tiktokBridge.droppedEvents > 0
                    label: qsTr("%1 dropped").arg(tiktokBridge.droppedEvents)
                    tone: Theme.warn
                }

                // The filter's own state, said out loud next to the live chip.
                Pill {
                    Layout.alignment: Qt.AlignVCenter
                    visible: room.giftsOnly
                    label: qsTr("gifts only")
                    tone: Theme.accent2
                }
            }

            // ---------------------------------------------------- connect row
            // The mockup's searchrow: the handle, then "gifts only". The
            // toggle filters the local feed and says how many rows it hides;
            // it never asks the server for a different room.
            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Field {
                    id: handleField
                    placeholderText: qsTr("@handle")
                    text: tiktokBridge.watching.length > 0 ? tiktokBridge.watching
                                                           : tiktokBridge.username
                    onAccepted: tiktokBridge.connectChat(text)
                }

                FerrousButton {
                    text: tiktokBridge.chatStatus === 0 ? qsTr("Watch") : qsTr("Reconnect")
                    compact: true
                    accent: tiktokBridge.chatStatus === 0
                    onClicked: tiktokBridge.connectChat(handleField.text)
                }

                FerrousButton {
                    text: qsTr("Stop")
                    compact: true
                    visible: tiktokBridge.chatStatus !== 0
                    onClicked: tiktokBridge.disconnectChat()
                }

                FerrousButton {
                    id: giftsOnlyButton
                    text: qsTr("gifts only")
                    compact: true
                    checkable: true
                    checked: room.giftsOnly
                    selected: room.giftsOnly
                    Accessible.name: qsTr("Show only gift rows")
                    Accessible.description: room.giftsOnly
                                            ? qsTr("On: comments, joins, follows and likes are hidden")
                                            : qsTr("Off: every row is shown")
                    FerrousToolTip {
                        text: qsTr("Filter the local feed to gifts; the room is untouched")
                        shown: parent.hovered
                    }
                    onClicked: room.giftsOnly = checked
                }
            }

            // ----------------------------------------------------------- feed
            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                radius: Theme.radiusSm
                color: Theme.bg
                border.width: 1
                border.color: Theme.line
                clip: true

                ListView {
                    id: feed
                    anchors.fill: parent
                    anchors.margins: Theme.space1
                    model: tiktokChat
                    boundsBehavior: Flickable.StopAtBounds
                    flickableDirection: Flickable.VerticalFlick
                    clip: true
                    spacing: 0
                    ScrollBar.vertical: ScrollBar { }

                    // Newest row at the bottom: follow the feed like a chat
                    // overlay unless the reader paused it.
                    onCountChanged: if (room.following && count > 0) positionViewAtEnd()

                    delegate: Item {
                        id: row

                        required property string kind
                        required property string kindLabel
                        required property string user
                        required property string nickname
                        required property string text
                        required property string gift
                        required property string summary
                        required property int count
                        required property double total
                        required property int diamonds

                        readonly property bool giftRow: kind === "gift"
                        readonly property bool errorRow: kind === "error"
                        readonly property bool muted: room.isMuted(user, nickname)
                        readonly property color tone: root.tint(kind)

                        width: feed.width
                        // 60 px pitch: a 57 px row plus the mockup's 3 px gap,
                        // built in so a hidden row takes exactly no space. A
                        // ListView lays out by height, so `visible` alone would
                        // leave a 60 px hole where a filtered row used to be.
                        // The pitch follows the text size: the row holds two text
                        // lines (13 px each at 100 %), so a fixed 60 px clipped
                        // them at 200 %.
                        readonly property int rowPitch: Math.max(60, Theme.scaled(60))
                        height: visible ? rowPitch : 0
                        visible: !muted && (!room.giftsOnly || giftRow)

                        HoverHandler { id: rowHover }

                        Rectangle {
                            id: surface
                            width: parent.width
                            height: row.rowPitch - 3
                            radius: Theme.radiusSm
                            color: (row.giftRow || row.errorRow)
                                   ? Qt.rgba(row.tone.r, row.tone.g, row.tone.b, 0.10)
                                   : rowHover.hovered ? Theme.surface : "transparent"
                            border.width: (row.giftRow || row.errorRow) ? Theme.borderWidth : 0
                            border.color: Qt.rgba(row.tone.r, row.tone.g, row.tone.b, 0.28)
                        }

                        RowLayout {
                            anchors.fill: surface
                            anchors.leftMargin: Theme.space3
                            anchors.rightMargin: Theme.space3
                            anchors.topMargin: Theme.space3
                            anchors.bottomMargin: Theme.space3
                            spacing: Theme.space3

                            // 20 px kind chip, the mockup's C/G/J/F/L.
                            Rectangle {
                                Layout.alignment: Qt.AlignTop
                                implicitWidth: Math.max(20, Theme.scaled(20))
                                implicitHeight: Math.max(20, Theme.scaled(20))
                                radius: Theme.radiusControl
                                color: Qt.rgba(row.tone.r, row.tone.g, row.tone.b, 0.20)

                                Text {
                                    anchors.centerIn: parent
                                    text: room.chipLetter(row.kind)
                                    color: row.tone
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMeta
                                    font.weight: Font.DemiBold
                                }
                            }

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignVCenter
                                spacing: 0

                                Text {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: Math.max(18, Theme.scaled(18))
                                    text: room.rowTitle(row.kind, row.user, row.nickname,
                                                         row.gift, row.count, row.kindLabel)
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTitle
                                    font.weight: Font.DemiBold
                                    elide: Text.ElideRight
                                    verticalAlignment: Text.AlignVCenter
                                    textFormat: Text.PlainText
                                }

                                // The message itself: 13 px, one line, elided
                                // rather than wrapped so the 60 px pitch holds.
                                Text {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: Math.max(20, Theme.scaled(20))
                                    text: room.rowText(row.kind, row.text, row.summary, row.count,
                                                        row.total, row.gift, row.diamonds)
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTitle
                                    elide: Text.ElideRight
                                    verticalAlignment: Text.AlignVCenter
                                    textFormat: Text.PlainText
                                }
                            }

                            Item {
                                Layout.alignment: Qt.AlignTop
                                implicitWidth: Math.max(metaText.implicitWidth, gemPill.implicitWidth)
                                implicitHeight: Math.max(22, Theme.scaled(22))

                                Text {
                                    id: metaText
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    visible: !rowHover.hovered
                                             && !(row.giftRow && row.diamonds > 0)
                                    text: row.kindLabel
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                GemPill {
                                    id: gemPill
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    visible: row.giftRow && row.diamonds > 0 && !rowHover.hovered
                                    value: room.compact(row.count * row.diamonds)
                                }
                            }
                        }

                        // Moderation on the row: no menu, no dialog. Hide is a
                        // session-local mute and says so in the footer.
                        Row {
                            anchors.right: surface.right
                            anchors.top: surface.top
                            anchors.rightMargin: Theme.space3
                            anchors.topMargin: Theme.space3
                            spacing: Theme.space2
                            visible: rowHover.hovered

                            FerrousButton {
                                text: qsTr("Copy")
                                compact: true
                                implicitHeight: Theme.controlSm
                                Accessible.name: qsTr("Copy this row")
                                onClicked: room.copyText(row.summary)
                            }

                            FerrousButton {
                                text: qsTr("Hide")
                                compact: true
                                implicitHeight: Theme.controlSm
                                enabled: row.user !== "" || row.nickname !== ""
                                Accessible.name: qsTr("Hide this sender")
                                Accessible.description: qsTr("Hides every row from this sender in this dock")
                                onClicked: room.mute(row.user, row.nickname)
                            }
                        }
                    }
                }

                FerrousEmptyState {
                    anchors.fill: parent
                    visible: feed.count === 0
                    glyph: "\uE8BD"                     // MDL2 message: no sheet name, stays text
                    title: room.emptyTitle
                    body: room.emptyBody
                    primaryText: room.emptyAction
                    busy: room.connecting
                    onPrimaryClicked: {
                        if (tiktokBridge.chatStatus === 5) {
                            tiktokBridge.connectChat(tiktokBridge.watching.length > 0
                                                     ? tiktokBridge.watching : handleField.text)
                        } else {
                            tiktokBridge.connectChat(tiktokBridge.username)
                        }
                    }
                }
            }

            // --------------------------------------------------------- problem
            Rectangle {
                Layout.fillWidth: true
                visible: tiktokBridge.chatProblem.length > 0 && feed.count > 0
                implicitHeight: problemLayout.implicitHeight + Theme.space3 * 2
                radius: Theme.radiusSm
                color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.08)
                border.width: Theme.borderWidth
                border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.40)

                RowLayout {
                    id: problemLayout
                    anchors.fill: parent
                    anchors.margins: Theme.space3
                    spacing: Theme.space3

                    Icon {
                        Layout.alignment: Qt.AlignTop
                        name: "warning"                 // sheet: triangle + exclamation
                        size: Theme.iconSm
                        color: Theme.warn
                        tinted: true
                    }

                    Text {
                        Layout.fillWidth: true
                        text: tiktokBridge.chatProblem
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        textFormat: Text.PlainText
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }

                    FerrousButton {
                        text: qsTr("Reconnect")
                        compact: true
                        onClicked: tiktokBridge.connectChat(handleField.text)
                    }
                }
            }

            // ---------------------------------------------------- moderation
            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                FerrousButton {
                    text: room.following ? qsTr("Pause") : qsTr("Resume")
                    compact: true
                    selected: !room.following
                    Accessible.name: room.following ? qsTr("Pause following new rows")
                                                    : qsTr("Resume following new rows")
                    FerrousToolTip {
                        text: qsTr("Stop the list from jumping to new rows")
                        shown: parent.hovered
                    }
                    onClicked: room.following = !room.following
                }

                FerrousButton {
                    text: qsTr("Copy")
                    compact: true
                    enabled: tiktokChat.count > 0
                    Accessible.name: qsTr("Copy the feed")
                    onClicked: room.copyFeed()
                }

                FerrousButton {
                    text: qsTr("Clear")
                    compact: true
                    enabled: tiktokChat.count > 0
                    Accessible.name: qsTr("Clear the feed")
                    onClicked: tiktokChat.clear()
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    visible: room.mutedCount > 0
                    text: qsTr("%1 hidden").arg(room.mutedCount)
                    compact: true
                    Accessible.name: qsTr("Show hidden senders again")
                    FerrousToolTip {
                        text: qsTr("Show every sender again")
                        shown: parent.hovered
                    }
                    onClicked: room.unmuteAll()
                }
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("newest at the bottom \u00b7 bounded to %1").arg(tiktokChat.maxRows)
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }
    }

    Connections {
        target: tiktokBridge
        function onSnapshotChanged() {
            if (!handleField.activeFocus && tiktokBridge.watching.length > 0
                    && handleField.text !== tiktokBridge.watching)
                handleField.text = tiktokBridge.watching
        }
    }
}
