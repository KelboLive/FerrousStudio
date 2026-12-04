import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Empty / loading / error block (docs/UI-REFRESH.md §4 C07).
//
// One 24 px glyph, a 13/600 title, a 12/16 body capped at 280 px and one primary
// action (+ an optional text action). The block is vertically centred at 40 %
// of the panel, not at the absolute middle, so it reads as content rather than
// a hole.
Item {
    id: root

    property string glyph: "\uE946"          // Segoe MDL2 Assets
    property string title: ""
    property string body: ""
    property string primaryText: ""
    property string secondaryText: ""
    property bool busy: false

    signal primaryClicked()
    signal secondaryClicked()

    property alias titleItem: titleLabel
    property alias bodyItem: bodyLabel

    implicitWidth: 280

    Column {
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(280, Math.max(160, root.width - Theme.space6))
        y: Math.max(0, root.height * 0.4 - implicitHeight / 2)
        spacing: Theme.space3

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: root.glyph
            visible: !root.busy && root.glyph !== ""
            color: Theme.faint
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconXl
        }

        // Loading is the same block with a 16 px spinner in place of the icon,
        // so the panel does not jump when the engine reports ready.
        Item {
            anchors.horizontalCenter: parent.horizontalCenter
            visible: root.busy
            width: Theme.iconXl
            height: Theme.iconXl

            Rectangle {
                anchors.centerIn: parent
                width: Theme.iconMd
                height: Theme.iconMd
                radius: Theme.iconMd / 2
                color: "transparent"
                border.width: 2
                border.color: Theme.accentDim

                Rectangle {
                    width: 4
                    height: 4
                    radius: 2
                    color: Theme.accent
                    x: parent.width - 3
                    y: 0
                }

                RotationAnimator on rotation {
                    from: 0
                    to: 360
                    duration: 900
                    loops: Animation.Infinite
                    // Reduced motion keeps the ring static; the busy label is
                    // the state cue, so nothing is lost but the rotation.
                    running: root.busy && !Theme.reduceMotion
                }
            }
        }

        Text {
            id: titleLabel
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: root.title
            visible: text !== ""
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTitle
            font.weight: Font.DemiBold
            wrapMode: Text.WordWrap
        }

        Text {
            id: bodyLabel
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: root.body
            visible: text !== ""
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            lineHeight: 16
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }

        RowLayout {
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: Theme.space2

            FerrousButton {
                visible: root.primaryText !== ""
                text: root.primaryText
                compact: false
                accent: true
                implicitHeight: Theme.controlMd
                onClicked: root.primaryClicked()
            }

            FerrousButton {
                visible: root.secondaryText !== ""
                text: root.secondaryText
                compact: false
                implicitHeight: Theme.controlMd
                onClicked: root.secondaryClicked()
            }
        }
    }
}
