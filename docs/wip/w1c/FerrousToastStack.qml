import QtQuick

// The toast stack (docs/mockups/ui-chrome.html §04, docs/mockups/ui-kit.html).
//
//   oldest   [ Clip saved · 00:38          UNDO  x ]
//            [ Replay buffer restarted           x ]
//   newest   [ Screenshot copied                   ]
//   12 px above the mixer's top rail, centred
//
// Three is the ceiling and it is not configurable upward: a fourth evicts the
// oldest immediately, so the newest result is never the one pushed off screen.
// Newest sits lowest (it is appended last), which means a host anchors the
// stack's BOTTOM edge and the column grows upward by itself.
//
// E R R O R S   M U S T   N O T   U S E   T H I S.  "An error that vanishes
// cannot be read." show() refuses error kinds (returns -1, logs the refusal) —
// route those to FerrousBanner.qml inline, or to the dock that owns the error,
// with the engine's own text and a Retry where retrying is meaningful.
//
// No timer lives here either. The caller owns lifetime (4 s from the moment the
// toast lands, paused while hovered), because a lifetime timer started by a
// component is idle work the engine forbids. There is no entrance or exit
// animation: the 4 s dwell is the information, and a looping countdown bar
// would be an animation with nothing to say. The host may fade the stack out
// when it unregisters, once, on an event.
Column {
    id: root

    // The kit's ceiling. Values above 3 are clamped: the eviction rule is the
    // whole point and a host must not be able to turn the screen into a log.
    property int maxToasts: 3
    // Newest last (lowest). Objects: { toastId, kind, message, actionText }.
    property var toasts: []
    // Ids only ever go up, so a dismiss() that races an eviction cannot delete
    // a different toast (the model is rebuilt by identity, not by position).
    property int _nextToastId: 1

    readonly property int toastCount: toasts.length

    // Forwarded from any toast's own action; the toast stays until the caller
    // dismisses it (an event, not a clock).
    signal actionClicked(string actionText)

    implicitWidth: 420
    width: implicitWidth
    spacing: Theme.space3

    // Show a receipt. Returns the toast id (for an early dismiss()) or -1 when
    // the kind was refused. `actionText` is optional: omit it, or pass "".
    function show(kind, message, actionText) {
        var k = ("" + kind).toLowerCase()
        if (k === "error" || k === "danger" || k === "fatal" || k === "critical") {
            console.warn("FerrousToastStack: refusing an error toast — an error must stay readable "
                         + "with Retry in a FerrousBanner or the dock that owns it (" + message + ")")
            return -1
        }

        var list = toasts.slice(0)
        list.push({
                      toastId: _nextToastId,
                      kind: k === "success" || k === "warning" ? k : "info",
                      message: "" + message,
                      actionText: actionText === undefined ? "" : "" + actionText
                  })
        _nextToastId += 1

        var ceiling = Math.max(1, Math.min(maxToasts, 3))
        while (list.length > ceiling)
            list.shift()

        toasts = list
        return list[list.length - 1].toastId
    }

    function dismiss(toastId) {
        var list = []
        for (var i = 0; i < toasts.length; ++i) {
            if (toasts[i].toastId !== toastId)
                list.push(toasts[i])
        }
        if (list.length !== toasts.length)
            toasts = list
    }

    function clear() {
        if (toasts.length > 0)
            toasts = []
    }

    Repeater {
        model: root.toasts

        FerrousToast {
            required property var modelData

            width: root.width
            kind: modelData.kind
            message: modelData.message
            actionText: modelData.actionText
            onActionClicked: root.actionClicked(modelData.actionText)
            onDismissed: root.dismiss(modelData.toastId)
        }
    }
}
