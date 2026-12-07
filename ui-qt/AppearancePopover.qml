import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Theme and glass level. These left the app bar (docs/mockups/ui-studio-v4.html has no theme
// control); they live behind View -> Appearance, opened as this popover under the View button.
//
// Both rows are the same FerrousSegmented controls the bar used to carry, so the focus ring,
// the Accessible names and the verify probes (buttonAt / visualFocus / ring width) are the
// same objects in a new place. The glass-level row shows only on Studio Glass, and no longer
// depends on window width: the popover always has room for it.
//
// Keyboard: the popover opens with focus on the current theme segment; Escape closes it and
// the opener gives focus back to the View button.
Popup {
    id: pop

    signal dismissed()

    padding: Theme.space4
    modal: false
    focus: true
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
    implicitWidth: Math.max(Theme.scaled(300), content.implicitWidth + 2 * padding)
    implicitHeight: content.implicitHeight + 2 * padding

    readonly property int themeIndex: Theme.style === Theme.Style.Glass ? 1
                                      : Theme.style === Theme.Style.Broadcast ? 2 : 0

    // --verify: the three theme segments, whatever the popover is showing.
    function themeButtons() {
        return [themeSwitch.buttonAt(0), themeSwitch.buttonAt(1), themeSwitch.buttonAt(2)]
    }

    function focusTheme(index) {
        const buttons = themeButtons()
        const button = buttons[Math.max(0, Math.min(buttons.length - 1, index))]
        button.forceActiveFocus(Qt.TabFocusReason)
        return button.visualFocus
    }

    function ringWidth(index) {
        const buttons = themeButtons()
        const button = buttons[Math.max(0, Math.min(buttons.length - 1, index))]
        return button.background.border.width
    }

    onOpened: {
        const current = themeSwitch.buttonAt(pop.themeIndex)
        if (current)
            current.forceActiveFocus(Qt.TabFocusReason)
    }
    onClosed: pop.dismissed()

    background: Rectangle {
        color: Theme.popupFill
        radius: Theme.radiusControl
        border.width: Theme.borderWidth
        border.color: Theme.border
    }

    contentItem: FocusScope {
        implicitWidth: content.implicitWidth
        implicitHeight: content.implicitHeight

        Accessible.role: Accessible.Pane
        Accessible.name: qsTr("Appearance")

        ColumnLayout {
            id: content
            anchors.fill: parent
            spacing: Theme.space3

            Text {
                text: qsTr("APPEARANCE")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.weight: Font.DemiBold
                font.letterSpacing: 1.2
            }

            Text {
                text: qsTr("Theme")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
            }

            FerrousSegmented {
                id: themeSwitch
                segmentHeight: Theme.controlMd
                model: [
                    { label: qsTr("Graphite"), width: 84,
                      accessibleName: qsTr("Graphite theme") },
                    { label: qsTr("Studio Glass"), width: 104,
                      accessibleName: qsTr("Studio Glass theme") },
                    { label: qsTr("Broadcast"), width: 92,
                      accessibleName: qsTr("Broadcast theme") }
                ]
                currentIndex: pop.themeIndex
                onActivated: function (index) {
                    Theme.style = index === 0 ? Theme.Style.Graphite
                                : index === 1 ? Theme.Style.Glass
                                              : Theme.Style.Broadcast
                }
            }

            Text {
                visible: Theme.style === Theme.Style.Glass
                text: qsTr("Glass level")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
            }

            FerrousSegmented {
                id: glassSwitch
                visible: Theme.style === Theme.Style.Glass
                segmentHeight: Theme.controlMd
                model: [
                    { label: qsTr("Solid"), width: 84,
                      accessibleName: qsTr("Glass: solid panels") },
                    { label: qsTr("Light"), width: 84,
                      accessibleName: qsTr("Glass: light") },
                    { label: qsTr("Full"), width: 84,
                      accessibleName: qsTr("Glass: full") }
                ]
                currentIndex: Theme.glassLevel
                onActivated: function (index) { Theme.glassLevel = index }
            }

            Text {
                Layout.maximumWidth: Theme.scaled(260)
                text: qsTr("Keys 1, 2 and 3 switch theme from anywhere.")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
            }
        }
    }
}
