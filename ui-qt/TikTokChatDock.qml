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
            font.pixelSize: 13
            font.bold: true
        }

        Text {
            text: parent.label
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 8
            font.letterSpacing: 0.6
        }
    }

    component Field: TextField {
        id: control

        Layout.fillWidth: true
        Layout.preferredHeight: 26
        color: Theme.text
        placeholderTextColor: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: 11
        selectByMouse: true
        leftPadding: 8
        rightPadding: 8

        background: Rectangle {
            radius: Theme.radiusSm
            color: Theme.panel
            border.width: 1
            border.color: control.activeFocus ? Theme.accent : Theme.border
        }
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
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                text: "TIKTOK LIVE CHAT"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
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
                    spacing: 5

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
                        font.pixelSize: 10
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
                spacing: 4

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
            spacing: 4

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
                anchors.margins: 2
                model: tiktokChat
                boundsBehavior: Flickable.StopAtBounds
                flickableDirection: Flickable.VerticalFlick
                clip: true
                spacing: 1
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

                    Rectangle {
                        anchors.fill: parent
                        color: kind === "gift" ? Theme.accentSoft
                               : kind === "error" ? Qt.rgba(1, 1, 1, 0.04)
                               : "transparent"
                        radius: 4
                    }

                    RowLayout {
                        id: rowLayout
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        spacing: 6

                        Text {
                            text: root.glyph(kind)
                            color: root.tint(kind)
                            font.family: Theme.uiFont
                            font.pixelSize: 11
                            Layout.alignment: Qt.AlignTop
                        }

                        Text {
                            Layout.fillWidth: true
                            text: summary
                            textFormat: Text.PlainText
                            color: kind === "system" ? Theme.faint
                                   : kind === "error" ? Theme.warn : Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: 11
                            wrapMode: Text.WordWrap
                        }

                        Text {
                            visible: kind === "gift" && diamonds > 0
                            text: "\u25C6 " + (count * diamonds)
                            color: Theme.accent2
                            font.family: Theme.monoFont
                            font.pixelSize: 9
                        }
                    }
                }
            }

            ColumnLayout {
                anchors.centerIn: parent
                width: Math.min(parent.width - 40, 360)
                spacing: 6
                visible: feed.count === 0

                Text {
                    Layout.fillWidth: true
                    text: tiktokBridge.chatStatus === 0
                          ? "No room feed yet."
                          : tiktokBridge.chatStatusText
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: 12
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.fillWidth: true
                    text: "Enter a public TikTok @handle and press Watch. Viewers are"
                          + " only reported while the room is live."
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 10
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
            font.pixelSize: 10
            wrapMode: Text.WordWrap
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                Layout.fillWidth: true
                text: tiktokChat.count + " rows · newest at the bottom · bounded to "
                      + tiktokChat.maxRows
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                elide: Text.ElideRight
            }

            Text {
                visible: tiktokBridge.droppedEvents > 0
                text: tiktokBridge.droppedEvents + " dropped"
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: 9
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
