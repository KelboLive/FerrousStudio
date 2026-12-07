import QtQuick
import FerrousShell 1.0

// The mockup's `.chip` (docs/mockups/ui-studio-v4.html:26-29), one component
// for every pill in the studio: app-bar counters, the preview header's
// resolution chip, the mixer band's loudness/clip/reset chips, the prevbar
// toggles.
//
//     .chip{font:600 10px var(--mono);letter-spacing:.05em;padding:3px 8px;
//           border-radius:999px;border:1px solid var(--line);color:var(--muted)}
//
// Tones map the mockup's three chip variants verbatim:
//   plain  transparent fill, 1 px --line, --muted ink
//   acc    --accent ink, border rgba(accent,.45), fill rgba(accent,.15)
//   clip   #ff9dac ink, border rgba(live,.5), fill rgba(live,.12)
//   live   white on --live, no border (the REC pill)
// `checked` is the shell's own state for toggle chips the mockup only shows at
// rest (Safe area / Grid): the acc family, so a latched guide reads as a lit
// chip rather than a filled FerrousButton.
Rectangle {
    id: chip

    property string text: ""
    // plain | acc | clip | live
    property string tone: "plain"
    property bool checked: false
    signal clicked()

    // `.chip{padding:3px 8px}` at 100 %: the text ramp scales, so the box must
    // too, or a 200 % label overflows a 22 px pill (seen in the a11y capture).
    // Size through implicitWidth/implicitHeight: a RowLayout sizes children by
    // their implicit width, so a bare `width:` binding made the pill collapse
    // to zero inside the prevbar and overlap its neighbour.
    implicitHeight: Theme.scaled(22)
    implicitWidth: label.implicitWidth + Theme.scaled(8) * 2
    width: implicitWidth
    height: implicitHeight
    radius: Theme.pill(height)
    border.width: Theme.borderWidth
    color: chip.checked || chip.tone === "acc"
           ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.15)
           : chip.tone === "clip" ? Qt.rgba(0xff / 255, 0x4d / 255, 0x6d / 255, 0.12)
           : chip.tone === "live" ? Theme.mockLive
           : "transparent"
    border.color: chip.checked || chip.tone === "acc"
                  ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.45)
                  : chip.tone === "clip" ? Qt.rgba(0xff / 255, 0x4d / 255, 0x6d / 255, 0.5)
                  : chip.tone === "live" ? "transparent"
                  : Theme.border

    Accessible.role: Accessible.Button
    Accessible.name: chip.text
    Accessible.checked: chip.checked
    Accessible.onPressAction: chip.clicked()
    Keys.onReturnPressed: chip.clicked()
    Keys.onSpacePressed: chip.clicked()
    activeFocusOnTab: true

    // A chip is a Tab stop; without this it had no visible focus at all.
    Rectangle {
        anchors.fill: parent
        anchors.margins: -Theme.focusWidth
        radius: parent.radius + Theme.focusWidth
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: Theme.accent
        visible: chip.activeFocus
        z: 2
    }

    Text {
        id: label
        anchors.centerIn: parent
        text: chip.text
        // `.chip.acc` accent ink is 4.47:1 on Broadcast's own 15 % fill; use
        // the text token for the lit/acc tones, and dark ink on the live fill
        // (white on #ff4d6d is 3.21:1).
        color: chip.checked || chip.tone === "acc" ? Theme.text
               : chip.tone === "clip" ? Theme.clipInk
               : chip.tone === "live" ? "#120306"
               : Theme.muted
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMeta
        font.weight: Font.DemiBold
        font.letterSpacing: 0.5
        Accessible.ignored: true
    }

    MouseArea {
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: chip.clicked()
    }
}