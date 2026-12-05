import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// One toast — the receipt for something the user just did
// (docs/mockups/ui-kit.html "Toast", docs/mockups/ui-chrome.html §04).
//
//   [ kind icon ]  message ............ [ UNDO ]  [ x ]
//
// 28 px body (one line of 12 px text), radius 8 in Graphite, panel fill, 1 px
// hairline, no shadow: depth on this shell comes from the border, and a shadow
// is another blended quad in a 60 fps path that only needs a receipt.
//
// There is deliberately NO timer in here. The caller owns the 4 s dwell, the
// hover-pause and the leave fade (see FerrousToastStack.qml and NOTES.md); a
// component that arms a timer on construction would keep the render loop awake
// for a toast nobody is waiting on.
//
// Errors are not a kind on purpose. An error that disappears cannot be read;
// use FerrousBanner.qml inline or the dock that owns it (mockup: "NO TOAST").
Item {
    id: root

    // "success" | "warning" | "info". Anything else falls back to info.
    property string kind: "info"
    property string message: ""
    // The kit's text action: rendered uppercase in the 10 px mono face
    // ("UNDO"). Empty hides the slot — a dead UNDO is worse than none.
    property string actionText: ""

    signal actionClicked()
    signal dismissed()

    readonly property string resolvedKind: kind === "success" || kind === "warning" ? kind : "info"

    readonly property color kindColor: resolvedKind === "success" ? Theme.ok
                                    : resolvedKind === "warning" ? Theme.warn
                                                                 : Theme.accent

    // Segoe MDL2 Assets, the shell's only icon face.
    readonly property string kindGlyph: resolvedKind === "success" ? "\uE73E"   // CheckMark
                                      : resolvedKind === "warning" ? "\uE7BA"   // Warning
                                                                   : "\uE946"   // Info

    // 420 is the kit's ceiling; constrain to the window at the call site
    // (`width: Math.min(420, parent.width - 24)`), never grow past it.
    implicitWidth: 420
    implicitHeight: Theme.controlMd

    Accessible.role: Accessible.AlertMessage
    Accessible.name: root.message

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: Theme.panel
        border.width: Theme.borderWidth
        border.color: Theme.lineSoft
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space2
        spacing: Theme.space3

        Text {
            text: root.kindGlyph
            color: root.kindColor
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconMd
            verticalAlignment: Text.AlignVCenter
            Layout.alignment: Qt.AlignVCenter
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("%1 notification").arg(root.resolvedKind)
        }

        // One line, elided. A toast is a receipt, not a paragraph: a caller with
        // more to say has a banner or a dock.
        Text {
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            text: root.message
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            elide: Text.ElideRight
            wrapMode: Text.NoWrap
            verticalAlignment: Text.AlignVCenter
        }

        // Text action (UNDO). Not a FerrousButton: the kit's action has no fill
        // and no border, so it is a label with a hover tint and a keyboard ring.
        Item {
            id: actionButton

            visible: root.actionText !== ""
            implicitWidth: actionLabel.implicitWidth + Theme.space3
            implicitHeight: Theme.controlSm
            Layout.alignment: Qt.AlignVCenter
            activeFocusOnTab: true
            Accessible.role: Accessible.Button
            Accessible.name: root.actionText
            Accessible.focusable: true

            Rectangle {
                anchors.fill: parent
                // 2 px ring, 2 px offset (docs/mockups/README.md "State").
                anchors.margins: -Theme.space1
                radius: Theme.radiusXs
                color: "transparent"
                border.width: actionButton.activeFocus ? Theme.focusWidth : 0
                border.color: Theme.text
            }

            Text {
                id: actionLabel

                anchors.centerIn: parent
                text: root.actionText.toUpperCase()
                color: actionMouse.containsMouse ? Qt.lighter(Theme.accent, 1.15) : Theme.accent
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
                font.weight: Font.DemiBold
                font.letterSpacing: 1
            }

            MouseArea {
                id: actionMouse

                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.actionClicked()
            }

            Keys.onSpacePressed: root.actionClicked()
            Keys.onReturnPressed: root.actionClicked()
            Keys.onEnterPressed: root.actionClicked()
            Accessible.onPressAction: root.actionClicked()
        }

        // 20 x 20 hit area inside the 28 px body so the control never dictates
        // the toast height; borderless at rest like the mockup, ringed on focus.
        FerrousButton {
            id: closeButton

            iconOnly: true
            glyph: "\uE711"                 // Segoe MDL2 Assets: ChromeClose
            implicitWidth: 20
            implicitHeight: 20
            Layout.alignment: Qt.AlignVCenter
            Accessible.name: qsTr("Dismiss notification")

            background: Rectangle {
                radius: Theme.radiusXs
                color: closeButton.down ? Theme.pressed
                       : closeButton.hovered ? Theme.hover
                                             : "transparent"
                border.width: closeButton.visualFocus ? Theme.focusWidth : 0
                border.color: Theme.text
            }

            ToolTip.visible: hovered
            ToolTip.text: qsTr("Dismiss")

            onClicked: root.dismissed()
        }
    }
}
