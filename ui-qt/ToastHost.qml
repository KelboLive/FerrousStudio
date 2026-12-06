import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Toast stack (docs/mockups/ui-chrome.html "Toast", ui-kit "Toast"): bottom centre, 420 px,
// 42 px min height, radius 8, a 2 px status edge, icon + text + optional UNDO + close.
// At most three are visible, newest at the bottom; a fourth evicts the oldest.
//
// Kinds: "ok" (green, 4 s), "warn" (amber, stays until dismissed). There is no red kind: an
// error that needs the person's attention is a banner (docs/mockups/README.md "Honesty"), and
// the engine's own text is shown verbatim. Until banners exist for the engine event log, an
// engine error is shown here as `warn` and does not time out.
//
// Timers are one-shot and start only when a toast arrives; nothing runs while the stack is
// empty (the engine forbids idle work). The host reports `count` so Main.qml can keep the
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
        spacing: Theme.space3

        Repeater {
            model: toasts

            delegate: Rectangle {
                id: toast
                required property int index
                required property string text
                required property string kind
                required property string undoToken

                readonly property color edge: kind === "warn" ? Theme.warn : Theme.ok

                width: stack.width
                height: Math.max(Theme.scaled(42), message.implicitHeight + Theme.space4)
                radius: Theme.radiusControl
                color: Theme.popupFill
                border.width: Theme.borderWidth
                border.color: Theme.border

                // Announce on arrival; a warn is assertive because it needs a decision.
                Accessible.role: Accessible.AlertMessage
                Accessible.name: text
                Component.onCompleted: Accessible.announce(
                    text, kind === "warn" ? Accessible.Assertive : Accessible.Polite)

                // 2 px status edge, inside the plate's left edge.
                Rectangle {
                    anchors.left: parent.left
                    anchors.leftMargin: 1
                    anchors.top: parent.top
                    anchors.topMargin: Theme.space2
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: Theme.space2
                    width: 2
                    radius: 1
                    color: toast.edge
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space4
                    anchors.rightMargin: Theme.space2
                    spacing: Theme.space3

                    Text {
                        text: toast.kind === "warn" ? "" : ""
                        color: toast.edge
                        font.family: Theme.iconFont
                        font.pixelSize: Theme.iconMd
                        Accessible.ignored: true
                    }

                    Text {
                        id: message
                        Layout.fillWidth: true
                        text: toast.text
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontBody
                        lineHeight: 16
                        lineHeightMode: Text.FixedHeight
                        wrapMode: Text.WordWrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                    }

                    FerrousButton {
                        visible: toast.undoToken !== ""
                        text: qsTr("UNDO")
                        compact: true
                        implicitHeight: Theme.controlSm
                        Accessible.name: qsTr("Undo: %1").arg(toast.text)
                        onClicked: {
                            host.undoRequested(toast.undoToken)
                            toasts.remove(toast.index)
                            if (toasts.count === 0)
                                host.emptied()
                        }
                    }

                    FerrousButton {
                        iconOnly: true
                        glyph: ""
                        implicitHeight: Theme.controlSm
                        implicitWidth: Theme.controlSm
                        Accessible.name: qsTr("Dismiss notification")
                        onClicked: {
                            toasts.remove(toast.index)
                            if (toasts.count === 0) {
                                expire.stop()
                                host.emptied()
                            }
                        }
                    }
                }
            }
        }
    }
}
