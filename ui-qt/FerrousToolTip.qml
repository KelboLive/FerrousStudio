import QtQuick
import QtQuick.Controls
import FerrousShell 1.0

// The mockup's tooltip (docs/mockups/ui-kit.html:53-60, "400 ms - 11 px - notch"):
//
//     .bub{width:238px;padding:7px 9px;border-radius:8px;background:#12151f;
//          border:1px solid var(--line);font:11px/1.45 var(--ui);color:var(--muted)}
//     .bub::before{width:8px;height:8px;background:#12151f;transform:rotate(45deg)}
//
// Every control used Qt's attached `ToolTip`, whose Basic frame (radius 0,
// palette fill, 6 px padding, no notch) cannot be restyled per site. This is
// that frame as a component:
//
//     FerrousToolTip { text: qsTr("Save"); shown: hovered }
//
// `shown` is the hover condition (the old `ToolTip.visible:` expression); it
// opens after `hoverDelay` and closes when the condition falls. Placement is
// automatic: above the owning control, flipped below when there is no room,
// clamped inside the window; the notch always points at the control.
Popup {
    id: tip

    property string text: ""
    property bool shown: false
    // The mockup's 400 ms; the few sites that used another delay keep it.
    property int hoverDelay: 400
    // Set by place(): the bubble sits below the control (notch on its top edge)
    // when it had to flip.
    property bool placedBelow: false
    // The control this bubble annotates: a Popup declared inside a control has
    // that control as its QObject/visual parent.
    readonly property Item anchorItem: parent

    width: Theme.scaled(238)
    implicitHeight: Math.ceil(contentItem.implicitHeight) + topPadding + bottomPadding
    leftPadding: Theme.scaled(9)
    rightPadding: Theme.scaled(9)
    topPadding: Theme.scaled(7)
    bottomPadding: Theme.scaled(7)

    // Hover owns the lifetime; there is no click-outside close (a click ends
    // the hover anyway) and no focus.
    focus: false
    modal: false
    closePolicy: Popup.NoAutoClose

    onShownChanged: {
        if (shown) {
            delayTimer.restart()
        } else {
            delayTimer.stop()
            tip.close()
        }
    }

    Timer {
        id: delayTimer
        interval: tip.hoverDelay
        repeat: false
        onTriggered: tip.open()
    }

    onOpened: tip.place()
    onWidthChanged: if (tip.visible) tip.place()

    function place() {
        const anchor = tip.anchorItem
        if (!anchor)
            return
        const win = anchor.Window.window
        if (!win)
            return
        const gap = Theme.scaled(4)
        const edge = Theme.scaled(6)
        const scene = anchor.mapToItem(null, 0, 0)
        // Prefer above the control; flip below when the bubble would leave the
        // window, and clamp horizontally so a control at the edge keeps its
        // whole bubble on screen.
        const above = scene.y - tip.implicitHeight - gap >= edge
        tip.placedBelow = !above
        let sceneX = scene.x + (anchor.width - tip.width) / 2
        sceneX = Math.max(edge, Math.min(sceneX, win.width - tip.width - edge))
        tip.x = sceneX - scene.x
        tip.y = above ? -tip.implicitHeight - gap : anchor.height + gap
    }

    contentItem: Text {
        text: tip.text
        width: tip.availableWidth
        color: Theme.muted
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontTable
        wrapMode: Text.Wrap
        // The mockup's 1.45 leading at 11 px, integer for Qt 6.8.3.
        lineHeight: Theme.leadingTable
        lineHeightMode: Text.FixedHeight
        verticalAlignment: Text.AlignVCenter
    }

    background: Rectangle {
        color: Theme.surface
        radius: Theme.scaled(8)
        border.width: Theme.borderWidth
        border.color: Theme.border

        // The notch: a rotated filled square over the edge facing the control.
        Rectangle {
            x: Theme.scaled(14)
            y: tip.placedBelow ? -width / 2 : parent.height - width / 2
            width: Theme.scaled(8)
            height: width
            rotation: 45
            color: parent.color
        }
    }
}
