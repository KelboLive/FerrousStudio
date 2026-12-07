import QtQuick
import QtQuick.Controls
import FerrousShell 1.0

// One header key: a quiet glyph button for dock header rows.
//
// Extracted verbatim from FerrousTitleBar's inline TitleKey so the mockup's
// single 30 px ".dockh" can carry two kinds of glyph — the title bar's own
// Float/Close keys and the panel's registered actions (DockActions.qml) —
// with one visual: 24 px hit box, transparent at rest, +4.5 % white on hover,
// 2 px focus ring that never changes layout, disabled at 40 %, Tab focus plus
// Return/Space and an Accessible.name (KDDW's stock keys had none).
//
// `glyph` is a Segoe MDL2 code point, always written as a  escape.
Rectangle {
    id: key

    property string glyph: ""
    // A sheet icon (ui-qt/icons, name from manifest.json). When set it draws
    // through Icon.qml and `glyph` is ignored; call sites migrate to this.
    property string iconName: ""
    property string label: ""
    // Optional hover explanation (the same text a menu row would carry); empty
    // hides the tooltip. Used by header keys whose meaning needs a sentence.
    property string tooltip: ""
    signal triggered()

    width: Theme.controlSm
    height: Theme.controlSm
    radius: Theme.radius6
    color: !key.enabled ? "transparent"
           : keyMouse.pressed ? Theme.pressed
           : keyMouse.containsMouse ? Theme.hover : "transparent"
    opacity: key.enabled ? 1 : Theme.disabledOpacity
    activeFocusOnTab: true

    Accessible.role: Accessible.Button
    Accessible.name: key.label
    Accessible.onPressAction: key.triggered()
    Keys.onReturnPressed: key.triggered()
    Keys.onSpacePressed: key.triggered()

    Text {
        anchors.centerIn: parent
        visible: key.iconName === ""
        text: key.glyph
        color: keyMouse.containsMouse ? Theme.text : Theme.muted
        font.family: Theme.iconFont
        font.pixelSize: Theme.iconSm
        Accessible.ignored: true
    }

    Icon {
        anchors.centerIn: parent
        visible: key.iconName !== ""
        name: key.iconName
        size: Theme.iconMd
        color: keyMouse.containsMouse ? Theme.text : Theme.muted
        tinted: true
    }

    // Focus ring: drawn over the key, never changes layout (a click does not take focus).
    Rectangle {
        anchors.fill: parent
        radius: parent.radius
        color: "transparent"
        border.width: Theme.focusWidth
        border.color: Theme.focusRing
        visible: key.activeFocus
    }

    MouseArea {
        id: keyMouse
        anchors.fill: parent
        hoverEnabled: true
        enabled: key.enabled
        onClicked: key.triggered()
    }

    FerrousToolTip {
        text: key.tooltip
        shown: keyMouse.containsMouse && key.tooltip !== ""
        hoverDelay: 500
    }
}