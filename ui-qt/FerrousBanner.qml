import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Inline banner: the one shape for a problem that belongs in the panel, not in
// a dialog and not in a toast. A tinted block with a glyph, one headline, the
// engine's own text, at most one action and an optional dismiss.
//
// This replaces the ad-hoc warn `Text` lines (and ControlsPanel's private
// NoteStrip) so every surface reports a failure the same way. `active` is the
// caller's condition; the component owns `visible` so a dismissed banner stays
// gone until the condition clears and fires again.
Item {
    id: root

    property bool active: true
    property string title: ""
    property string body: ""
    property string tone: "warn"        // "warn" | "error" | "info"
    // A raw override for callers that still carry a Segoe MDL2 literal. Empty
    // means the tone picks the sheet icon below (the only path in use today).
    property string glyph: ""
    property string actionText: ""
    property string actionAccessibleName: ""
    property bool actionEnabled: true
    property bool dismissible: false

    signal actionTriggered()
    signal dismissed()

    // Set by the dismiss button, reset when `active` goes true again. Callers
    // bind `active`, never `visible`.
    property bool dismissed: false

    visible: active && !dismissed
    implicitHeight: visible ? bannerRow.implicitHeight + Theme.space3 * 2 : 0

    readonly property color toneColor: tone === "error" ? Theme.rec
                                    : tone === "info" ? Theme.accent
                                    : Theme.warn
    // The sheet icon the tone draws (ui-qt/icons); "error" reads as "warning".
    readonly property string toneIconName: tone === "info" ? "info" : "warning"

    onActiveChanged: if (active) dismissed = false

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: Qt.rgba(root.toneColor.r, root.toneColor.g, root.toneColor.b, 0.08)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(root.toneColor.r, root.toneColor.g, root.toneColor.b, 0.40)

        // The mockup's banner is one row: icon, the words (title + body, wrapping)
        // and the action inline at the trailing edge. A ColumnLayout here put the
        // action under the text and made the block grow by a button's height.
        // Nothing has a fixed height, so 200 % text grows the row instead of
        // clipping it.
        RowLayout {
            id: bannerRow
            anchors.fill: parent
            anchors.margins: Theme.space3
            spacing: Theme.space3

            // The tone's sheet icon (ui-qt/icons). A caller that still passes
            // a raw MDL2 literal through `glyph` keeps the Text path.
            Text {
                Layout.alignment: Qt.AlignTop
                visible: root.glyph !== ""
                text: root.glyph
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconSm
                color: root.toneColor
                Accessible.ignored: true
            }

            Icon {
                Layout.alignment: Qt.AlignTop
                visible: root.glyph === ""
                name: root.toneIconName
                size: Theme.iconSm
                color: root.toneColor
                tinted: true
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1

                Text {
                    Layout.fillWidth: true
                    visible: root.title !== ""
                    text: root.title
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    lineHeight: Theme.leadingTable
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.fillWidth: true
                    visible: root.body !== ""
                    text: root.body
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    lineHeight: Theme.leadingTable
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                    FerrousToolTip {
                        text: root.body
                        shown: bodyHover.hovered && root.body !== ""
                    }

                    HoverHandler { id: bodyHover }
                }
            }

            FerrousButton {
                Layout.alignment: Qt.AlignTop
                visible: root.actionText !== ""
                text: root.actionText
                compact: true
                enabled: root.actionEnabled
                Accessible.name: root.actionAccessibleName !== ""
                               ? root.actionAccessibleName : root.actionText
                onClicked: root.actionTriggered()
            }

            FerrousButton {
                Layout.alignment: Qt.AlignTop
                visible: root.dismissible
                iconName: "close"                // ui-qt/icons
                iconOnly: true
                compact: true
                Accessible.name: qsTr("Dismiss this message")
                onClicked: {
                    root.dismissed = true
                    root.dismissed()
                }
            }
        }
    }

    Accessible.role: Accessible.AlertMessage
    Accessible.name: root.title !== "" && root.body !== ""
                   ? root.title + ". " + root.body
                   : root.title !== "" ? root.title : root.body
}
