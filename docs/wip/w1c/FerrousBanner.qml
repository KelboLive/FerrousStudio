import QtQuick
import QtQuick.Layouts

// Inline banner (docs/mockups/ui-kit.html "Banner", docs/mockups/ui-chrome.html
// "NO TOAST"): the surface an error gets instead of a toast.
//
//   !  Display 1: device not found.
//      Re-pick the monitor to resume.                          RE-PICK
//
// error / warning / info, each with its own tinted 1 px border and tinted fill
// at the mockup's alphas (live .40/.10, warn .38/.08, accent .35/.09). The
// message wraps freely and is never elided into silence; the action is the
// engine's remedy ("Re-pick", "Retry", "Settings"), so `actionText` is drawn
// only when there is something to do.
//
// Forgiving by construction: the banner lives in the layout, does not move, and
// carries no timer, so an error stays readable ten seconds later while the
// caller decides when it clears.
Rectangle {
    id: root

    // "error" | "warning" | "info". Anything else falls back to info.
    property string kind: "info"
    property string message: ""
    // Uppercase mono in the kit's action style ("RE-PICK"). Empty hides the
    // slot entirely rather than drawing a dead label.
    property string actionText: ""

    signal actionClicked()

    readonly property string resolvedKind: kind === "error" || kind === "warning" ? kind : "info"

    readonly property color tone: resolvedKind === "error" ? Theme.live
                                 : resolvedKind === "warning" ? Theme.warn
                                                              : Theme.accent

    // Alphas from the kit: the fill says "read me", the 1 px edge says "this is
    // a state, not a card". Both are the tone token, never a raw hex.
    readonly property color fill: Qt.rgba(tone.r, tone.g, tone.b,
                                          resolvedKind === "error" ? 0.10
                                          : resolvedKind === "warning" ? 0.08
                                                                       : 0.09)
    readonly property color edge: Qt.rgba(tone.r, tone.g, tone.b,
                                          resolvedKind === "error" ? 0.40
                                          : resolvedKind === "warning" ? 0.38
                                                                       : 0.35)

    // Body and action ink are the tone lifted towards Theme.text: tinted enough
    // to belong to the banner, light enough to clear AA at 11 px on glass too.
    readonly property color ink: Theme.lerp(tone, Theme.text, 0.52)
    readonly property color actionInk: Theme.lerp(tone, Theme.text, 0.30)

    readonly property string kindGlyph: resolvedKind === "error" || resolvedKind === "warning"
                                        ? "\uE7BA"   // Segoe MDL2 Assets: Warning
                                        : "\uE946"   // Info

    implicitWidth: 420
    radius: Theme.radiusSm
    color: fill
    border.width: Theme.borderWidth
    border.color: edge
    implicitHeight: Math.max(Theme.controlLg, bannerRow.implicitHeight + Theme.space3 * 2)

    Accessible.role: Accessible.AlertMessage
    Accessible.name: qsTr("%1: %2").arg(resolvedKind).arg(message)

    RowLayout {
        id: bannerRow

        anchors.fill: parent
        anchors.margins: Theme.space3
        spacing: Theme.space3

        Text {
            text: root.kindGlyph
            color: root.tone
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconMd
            // The glyph sits on the first line, not centred against a wrapped
            // message (mockup: .banner .i { margin-top: 1px }).
            verticalAlignment: Text.AlignTop
            Layout.alignment: Qt.AlignTop
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("%1 banner").arg(root.resolvedKind)
        }

        Text {
            // preferredWidth 0 breaks the implicit-width <-> wrap feedback that
            // makes a wrapping banner resize as it lays out; the width comes
            // from the banner's own width.
            Layout.fillWidth: true
            Layout.preferredWidth: 0
            Layout.alignment: Qt.AlignVCenter
            text: root.message
            color: root.ink
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            lineHeight: 16
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
            maximumLineCount: 3
            elide: Text.ElideRight
        }

        // Text action: same primitive as FerrousToast's, tinted by the banner's
        // own tone so it never reads as a generic accent button.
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
                color: actionMouse.containsMouse ? Qt.lighter(root.actionInk, 1.15) : root.actionInk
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
    }
}
