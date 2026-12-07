import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Empty / loading / error block (docs/UI-REFRESH.md §4 C07).
//
// One 24 px glyph, a 13/600 title, a 12/18 body capped at 280 px and one primary
// action (+ an optional text action). The block is vertically centred at 40 %
// of the panel, not at the absolute middle, so it reads as content rather than
// a hole.
Item {
    id: root

    property string glyph: "\uE946"          // Segoe MDL2 Assets, or a mapped one
    property string title: ""
    property string body: ""
    property string primaryText: ""
    property string secondaryText: ""
    property bool busy: false
    // The mockup's empty block is a dashed frame at every size; its "not
    // connected" cell is the one solid block (ui-kit.html `.empty` with an
    // inline border-style:solid). A call site opts into that solid variant.
    property bool solidFrame: false

    signal primaryClicked()
    signal secondaryClicked()

    property alias titleItem: titleLabel
    property alias bodyItem: bodyLabel

    // Segoe MDL2 code points the shell's empty states pass today -> sheet names
    // (ui-qt/icons/manifest.json). Only meanings the sheet actually draws are
    // mapped; a code point with no honest name (chat, a message) keeps the text
    // it renders today. The public `glyph` argument does not change: the map is
    // the only new code here, so no call site has to migrate first.
    function _iconName(glyph) {
        switch (glyph) {
        case "\uE946": return "info"       // Info (the block's default)
        case "\uE71B": return "link"       // Link
        case "\uE8B7": return "folder"     // Folder, the generic source mark
        case "\uE8A5": return "scene"      // Document, used as the scene mark
        case "\uE8D6": return "speaker"    // Audio
        default:       return ""
        }
    }

    implicitWidth: 280

    // One edge of the dashed frame: 5 px dashes with 4 px gaps, clipped at the
    // block's own edge so a partial last dash cannot spill.
    component DashedEdge: Item {
        id: edge

        property bool vertical: false
        // dash + gap, integer so 100 % and 200 % text cannot land on a half pixel
        readonly property int pitch: 9
        readonly property int span: edge.vertical ? edge.height : edge.width

        clip: true

        Repeater {
            model: Math.ceil(edge.span / edge.pitch)

            Rectangle {
                width: edge.vertical ? Theme.borderWidth : 5
                height: edge.vertical ? 5 : Theme.borderWidth
                x: edge.vertical ? 0 : index * edge.pitch
                y: edge.vertical ? index * edge.pitch : 0
                color: Theme.line
            }
        }
    }

    // The mockup's `.empty` block is a dashed frame at any size (it used to be a
    // solid 1 px frame only above 220 x 120). The dashes are 1 px Rectangles:
    // Qt's Rectangle has no dashed border, and GPU-BUDGET rules out a
    // shader/canvas or a texture just for the stroke. Weight and ink stay the
    // kit's 1 px `Theme.line`.
    Item {
        anchors.fill: parent

        // The mockup's one solid block: "Not connected".
        Rectangle {
            anchors.fill: parent
            visible: root.solidFrame
            radius: Theme.radiusSm
            color: "transparent"
            border.width: Theme.borderWidth
            border.color: Theme.line
        }

        Item {
            anchors.fill: parent
            visible: !root.solidFrame

            DashedEdge {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                height: Theme.borderWidth
            }

            DashedEdge {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.borderWidth
            }

            DashedEdge {
                vertical: true
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.left: parent.left
                width: Theme.borderWidth
            }

            DashedEdge {
                vertical: true
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: parent.right
                width: Theme.borderWidth
            }
        }
    }

    Column {
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(280, Math.max(160, root.width - Theme.space6))
        y: Math.max(0, root.height * 0.4 - implicitHeight / 2)
        spacing: Theme.space3

        // The hero: one 24 px slot. A mapped MDL2 code point draws the sheet
        // icon; anything else keeps the glyph Text, so an un-mapped argument
        // is unchanged. Decorative either way (the block carries the words).
        Item {
            anchors.horizontalCenter: parent.horizontalCenter
            width: Theme.iconXl
            height: Theme.iconXl
            visible: !root.busy && root.glyph !== ""

            Text {
                anchors.centerIn: parent
                visible: root._iconName(root.glyph) === ""
                text: root.glyph
                color: Theme.faint
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconXl
                Accessible.ignored: true
            }

            Icon {
                anchors.centerIn: parent
                visible: root._iconName(root.glyph) !== ""
                name: root._iconName(root.glyph)
                size: Theme.iconXl
                color: Theme.faint
                tinted: true
            }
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
            lineHeight: Theme.leadingBody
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
