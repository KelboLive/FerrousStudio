import QtQuick
import FerrousShell 1.0
import com.kdab.dockwidgets 2.0

// Dock title bar for KDDockWidgets (loaded through FerrousViewFactory::titleBarFilename()).
//
// It is loaded by URL, not through the module, so the module import above is what brings the
// Theme singleton into scope — same-module files get that scope for free, URL-loaded ones do not.
//
// It replaces KDDW's SystemPalette-driven TitleBar.qml with the kit's dock header
// (docs/mockups/ui-studio-v4.html ".dockh"): 30 px, the dock's name as a tracked 10 px kicker,
// a 1 px rule underneath, and 24 px keys for Float / Close drawn in the shell's own state model
// (hover +4.5 % white, 2 px focus ring, disabled 40 %). It derives from TitleBarBase, which owns
// the drag area, the double-click handler and the C++ wiring (titleBarCpp), exactly as KDDW
// documents for custom title bars. Floating windows load the same file.
//
// No stock Qt controls are used. The keys are Rectangle + MouseArea like KDDW's own, but they
// take Tab focus and Return/Space, and carry an Accessible name: KDDW's keys had neither, which
// is why DockRail used to carry a "Panel menu" with the same commands.
TitleBarBase {
    id: root

    heightWhenVisible: Theme.rowDock
    color: Theme.panelFill

    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("%1 panel header").arg(root.title)

    // One 24 px key. `glyph` is a Segoe MDL2 code point.
    component TitleKey: Rectangle {
        id: key

        property string glyph: ""
        property string label: ""
        signal triggered()

        width: Theme.controlSm
        height: Theme.controlSm
        radius: Theme.radiusSm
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
            text: key.glyph
            color: keyMouse.containsMouse ? Theme.text : Theme.muted
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconSm
            Accessible.ignored: true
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
    }

    // The dock's name: a kicker, brighter while this dock holds focus.
    Text {
        id: kicker
        anchors.left: parent.left
        anchors.leftMargin: Theme.space3 + Theme.space1
        anchors.right: keys.left
        anchors.rightMargin: Theme.space3
        anchors.verticalCenter: parent.verticalCenter
        text: root.title
        color: root.isFocused ? Theme.text : Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        font.weight: Font.DemiBold
        font.capitalization: Font.AllUppercase
        font.letterSpacing: 1.2
        elide: Text.ElideRight
        Accessible.ignored: true
    }

    Row {
        id: keys
        anchors.right: parent.right
        anchors.rightMargin: Theme.space2
        anchors.verticalCenter: parent.verticalCenter
        spacing: Theme.space1

        TitleKey {
            visible: root.minimizeButtonVisible
            glyph: "\uE921"
            label: qsTr("Minimize %1").arg(root.title)
            onTriggered: root.minimizeButtonClicked()
        }

        TitleKey {
            visible: root.floatButtonVisible
            glyph: "\uE8A7"
            label: qsTr("Float %1").arg(root.title)
            onTriggered: root.floatButtonClicked()
        }

        TitleKey {
            visible: root.maximizeButtonVisible
            glyph: root.maximizeUsesRestoreIcon ? "\uE923" : "\uE922"
            label: root.maximizeUsesRestoreIcon ? qsTr("Restore %1").arg(root.title)
                                                : qsTr("Maximize %1").arg(root.title)
            onTriggered: root.maximizeButtonClicked()
        }

        TitleKey {
            enabled: root.closeButtonEnabled
            glyph: "\uE711"
            label: qsTr("Close %1").arg(root.title)
            onTriggered: root.closeButtonClicked()
        }
    }

    // The rule under the header. The mockup's .dockh carries `border-bottom:
    // 1px solid var(--line)` — the full line token, not the softened lineSoft
    // hairline — and this rule is also what separates the header from the
    // flat panel below it now that the panel root has no frame of its own.
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.dividerWidth
        color: Theme.border
    }
}
