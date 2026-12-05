import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// TikTok LIVE Chat dock: the public room feed (chat, gifts, follows, likes,
// viewers) plus the folded live numbers. Rows come from `tiktokChat`, a bounded
// QAbstractListModel fed by TikTokBridge from FT_TIKTOK_EVENT_ROOM; the newest
// row is at the bottom and the oldest rows drop off after 400.
//
// Closed by default; open it from View → TikTok LIVE Chat. Connecting needs a
// public @handle (the signed-in account's handle is filled in by default).
Rectangle {
    id: root

    readonly property int kindCount: tiktokChat.count

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    component Stat: ColumnLayout {
        property string label: ""
        property string value: "0"
        property color tint: Theme.text

        spacing: 0

        Text {
            text: parent.value
            color: parent.tint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontTitle
            font.bold: true
        }

        Text {
            text: parent.label
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 0.6
        }
    }

    component Field: FerrousField {
        Layout.fillWidth: true
        fill: Theme.panel
    }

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

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                text: "TIKTOK LIVE CHAT"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                implicitWidth: chatChip.implicitWidth + 14
                height: 20
                radius: 10
                color: Theme.surface
                border.width: 1
                border.color: tiktokBridge.chatStatus === 3 ? Theme.ok
                              : tiktokBridge.chatStatus === 5 ? Theme.warn : Theme.border

                Row {
                    id: chatChip
                    anchors.centerIn: parent
                    spacing: Theme.space2

                    Rectangle {
                        width: 6
                        height: 6
                        radius: 3
                        anchors.verticalCenter: parent.verticalCenter
                        color: tiktokBridge.chatStatus === 3 ? Theme.ok
                               : tiktokBridge.chatStatus === 5 ? Theme.warn
                               : tiktokBridge.chatStatus === 0 ? Theme.faint : Theme.warn
                    }

                    Text {
                        text: tiktokBridge.chatStatusText
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                        width: Math.min(implicitWidth, 190)
                    }
                }
            }
        }

        // -------------------------------------------------------- live numbers
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 46
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: Theme.border

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                spacing: Theme.space2

                Stat {
                    Layout.fillWidth: true
                    label: "WATCHING"
                    value: tiktokBridge.viewers.toString()
                    tint: Theme.text
                }
                Stat {
                    Layout.fillWidth: true
                    label: "PEAK"
                    value: tiktokBridge.peakViewers.toString()
                    tint: Theme.muted
                }
                Stat {
                    Layout.fillWidth: true
                    label: "LIKES"
                    value: tiktokBridge.likes.toString()
                    tint: Theme.live
                }
                Stat {
                    Layout.fillWidth: true
                    label: "DIAMONDS"
                    value: tiktokBridge.diamonds.toString()
                    tint: Theme.accent2
                }
                Stat {
                    Layout.fillWidth: true
                    label: "FOLLOWS"
                    value: tiktokBridge.follows.toString()
                    tint: Theme.ok
                }
                Stat {
                    Layout.fillWidth: true
                    label: "GIFTS"
                    value: tiktokBridge.gifts.toString()
                    tint: Theme.muted
                }
            }
        }

        // ------------------------------------------------------------ connect
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Field {
                id: handleField
                placeholderText: "@handle"
                text: tiktokBridge.watching.length > 0 ? tiktokBridge.watching
                      : tiktokBridge.username
                onAccepted: tiktokBridge.connectChat(text)
            }

            FerrousButton {
                text: tiktokBridge.chatStatus === 0 ? "Watch" : "Reconnect"
                compact: true
                accent: tiktokBridge.chatStatus === 0
                onClicked: tiktokBridge.connectChat(handleField.text)
            }

            FerrousButton {
                text: "Stop"
                compact: true
                visible: tiktokBridge.chatStatus !== 0
                onClicked: tiktokBridge.disconnectChat()
            }
        }

        // --------------------------------------------------------------- feed
        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            radius: Theme.radiusSm
            color: Theme.panel
            border.width: 1
            border.color: Theme.border
            clip: true

            ListView {
                id: feed
                anchors.fill: parent
                anchors.margins: Theme.space1
                model: tiktokChat
                boundsBehavior: Flickable.StopAtBounds
                flickableDirection: Flickable.VerticalFlick
                clip: true
                spacing: Theme.space1
                ScrollBar.vertical: ScrollBar { }

                // Newest row at the bottom: follow the feed like a chat overlay.
                onCountChanged: if (count > 0) positionViewAtEnd()

                delegate: Item {
                    required property string kind
                    required property string kindLabel
                    required property string summary
                    required property int count
                    required property int diamonds

                    width: feed.width
                    height: rowLayout.implicitHeight + 8

                    // Row washes are kept faint on purpose: the message text is 13 px and must
                    // stay >= 14.5:1 on them (docs/A11Y-GAPS.md; Theme.text on the gift wash
                    // was 11.25:1 at the old 20 % accent). 4 % accent / 3 % white measure
                    // 15.04 / 14.84 (Graphite), 14.99 / 14.78 (Glass), 17.84 / 17.19 (Broadcast).
                    // A gift also keeps a 2 px leading bar, so the wash is not the only cue.
                    Rectangle {
                        anchors.fill: parent
                        color: kind === "gift" ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                         Theme.accent.b, 0.04)
                               : kind === "error" ? Qt.rgba(1, 1, 1, 0.03)
                               : "transparent"
                        radius: 4

                        Rectangle {
                            visible: kind === "gift"
                            anchors.left: parent.left
                            anchors.top: parent.top
                            anchors.bottom: parent.bottom
                            width: Theme.focusWidth
                            radius: 1
                            color: Theme.accent2
                        }
                    }

                    RowLayout {
                        id: rowLayout
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        spacing: Theme.space3

                        Text {
                            text: root.glyph(kind)
                            color: root.tint(kind)
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            Layout.alignment: Qt.AlignTop
                        }

                        Text {
                            Layout.fillWidth: true
                            text: summary
                            textFormat: Text.PlainText
                            // Message text is always full-contrast ink at 13 px (>= 14.5:1 on the
                            // panel in all three themes). The kind lives in the glyph, its tint and
                            // the row wash, never in dimmed text: system lines are italic instead of
                            // faint (5.1:1), errors keep their amber "!" glyph instead of amber
                            // text (9.8-10.1:1).
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTitle
                            font.italic: kind === "system"
                            wrapMode: Text.WordWrap
                        }

                        Text {
                            visible: kind === "gift" && diamonds > 0
                            text: "\u25C6 " + (count * diamonds)
                            color: Theme.accent2
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }
                }
            }

            ColumnLayout {
                anchors.centerIn: parent
                width: Math.min(parent.width - 40, 360)
                spacing: Theme.space3
                visible: feed.count === 0

                Text {
                    Layout.fillWidth: true
                    text: tiktokBridge.chatStatus === 0
                          ? "No room feed yet."
                          : tiktokBridge.chatStatusText
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.fillWidth: true
                    text: "Enter a public TikTok @handle and press Watch. Viewers are"
                          + " only reported while the room is live."
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }
            }
        }

        // -------------------------------------------------------------- status
        Text {
            Layout.fillWidth: true
            visible: tiktokBridge.chatProblem.length > 0
            text: tiktokBridge.chatProblem
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: tiktokChat.count + " rows · newest at the bottom · bounded to "
                      + tiktokChat.maxRows
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }

            Text {
                visible: tiktokBridge.droppedEvents > 0
                text: tiktokBridge.droppedEvents + " dropped"
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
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
