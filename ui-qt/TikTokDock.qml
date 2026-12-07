import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// TikTok LIVE dock: Streamlabs sign-in, the room (title, game/topic, mature)
// and Go LIVE / Cancel / End LIVE.
//
// Refreshed against docs/mockups/ui-tiktok.html (§1): three real states instead
// of one long form — signed out explains the sign-in, ready shows the account
// and the room being built, on air replaces the form with the six numbers a
// TikTok streamer watches plus one destructive action. A failure is an inline
// note that names the bridge's own reason (docs/mockups/README.md "Honesty").
//
// The headless service lives behind `tiktokBridge` (ferrous_tiktok_ffi.dll);
// this panel never touches the RTMP key. `tiktokBridge.goLive()` asks the
// service to create the room, the bridge's `take_start_result()` hands the
// server/key straight to the engine output and wipes its own copy — the key is
// never a property, a field, a log line or a settings entry here (see the
// marked hand-off in the room form). When the DLL is absent the dock says so
// and the rest of the shell keeps working.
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

    function openLogin() {
        if (tiktokBridge.loginUrl.length > 0)
            Qt.openUrlExternally(tiktokBridge.loginUrl)
    }

    // Pick a category result by index (the category list's Return/Space path).
    function pickCategory(index) {
        const list = tiktokBridge.categories
        if (index < 0 || index >= list.length)
            return
        const entry = list[index]
        tiktokBridge.setCategory(String(entry.name), String(entry.id))
        categoryField.text = String(entry.name)
    }

    // ------------------------------------------------------------ live state
    // Panel-local reading of the bridge, so the body below is a state machine
    // instead of nested ternaries. Deliberately not part of the public surface:
    // the dock keeps exactly the members Main.qml and the verify cases know.
    QtObject {
        id: phase

        readonly property bool onAir: tiktokBridge.live
        readonly property bool starting: tiktokBridge.startPending
        readonly property bool ending: tiktokBridge.liveStatus === 3
        readonly property bool failed: tiktokBridge.liveStatus === 4
        readonly property bool signedIn: tiktokBridge.signedIn
        readonly property bool signingIn: tiktokBridge.signingIn
        readonly property bool checking: tiktokBridge.accountState === 2
        readonly property bool expired: tiktokBridge.accountState === 5
        readonly property bool accountFailed: tiktokBridge.accountState === 4

        readonly property string handle: tiktokBridge.username.length > 0
                                         ? "@" + tiktokBridge.username : ""

        // The mockup's header chip, named from the bridge's own states.
        readonly property string chip: onAir ? qsTr("\u25CF ON AIR")
                                      : ending ? qsTr("ending")
                                      : starting ? qsTr("creating room")
                                      : signedIn ? (tiktokBridge.canBeLive ? qsTr("ready")
                                                                          : qsTr("LIVE not enabled"))
                                      : expired ? qsTr("sign-in expired")
                                      : accountFailed ? qsTr("account check failed")
                                      : signingIn ? qsTr("signing in")
                                      : checking ? qsTr("checking the sign-in")
                                      : qsTr("not connected")

        readonly property color chipTone:
            onAir ? Theme.live
            : starting || expired || accountFailed ? Theme.warn
            : signedIn ? (tiktokBridge.canBeLive ? Theme.ok : Theme.warn)
            : signingIn || checking ? Theme.accent
            : Theme.muted

        // A filled chip is reserved for on air, exactly like the tally.
        readonly property bool chipFilled: onAir

        readonly property string accountName:
            signedIn ? (handle.length > 0 ? handle : qsTr("Signed in"))
            : signingIn ? qsTr("Signing in\u2026")
            : checking ? qsTr("Checking account\u2026")
            : expired ? qsTr("Sign-in expired")
            : accountFailed ? qsTr("Account check failed")
            : qsTr("No account")

        readonly property string accountDetail:
            signedIn ? (tiktokBridge.canBeLive ? qsTr("can create a LIVE room")
                                               : qsTr("this account cannot create a LIVE room"))
            : signingIn ? qsTr("finish in your browser")
            : checking ? qsTr("reading the stored Streamlabs sign-in")
            : qsTr("sign in to start a LIVE")

        readonly property string signInText:
            signingIn ? qsTr("Finish the sign-in in your browser; this dock updates itself.")
            : checking ? qsTr("Checking the stored Streamlabs sign-in\u2026")
            : expired ? qsTr("The stored sign-in was rejected. Sign in again.")
            : accountFailed ? qsTr("The account check failed. Sign in again to replace the stored token.")
            : qsTr("Sign in with Streamlabs to create the TikTok LIVE room.")

        // Never a live-looking button that cannot work (README "Honesty").
        readonly property string goLiveReason:
            signedIn ? (tiktokBridge.canBeLive ? "" : qsTr("Unavailable: this account cannot create a LIVE room."))
            : qsTr("Unavailable until you sign in.")

        readonly property string roomLine: tiktokBridge.roomId.length > 0
                                           ? qsTr("Room %1").arg(tiktokBridge.roomId)
                                           : qsTr("Room pending")

        readonly property string railLabel:
            !root.available ? qsTr("Bridge unavailable")
            : onAir ? qsTr("On air")
            : starting ? qsTr("Creating room")
            : signedIn ? (tiktokBridge.canBeLive ? qsTr("Ready") : qsTr("Signed in"))
            : qsTr("Not connected")

        readonly property string railDetail:
            onAir ? (handle.length > 0 ? handle : roomLine)
            : signedIn ? handle
            : ""

        // -------------------------------------------------------- formatting
        function pad2(v) {
            return v < 10 ? "0" + v : "" + v
        }

        // 01:12:44 — the mockup's timer, from the bridge's liveElapsedMs.
        function elapsed(ms) {
            let total = Math.floor(Number(ms) / 1000)
            if (!(total > 0))
                total = 0
            return pad2(Math.floor(total / 3600)) + ":"
                    + pad2(Math.floor((total % 3600) / 60)) + ":" + pad2(total % 60)
        }

        // One decimal only where it carries information: 742, 1.2k, 18.4k.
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

        // "—" is "no data", not zero (docs/mockups/README.md "Honesty"): the
        // folded numbers belong to a room, and there is no room until on air.
        function stat(value) {
            return onAir ? compact(value) : "\u2014"
        }

        function initials(name) {
            const s = ("" + name).replace(/^@/, "").trim()
            if (s.length === 0)
                return "?"
            const parts = s.split(/[._\-\s]+/).filter(function (part) { return part.length > 0 })
            if (parts.length >= 2)
                return (parts[0].charAt(0) + parts[1].charAt(0)).toUpperCase()
            return s.substring(0, 2).toUpperCase()
        }
    }

    // ---------------------------------------------------------------- pieces
    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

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

    // One number of an on-air room: 9 px tracked label under a mono value.
    component Metric: Rectangle {
        id: metric
        property string label: ""
        property string value: "\u2014"

        Layout.fillWidth: true
        // Kicker + value (9 px over 11 px) at 100 %; both scale, so the box does.
        implicitHeight: Math.max(40, Theme.scaled(40))
        radius: Theme.radiusSm
        color: Theme.bg
        border.width: Theme.borderWidth
        border.color: Theme.border

        Column {
            anchors.centerIn: parent
            spacing: Theme.space1

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: metric.value
                color: Theme.text
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontTitle
                font.weight: Font.DemiBold
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: metric.label
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 0.7
            }
        }
    }

    // Inline failure: the bridge's own sentence plus one meaningful action.
    component Note: Rectangle {
        id: note
        property string message: ""
        property string actionText: ""

        signal actionClicked()

        Layout.fillWidth: true
        implicitHeight: noteLayout.implicitHeight + Theme.space3 * 2
        radius: Theme.radiusSm
        color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.10)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.40)

        RowLayout {
            id: noteLayout
            anchors.fill: parent
            anchors.margins: Theme.space3
            spacing: Theme.space3

            Icon {
                Layout.alignment: Qt.AlignTop
                name: "warning"                     // sheet: triangle + exclamation
                size: Theme.iconSm
                color: Theme.live
                tinted: true
            }

            Text {
                Layout.fillWidth: true
                text: note.message
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                wrapMode: Text.WordWrap
                textFormat: Text.PlainText
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
            }

            FerrousButton {
                visible: note.actionText !== ""
                text: note.actionText
                compact: true
                onClicked: note.actionClicked()
            }
        }
    }

    // ------------------------------------------------------------------ frame
    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // The KDDW title bar is this dock's single 30 px header (mockup
        // `.dockh`): it carries Float/Close, the rail's state fact ("On air",
        // the handle) is dropped, and there are no header actions.

        // A dock can be squeezed; the body scrolls instead of clipping the
        // Go LIVE row off the bottom (docs/mockups/README.md: no clipped
        // container). The credential footnote is a footer *below* this
        // Flickable, so it can never be scrolled or clipped away.
        Flickable {
            id: scroller
            Layout.fillWidth: true
            Layout.fillHeight: true
            contentWidth: width
            contentHeight: body.y + body.implicitHeight + Theme.space4
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: ScrollBar { }

            // The body is taller than the dock at 125/150 % and at 200 % text; the
            // scroll keys need an owner, so the scroller is a named Tab stop.
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("TikTok LIVE settings")
            Keys.onPressed: function (event) {
                const page = Math.max(40, height * 0.9)
                const maxY = Math.max(0, contentHeight - height)
                if (event.key === Qt.Key_PageDown) {
                    contentY = Math.min(maxY, contentY + page)
                    event.accepted = true
                } else if (event.key === Qt.Key_PageUp) {
                    contentY = Math.max(0, contentY - page)
                    event.accepted = true
                } else if (event.key === Qt.Key_Home) {
                    contentY = 0
                    event.accepted = true
                } else if (event.key === Qt.Key_End) {
                    contentY = maxY
                    event.accepted = true
                }
            }
            ColumnLayout {
                id: body
                x: Theme.space4
                y: Theme.space3
                width: scroller.width - Theme.space4 * 2
                spacing: Theme.space3

                // ------------------------------------------------ state header
                RowLayout {
                    Layout.fillWidth: true
                    visible: root.available
                    spacing: Theme.space3

                    Pill {
                        Layout.alignment: Qt.AlignVCenter
                        label: phase.chip
                        tone: phase.chipTone
                        filled: phase.chipFilled
                    }

                    Item { Layout.fillWidth: true }

                    Text {
                        Layout.alignment: Qt.AlignVCenter
                        visible: phase.handle.length > 0 && !phase.onAir
                        text: phase.handle
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }

                // ------------------------------------------------- unavailable
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: !root.available
                    spacing: Theme.space3

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("TikTok bridge unavailable")
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTitle
                        font.weight: Font.DemiBold
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("The dock is disabled; the rest of the shell works as usual.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontBody
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingBody
                        lineHeightMode: Text.FixedHeight
                    }

                    Text {
                        Layout.fillWidth: true
                        text: tiktokBridge.detail.length > 0
                              ? tiktokBridge.detail
                              : qsTr("ferrous_tiktok_ffi.dll could not be loaded.")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WrapAtWordBoundaryOrAnywhere
                        textFormat: Text.PlainText
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }
                }

                // ------------------------------------------------------ account
                Rectangle {
                    Layout.fillWidth: true
                    // 46 px holds a 12 px name over a 9 px detail; both scale, so
                    // the card does too (200 % text clipped the detail line).
                    implicitHeight: Math.max(46, Theme.scaled(46))
                    visible: root.available && !phase.onAir
                    radius: Theme.radiusSm
                    color: Theme.surface
                    border.width: 1
                    border.color: Theme.line

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space3
                        spacing: Theme.space3

                        Rectangle {
                            implicitWidth: 26
                            implicitHeight: 26
                            radius: Theme.pill(implicitHeight)
                            color: Theme.accentSoft
                            border.width: 1
                            border.color: Theme.accentDim

                            Text {
                                anchors.centerIn: parent
                                text: phase.initials(tiktokBridge.username)
                                color: Theme.text
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMeta
                                font.weight: Font.DemiBold
                            }
                        }

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0

                            Text {
                                Layout.fillWidth: true
                                text: phase.accountName
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontBody
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                                textFormat: Text.PlainText
                            }

                            Text {
                                Layout.fillWidth: true
                                text: phase.accountDetail
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }

                        FerrousButton {
                            visible: phase.signedIn
                            text: qsTr("Check")
                            compact: true
                            Accessible.name: qsTr("Check the TikTok account")
                            Accessible.description: qsTr("Re-reads the account's live capability from TikTok.")
                            onClicked: tiktokBridge.checkAccount()
                        }

                        FerrousButton {
                            visible: phase.signedIn
                            text: qsTr("Sign out")
                            compact: true
                            Accessible.name: qsTr("Sign out of TikTok")
                            Accessible.description: qsTr("Clears the stored TikTok session; the stream "
                                                         + "output is not touched.")
                            onClicked: tiktokBridge.signOut()
                        }
                    }
                }

                // ------------------------------------------------------- sign-in
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: root.available && !phase.signedIn
                    spacing: Theme.space3

                    Text {
                        Layout.fillWidth: true
                        text: phase.signInText
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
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
                            text: qsTr("Open page")
                            compact: true
                            Accessible.name: qsTr("Open the sign-in page in the browser")
                            Accessible.description: qsTr("Opens the TikTok sign-in page; the code is "
                                                         + "entered on that page, never here.")
                            onClicked: root.openLogin()
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: !tiktokBridge.signingIn && tiktokBridge.loginUrl.length === 0
                        text: qsTr("Opens the Streamlabs sign-in page in your browser.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                    }

                    FerrousButton {
                        Layout.fillWidth: true
                        visible: !tiktokBridge.signingIn && tiktokBridge.accountState !== 2
                        text: qsTr("Sign in to TikTok")
                        accent: true
                        onClicked: tiktokBridge.signIn()
                    }
                }

                // ---------------------------------------------------------- room
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: root.available && !phase.onAir
                    spacing: Theme.space3

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space3

                        Text {
                            Layout.fillWidth: true
                            text: qsTr("LIVE title")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }

                        Text {
                            text: qsTr("%1 / 120 characters").arg(titleField.text.length)
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    Field {
                        id: titleField
                        text: tiktokBridge.title
                        placeholderText: qsTr("What's your LIVE about?")
                        maximumLength: 120

                        onEditingFinished: tiktokBridge.setTitle(text)
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space3

                        Text {
                            Layout.fillWidth: true
                            text: qsTr("Game or topic")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }

                        Text {
                            Layout.maximumWidth: 160
                            visible: tiktokBridge.categoryId.length > 0
                            text: tiktokBridge.categoryName
                            color: Theme.accent
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }
                    }

                    Field {
                        id: categoryField
                        text: tiktokBridge.categoryQuery
                        placeholderText: qsTr("Search games and topics\u2026")

                        onTextEdited: categorySearchTimer.restart()
                        onAccepted: {
                            tiktokBridge.setCategoryQuery(text)
                            categorySearchTimer.restart()
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: tiktokBridge.categoryId.length === 0
                                 && tiktokBridge.categoryQuery.trim().length === 0
                        text: qsTr("No category picked: TikTok will use \u201cOther\u201d.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    // Results sit on their own 24 px rows (README: table rows are
                    // 22-24 px, nothing below 9 px carries a value).
                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: Math.min(categoryList.contentHeight + Theme.space2 * 2, 144)
                        visible: tiktokBridge.categoryCount > 0
                        radius: Theme.radiusSm
                        color: Theme.bg
                        border.width: 1
                        border.color: Theme.line
                        clip: true

                        ListView {
                            id: categoryList
                            anchors.fill: parent
                            anchors.margins: Theme.space2
                            model: tiktokBridge.categories
                            boundsBehavior: Flickable.StopAtBounds
                            spacing: 0
                            ScrollBar.vertical: ScrollBar { }

                            // The results are a picker, so the list itself is the
                            // keyboard path: arrows move, Return/Space picks. The
                            // rows were pointer-only before.
                            activeFocusOnTab: true
                            Accessible.role: Accessible.List
                            Accessible.name: qsTr("Category results, %1")
                                             .arg(tiktokBridge.categoryCount)
                            Accessible.description: qsTr("Up and Down move, Return or Space picks "
                                                         + "the highlighted category.")
                            Keys.onDownPressed: currentIndex = Math.min(count - 1, currentIndex + 1)
                            Keys.onUpPressed: currentIndex = Math.max(0, currentIndex - 1)
                            Keys.onPressed: function (event) {
                                if (event.key === Qt.Key_Home) {
                                    currentIndex = 0
                                    event.accepted = true
                                } else if (event.key === Qt.Key_End) {
                                    currentIndex = Math.max(0, count - 1)
                                    event.accepted = true
                                }
                            }
                            Keys.onReturnPressed: root.pickCategory(currentIndex)
                            Keys.onEnterPressed: root.pickCategory(currentIndex)
                            Keys.onSpacePressed: root.pickCategory(currentIndex)

                            delegate: Rectangle {
                                required property var modelData
                                required property int index

                                width: categoryList.width
                                height: Math.max(24, Theme.scaled(24))
                                radius: Theme.radiusXs
                                color: categoryList.currentIndex === index || categoryMouse.containsMouse
                                       ? Theme.hover : "transparent"

                                Accessible.role: Accessible.ListItem
                                Accessible.name: String(modelData.name)
                                Accessible.selected: tiktokBridge.categoryId === modelData.id
                                                     && modelData.id !== ""

                                Text {
                                    anchors.left: parent.left
                                    anchors.leftMargin: Theme.space2
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: modelData.name
                                    color: tiktokBridge.categoryId === modelData.id
                                           && modelData.id !== "" ? Theme.accent : Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    elide: Text.ElideRight
                                    textFormat: Text.PlainText
                                }

                                MouseArea {
                                    id: categoryMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: {
                                        categoryList.currentIndex = index
                                        root.pickCategory(index)
                                    }
                                }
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

                    FerrousCheck {
                        id: matureCheck
                        Layout.fillWidth: true
                        checked: tiktokBridge.mature
                        text: qsTr("Mature content \u00b7 18+ viewers only")
                        onClicked: tiktokBridge.setMature(checked)
                    }

                    FerrousCheck {
                        id: enabledCheck
                        Layout.fillWidth: true
                        checked: tiktokBridge.enabled
                        text: qsTr("Use TikTok for the next stream")
                        onClicked: tiktokBridge.setEnabled(checked)
                    }

                    Text {
                        Layout.fillWidth: true
                        Layout.leftMargin: Theme.space6
                        text: qsTr("creates the room and fills the key when you go live")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: Theme.dividerWidth
                        color: Theme.lineSoft
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space3

                        // SECURE HAND-OFF (preserved from ui-qt/TikTokDock.qml:485):
                        // the dock asks the service for a room and never sees the
                        // RTMP key. goLive() creates it; the bridge's
                        // take_start_result() hands server + key straight to the
                        // engine output and wipes its own copy. This call passes no
                        // credential, and the key is not a property, a field, a log
                        // line or a tiktok.json entry in this file.
                        FerrousButton {
                            Layout.fillWidth: true
                            text: phase.starting ? qsTr("Creating room\u2026")
                                                 : qsTr("Go LIVE on TikTok")
                            accent: true
                            enabled: root.canGoLive
                            Accessible.name: qsTr("Go LIVE on TikTok")
                            Accessible.description: root.canGoLive
                                                    ? qsTr("Creates the room and hands its key straight "
                                                           + "to the encoder.")
                                                    : (phase.goLiveReason !== ""
                                                       ? qsTr("Unavailable: %1").arg(phase.goLiveReason)
                                                       : qsTr("Unavailable until the account is signed in "
                                                              + "and allowed to go live."))
                            onClicked: tiktokBridge.goLive()
                        }

                        FerrousButton {
                            visible: phase.starting
                            text: qsTr("Cancel")
                            onClicked: tiktokBridge.cancelStart()
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("The room and its key are created on Go Live. The key goes straight to the encoder and never appears here.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: phase.goLiveReason !== ""
                        text: phase.goLiveReason
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                // --------------------------------------------------------- on air
                Rectangle {
                    Layout.fillWidth: true
                    visible: root.available && phase.onAir
                    implicitHeight: liveColumn.implicitHeight + Theme.space3 * 2
                    radius: Theme.radiusSm
                    color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.06)
                    border.width: 1
                    border.color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.35)

                    ColumnLayout {
                        id: liveColumn
                        anchors.fill: parent
                        anchors.margins: Theme.space3
                        spacing: Theme.space3

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Rectangle {
                                implicitWidth: 6
                                implicitHeight: 6
                                radius: Theme.pill(implicitHeight)
                                color: Theme.live
                                Layout.alignment: Qt.AlignVCenter
                            }

                            Text {
                                text: phase.elapsed(tiktokBridge.liveElapsedMs)
                                color: Theme.text
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontHeading
                                font.weight: Font.DemiBold
                            }

                            Item { Layout.fillWidth: true }

                            Pill {
                                Layout.alignment: Qt.AlignVCenter
                                label: phase.handle.length > 0 ? phase.handle : phase.chip
                                tone: Theme.live
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Metric { label: qsTr("WATCHING"); value: phase.stat(tiktokBridge.viewers) }
                            Metric { label: qsTr("PEAK"); value: phase.stat(tiktokBridge.peakViewers) }
                            Metric { label: qsTr("LIKES"); value: phase.stat(tiktokBridge.likes) }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            Metric { label: qsTr("DIAMONDS"); value: phase.stat(tiktokBridge.diamonds) }
                            Metric { label: qsTr("FOLLOWS"); value: phase.stat(tiktokBridge.follows) }
                            Metric { label: qsTr("GIFTS"); value: phase.stat(tiktokBridge.gifts) }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space3

                            Text {
                                Layout.fillWidth: true
                                text: phase.roomLine
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                visible: phase.ending
                                text: qsTr("ending\u2026")
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }
                }

                FerrousButton {
                    Layout.fillWidth: true
                    visible: root.available && phase.onAir
                    text: phase.ending ? qsTr("Ending\u2026") : qsTr("End LIVE")
                    danger: true
                    enabled: !phase.ending
                    onClicked: tiktokBridge.endLive()
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    visible: root.available && phase.onAir
                    spacing: Theme.space2

                    Text {
                        text: qsTr("Title")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }

                    Field {
                        readOnly: true
                        text: tiktokBridge.title
                        color: Theme.muted
                    }
                }

                // ------------------------------------------------------ failures
                Note {
                    visible: root.available && tiktokBridge.accountError.length > 0
                    message: tiktokBridge.accountError
                    actionText: qsTr("Retry")
                    onActionClicked: tiktokBridge.retry()
                }

                Note {
                    visible: root.available && (phase.failed || tiktokBridge.liveError.length > 0)
                    message: tiktokBridge.liveError.length > 0 ? tiktokBridge.liveError
                                                               : tiktokBridge.liveStatusText
                    actionText: root.canGoLive ? qsTr("Try again") : ""
                    onActionClicked: tiktokBridge.goLive()
                }

                // -------------------------------------------------- status rows
                RowLayout {
                    Layout.fillWidth: true
                    visible: root.available && tiktokBridge.liveStatus !== 0
                    spacing: Theme.space2

                    Rectangle {
                        implicitWidth: 6
                        implicitHeight: 6
                        radius: Theme.pill(implicitHeight)
                        color: phase.failed ? Theme.live
                               : phase.onAir ? Theme.live
                               : phase.ending ? Theme.warn : Theme.faint
                        Layout.alignment: Qt.AlignVCenter
                    }

                    Text {
                        Layout.fillWidth: true
                        text: tiktokBridge.liveStatusText
                        color: phase.failed ? Theme.warn : phase.onAir ? Theme.live : Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        font.weight: phase.onAir ? Font.DemiBold : Font.Normal
                        elide: Text.ElideRight
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    visible: root.available
                    spacing: Theme.space2

                    Rectangle {
                        implicitWidth: 6
                        implicitHeight: 6
                        radius: Theme.pill(implicitHeight)
                        color: !tiktokBridge.outputWired ? Theme.warn
                               : tiktokBridge.outputActive ? Theme.ok : Theme.faint
                        Layout.alignment: Qt.AlignVCenter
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
                    visible: tiktokBridge.lastError.length > 0
                    text: tiktokBridge.lastError
                    color: Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                    maximumLineCount: 3
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }
            }
        }

        // The credential footnote: one 22 px dock footer that the form above
        // scrolls under. It used to be the last line inside the Flickable,
        // where a short dock could leave it half-clipped against the edge.
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.rowTable
            visible: root.available
            color: Theme.panelFill

            Rectangle {
                anchors.top: parent.top
                anchors.left: parent.left
                anchors.right: parent.right
                height: Theme.dividerWidth
                color: Theme.lineSoft
            }

            Text {
                anchors.fill: parent
                anchors.leftMargin: Theme.space4
                anchors.rightMargin: Theme.space4
                verticalAlignment: Text.AlignVCenter
                text: qsTr("Streamlabs sign-in \u00b7 session token in Windows Credential Manager")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight

                HoverHandler { id: footnoteHover }

                FerrousToolTip {
                    text: parent.text
                    shown: footnoteHover.hovered
                }
            }
        }
    }

    Connections {
        target: tiktokBridge
        function onSettingsChanged() {
            matureCheck.checked = tiktokBridge.mature
            enabledCheck.checked = tiktokBridge.enabled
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
}
