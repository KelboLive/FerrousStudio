import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// TikTok LIVE dock: Streamlabs sign-in, the room title/category/mature settings
// and Go Live / Cancel / End Live. The headless service lives behind
// `tiktokBridge` (ferrous_tiktok_ffi.dll); this panel never touches the RTMP
// key. When the DLL is absent the dock says so and the rest of the shell keeps
// working.
//
// Closed by default in the KDDW layout; open it from View → TikTok LIVE dock.
Rectangle {
    id: root

    readonly property bool available: tiktokBridge.available
    readonly property bool ready: tiktokBridge.signedIn && tiktokBridge.canBeLive
    readonly property bool busy: tiktokBridge.startPending || tiktokBridge.signingIn
                                 || tiktokBridge.accountState === 2 /* checking */
    readonly property bool canGoLive: ready && !tiktokBridge.live
                                      && !tiktokBridge.startPending

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    component Field: TextField {
        id: control

        Layout.fillWidth: true
        Layout.preferredHeight: 26
        color: Theme.text
        placeholderTextColor: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontTable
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

    component Toggle: FerrousButton {
        checkable: true
        compact: true
        implicitWidth: 46
        text: checked ? "On" : "Off"
    }

    function openLogin() {
        if (tiktokBridge.loginUrl.length > 0)
            Qt.openUrlExternally(tiktokBridge.loginUrl)
    }

    // ------------------------------------------------------------ unavailable
    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3
        visible: !root.available

        Text {
            text: "TIKTOK LIVE"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            font.bold: true
            font.letterSpacing: 1.2
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: unavailableColumn.implicitHeight + 24
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: Theme.border

            ColumnLayout {
                id: unavailableColumn
                anchors.fill: parent
                anchors.margins: 12
                spacing: Theme.space3

                Text {
                    Layout.fillWidth: true
                    text: "TikTok bridge unavailable"
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTitle
                    font.bold: true
                }

                Text {
                    Layout.fillWidth: true
                    text: "The dock is disabled; the rest of the shell works as usual."
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.fillWidth: true
                    text: tiktokBridge.detail.length > 0
                          ? tiktokBridge.detail
                          : "ferrous_tiktok_ffi.dll could not be loaded."
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WrapAtWordBoundaryOrAnywhere
                    maximumLineCount: 12
                    elide: Text.ElideRight
                }
            }
        }

        Item { Layout.fillHeight: true }
    }

    // --------------------------------------------------------------- available
    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3
        visible: root.available

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                text: "TIKTOK LIVE"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                implicitWidth: accountChip.implicitWidth + 14
                height: 20
                radius: 10
                color: Theme.surface
                border.width: 1
                border.color: tiktokBridge.live ? Theme.live
                              : tiktokBridge.signedIn ? Theme.ok : Theme.border

                Row {
                    id: accountChip
                    anchors.centerIn: parent
                    spacing: Theme.space2

                    Rectangle {
                        width: 6
                        height: 6
                        radius: 3
                        color: tiktokBridge.live ? Theme.live
                               : tiktokBridge.signedIn ? Theme.ok
                               : tiktokBridge.signingIn ? Theme.warn : Theme.faint
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    Text {
                        text: tiktokBridge.signedIn
                              ? "@" + (tiktokBridge.username.length > 0
                                       ? tiktokBridge.username : "signed-in")
                              : tiktokBridge.accountStateText
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                        width: Math.min(implicitWidth, 200)
                    }
                }
            }
        }

        // ---------------------------------------------------------- sign-in card
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: signInColumn.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: tiktokBridge.needsSignIn ? Theme.border : Theme.lineSoft

            ColumnLayout {
                id: signInColumn
                anchors.fill: parent
                anchors.margins: 10
                spacing: Theme.space3

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space3

                    Text {
                        Layout.fillWidth: true
                        text: tiktokBridge.signedIn
                              ? (tiktokBridge.canBeLive
                                 ? "Signed in to Streamlabs. The room and its key are created on Go Live."
                                 : "Signed in, but this TikCode cannot create a LIVE room.")
                              : tiktokBridge.signingIn
                                ? "Finish the sign-in in your browser; this dock updates itself."
                                : tiktokBridge.accountState === 2
                                  ? "Checking the stored Streamlabs sign-in…"
                                  : "Sign in with Streamlabs to create the TikTok LIVE room."
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                    }

                    FerrousButton {
                        visible: tiktokBridge.signedIn
                        text: "Check"
                        compact: true
                        onClicked: tiktokBridge.checkAccount()
                    }

                    FerrousButton {
                        visible: tiktokBridge.signedIn
                        text: "Sign out"
                        compact: true
                        onClicked: tiktokBridge.signOut()
                    }

                    FerrousButton {
                        visible: !tiktokBridge.signedIn && !tiktokBridge.signingIn
                                 && tiktokBridge.accountState !== 2
                        text: "Sign in"
                        compact: true
                        accent: true
                        onClicked: tiktokBridge.signIn()
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    visible: tiktokBridge.signingIn && tiktokBridge.loginUrl.length > 0
                    spacing: Theme.space3

                    Field {
                        id: loginField
                        readOnly: true
                        text: tiktokBridge.loginUrl
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        onActiveFocusChanged: cursorPosition = 0
                    }

                    FerrousButton {
                        text: "Open page"
                        compact: true
                        onClicked: root.openLogin()
                    }
                }

                Text {
                    Layout.fillWidth: true
                    visible: tiktokBridge.accountError.length > 0
                    text: tiktokBridge.accountError
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.fillWidth: true
                    visible: tiktokBridge.accountState === 5 /* expired */
                    text: "The stored sign-in was rejected. Sign in again."
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                }
            }
        }

        // ----------------------------------------------------------- room setup
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: "Use TikTok for the next stream"
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            Text {
                text: "creates the room and fills the key"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
            }

            Toggle {
                id: enabledToggle
                checked: tiktokBridge.enabled
                onClicked: tiktokBridge.setEnabled(checked)
            }
        }

        Connections {
            target: tiktokBridge
            function onSettingsChanged() {
                enabledToggle.checked = tiktokBridge.enabled
                matureToggle.checked = tiktokBridge.mature
                if (!titleField.activeFocus)
                    titleField.text = tiktokBridge.title
                if (!categoryField.activeFocus)
                    categoryField.text = tiktokBridge.categoryQuery
            }
            function onSnapshotChanged() {
                if (!titleField.activeFocus)
                    titleField.text = tiktokBridge.title
                if (!categoryField.activeFocus)
                    categoryField.text = tiktokBridge.categoryQuery
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Text {
                text: "Title"
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                Layout.preferredWidth: 52
            }

            Field {
                id: titleField
                text: tiktokBridge.title
                placeholderText: "What's your LIVE about?"
                maximumLength: 120

                onEditingFinished: tiktokBridge.setTitle(text)

                Text {
                    id: titleCount
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.rightMargin: 7
                    text: titleField.text.length + " / 120"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2

            Text {
                text: "Category"
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                Layout.preferredWidth: 52
            }

            Field {
                id: categoryField
                text: tiktokBridge.categoryQuery
                placeholderText: "Search games and topics…"

                onTextEdited: {
                    categorySearchTimer.restart()
                }
                onAccepted: {
                    tiktokBridge.setCategoryQuery(text)
                    categorySearchTimer.restart()
                }
            }
        }

        Timer {
            id: categorySearchTimer
            interval: 450
            repeat: false
            onTriggered: {
                tiktokBridge.setCategoryQuery(categoryField.text)
                tiktokBridge.searchCategories(categoryField.text)
            }
        }

        Text {
            Layout.fillWidth: true
            visible: tiktokBridge.categoryId.length === 0
                   && tiktokBridge.categoryQuery.trim().length === 0
            text: "No category picked: TikTok will use \u201cOther\u201d."
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: Math.min(categoryList.contentHeight + 8, 136)
            visible: tiktokBridge.categoryCount > 0
            radius: Theme.radiusSm
            color: Theme.panel
            border.width: 1
            border.color: Theme.border
            clip: true

            ListView {
                id: categoryList
                anchors.fill: parent
                anchors.margins: 4
                model: tiktokBridge.categories
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: ScrollBar { }

                delegate: Rectangle {
                    required property var modelData
                    required property int index

                    width: categoryList.width
                    height: 24
                    radius: 5
                    color: categoryMouse.containsMouse ? Theme.hover : "transparent"

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 7
                        anchors.verticalCenter: parent.verticalCenter
                        text: "\uD83C\uDFAE  " + modelData.name
                        color: tiktokBridge.categoryId === modelData.id && modelData.id !== ""
                               ? Theme.accent : Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }

                    MouseArea {
                        id: categoryMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: {
                            tiktokBridge.setCategory(modelData.name, modelData.id)
                            categoryField.text = modelData.name
                        }
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: "Mature content  ·  18+ viewers only"
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
            }

            Toggle {
                id: matureToggle
                checked: tiktokBridge.mature
                onClicked: tiktokBridge.setMature(checked)
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            FerrousButton {
                text: tiktokBridge.startPending ? "Creating room…" : "Go Live"
                accent: true
                enabled: root.canGoLive
                Layout.fillWidth: true
                onClicked: tiktokBridge.goLive()
            }

            FerrousButton {
                visible: tiktokBridge.startPending
                text: "Cancel"
                Layout.fillWidth: true
                onClicked: tiktokBridge.cancelStart()
            }

            FerrousButton {
                visible: tiktokBridge.live
                text: "End Live"
                danger: true
                Layout.fillWidth: true
                onClicked: tiktokBridge.endLive()
            }
        }

        // --------------------------------------------------------------- status
        Text {
            Layout.fillWidth: true
            text: tiktokBridge.liveStatusText
            color: tiktokBridge.liveStatus === 4 ? Theme.warn
                   : tiktokBridge.live ? Theme.live : Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            font.bold: tiktokBridge.live
        }

        Text {
            Layout.fillWidth: true
            visible: tiktokBridge.roomId.length > 0
            text: "Room " + tiktokBridge.roomId
                  + (tiktokBridge.liveElapsedMs > 0
                     ? "  ·  " + Math.floor(tiktokBridge.liveElapsedMs / 60000) + " min"
                     : "")
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
        }

        Text {
            Layout.fillWidth: true
            visible: tiktokBridge.liveError.length > 0
            text: tiktokBridge.liveError
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Rectangle {
                width: 6
                height: 6
                radius: 3
                color: !tiktokBridge.outputWired ? Theme.warn
                       : tiktokBridge.outputActive ? Theme.ok : Theme.faint
            }

            Text {
                Layout.fillWidth: true
                text: tiktokBridge.outputStatus
                color: tiktokBridge.outputWired ? Theme.faint : Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }
        }

        Text {
            Layout.fillWidth: true
            text: tiktokBridge.lastError
            visible: tiktokBridge.lastError.length > 0
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            wrapMode: Text.WordWrap
            maximumLineCount: 3
            elide: Text.ElideRight
        }

        Item { Layout.fillHeight: true }

        Text {
            Layout.fillWidth: true
            text: "Streamlabs sign-in · session token in Windows Credential Manager"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            elide: Text.ElideRight
        }
    }
}
