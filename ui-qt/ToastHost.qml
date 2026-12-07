import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Toast stack — the mockup's `.chip` family, not a dialog (owner pick, 2026-12-06):
// a 30 px pill per message, bottom centre, 420 px wide, 5 px state dot, 11 px
// sentence, optional inline UNDO and a bare dismiss glyph inside the pill.
// At most three are visible, newest at the bottom; a fourth evicts the oldest.
//
// The raw engine event key never appears as prose: Main.qml passes the event's
// message ("Settings applied"), and the key stays in the event log and the
// status bar. Kind "ok" is green and auto-dismisses after 4 s; "warn" is amber
// and stays until dismissed (an engine error is never lost to a timer). There
// is no red kind: an error that needs a decision is a banner, not a toast.
//
// Timers are one-shot and start only when a toast arrives; nothing runs while
// the stack is empty. The host reports `count` so Main.qml can keep the
// WebView2 / VST3 airspace guards honest.
Item {
    id: host

    readonly property int maxVisible: 3
    readonly property int autoDismissMs: 4000
    readonly property int count: toasts.count
    // Newest first, for the legacy single-line mirror in Main.qml (toastText).
    readonly property string latestText: toasts.count > 0
                                         ? toasts.get(toasts.count - 1).text : ""
    readonly property bool latestWarn: toasts.count > 0
                                       ? toasts.get(toasts.count - 1).kind === "warn" : false

    signal undoRequested(string token)
    signal emptied()

    // text: shown verbatim. kind: "ok" | "warn". undoToken: "" hides UNDO.
    function show(text, kind, undoToken) {
        while (toasts.count >= host.maxVisible)
            toasts.remove(0)
        toasts.append({ text: text, kind: kind === "warn" ? "warn" : "ok",
                       undoToken: undoToken === undefined ? "" : undoToken,
                       born: Date.now() })
        expire.restart()
    }

    function dismissAll() {
        toasts.clear()
        expire.stop()
        host.emptied()
    }

    // Drop auto-dismissing toasts older than 4 s; re-arm for the next one still waiting.
    function sweep() {
        const now = Date.now()
        let next = -1
        for (let i = toasts.count - 1; i >= 0; --i) {
            const t = toasts.get(i)
            if (t.kind === "warn")
                continue
            const age = now - t.born
            if (age >= host.autoDismissMs)
                toasts.remove(i)
            else
                next = next < 0 ? host.autoDismissMs - age
                                : Math.min(next, host.autoDismissMs - age)
        }
        if (next > 0)
            expire.interval = next + 5
        else
            expire.stop()
        if (toasts.count === 0)
            host.emptied()
    }

    Timer {
        id: expire
        interval: host.autoDismissMs
        repeat: false
        onTriggered: host.sweep()
    }

    ListModel { id: toasts }

    visible: toasts.count > 0
    implicitWidth: Math.min(Theme.scaled(420), parent ? parent.width - 48 : Theme.scaled(420))
    implicitHeight: stack.implicitHeight
    width: implicitWidth
    height: implicitHeight

    Column {
        id: stack
        width: parent.width
        // `.prevbar`-family gap: 6 px between chips, not 8.
        spacing: 6

        Repeater {
            model: toasts

            delegate: Rectangle {
                id: toast
                required property int index
                required property string text
                required property string kind
                required property string undoToken

                readonly property color tone: kind === "warn" ? Theme.mockWarn
                                                              : Theme.mockGood

                width: stack.width
                height: Math.max(Theme.scaled(30), message.implicitHeight + Theme.scaled(12))
                radius: Theme.pill(height)
                color: Theme.popupFill
                border.width: Theme.borderWidth
                // `--line` (1.31:1) disappears over video; the pill needs a
                // readable edge, so a warn wears its own tint and the rest use
                // the hover border (the kit's ≥3:1 edge).
                border.color: kind === "warn"
                              ? Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g, Theme.mockWarn.b, 0.35)
                              : Theme.hoverBorder

                // Announce on arrival; a warn is assertive because it needs a decision.
                Accessible.role: Accessible.AlertMessage
                Accessible.name: text
                Component.onCompleted: Accessible.announce(
                    text, kind === "warn" ? Accessible.Assertive : Accessible.Polite)

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.scaled(11)
                    anchors.rightMargin: Theme.scaled(4)
                    spacing: Theme.space2 + Theme.space1

                    // 5 px state dot on the first line; the pill edge carries
                    // severity only for warnings.
                    Rectangle {
                        Layout.alignment: Qt.AlignVCenter
                        width: 5
                        height: 5
                        radius: Theme.pill(height)
                        color: toast.tone
                        Accessible.ignored: true
                    }

                    Text {
                        id: message
                        Layout.fillWidth: true
                        text: toast.text
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        lineHeight: Theme.fontTable + 4
                        lineHeightMode: Text.FixedHeight
                        wrapMode: Text.WordWrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                        // A RowLayout child ignores anchors; center through the layout.
                        Layout.alignment: Qt.AlignVCenter
                    }

                    // Inline undo: plain mono text, the same language as the
                    // chips' labels — never a second filled button.
                    Text {
                        visible: toast.undoToken !== ""
                        Layout.alignment: Qt.AlignVCenter
                        text: qsTr("UNDO")
                        color: Theme.accent
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        font.weight: Font.DemiBold
                        font.letterSpacing: 0.5

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("Undo: %1").arg(toast.text)
                        Accessible.onPressAction: {
                            host.undoRequested(toast.undoToken)
                            toasts.remove(toast.index)
                            if (toasts.count === 0)
                                host.emptied()
                        }

                        MouseArea {
                            anchors.fill: parent
                            anchors.margins: -Theme.space2
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                host.undoRequested(toast.undoToken)
                                toasts.remove(toast.index)
                                if (toasts.count === 0)
                                    host.emptied()
                            }
                        }
                    }

                    // Bare dismiss glyph in its own 22 px target; the hover
                    // lifts it to full text. No filled plate.
                    Item {
                        Layout.alignment: Qt.AlignVCenter
                        Layout.preferredWidth: Theme.scaled(22)
                        Layout.preferredHeight: Theme.scaled(22)

                        Text {
                            anchors.centerIn: parent
                            text: "\uE711"
                            color: dismissHover.hovered ? Theme.text : Theme.faint
                            font.family: Theme.iconFont
                            font.pixelSize: Theme.iconSm
                            Accessible.ignored: true
                        }

                        HoverHandler { id: dismissHover }

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("Dismiss notification")
                        Accessible.onPressAction: dismiss()
                        Keys.onReturnPressed: dismiss()
                        Keys.onSpacePressed: dismiss()
                        activeFocusOnTab: true

                        function dismiss() {
                            toasts.remove(toast.index)
                            if (toasts.count === 0) {
                                expire.stop()
                                host.emptied()
                            }
                        }

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: parent.dismiss()
                        }

                        Rectangle {
                            anchors.fill: parent
                            radius: Theme.radiusSm
                            color: "transparent"
                            border.width: Theme.focusWidth
                            border.color: Theme.focusRing
                            visible: parent.activeFocus
                        }
                    }
                }
            }
        }
    }
}
