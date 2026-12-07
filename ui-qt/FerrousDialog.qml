import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The one modal surface (docs/UI-REFRESH.md §4 C13, level 2 elevation).
//
// 52 px header (title 16/600 + subtitle 11/16) with an action slot and a close key, a body slot,
// and a 52 px footer (1 px rule, secondary/status on the left, actions on the
// right). Opaque modalFill, radiusPanel, 1 px border, a stacked-quad shadow and
// a tinted scrim replace the flat bordered Popup each dialog used to draw.
//
// Escape closes (Popup.closePolicy); Return emits accepted() from anywhere in
// the dialog. The content is a FocusScope, so Tab/Backtab cycle inside the
// dialog rather than escaping to the workspace behind it.
//
// Usage:
//   FerrousDialog {
//       implicitWidth: 900; implicitHeight: 620
//       title: "Pre-flight checks"; subtitle: "…"
//       headerActions: [ FerrousButton { … } ]
//       footerActions: [ FerrousButton { … } ]
//       Column { anchors.fill: parent; … }      // body (default property)
//   }
Popup {
    id: dialog

    property string title: ""
    property string subtitle: ""
    property int headerHeight: 52
    property int footerHeight: 52
    // The 24 px close key at the header's trailing edge (docs/mockups/ui-chrome.html ".x").
    // Escape still closes; the key is the pointer route and a named Tab stop.
    property bool showClose: true
    property bool showFooter: true
    // Optional quiet text at the footer's leading edge (status/summary).
    property string footerText: ""
    property bool footerTextWarn: false

    // Slots. headerActions = trailing header buttons; footerActions = trailing
    // footer buttons; the default property is the body.
    default property alias body: bodyHost.data
    property alias headerActions: headerActionsRow.data
    property alias footerActions: footerActionsRow.data
    property alias footerLead: footerLeadRow.data

    signal accepted()
    signal cancelled()

    parent: Overlay.overlay
    anchors.centerIn: parent
    implicitWidth: 760
    implicitHeight: 620
    width: Math.max(320,
                    Math.min(implicitWidth, (parent ? parent.width : implicitWidth) - 48))
    height: Math.max(240,
                     Math.min(implicitHeight, (parent ? parent.height : implicitHeight) - 48))
    modal: true
    // The scrim is the custom `Overlay.modal` below. `dim` must stay true: a
    // false dim suppresses the modal overlay entirely, so every dialog opened
    // over a fully bright workspace (the audit measured the dead code).
    dim: true
    focus: true
    padding: 0
    closePolicy: Popup.CloseOnEscape

    onClosed: dialog.cancelled()

    // True while the keyboard is in a multi-line editor (TextArea/TextEdit have a lineCount, a
    // single-line TextField does not). Return there is a newline, not "accept": the dialog-wide
    // shortcut used to take it first (docs/A11Y-GAPS.md §2, DiagnosticsDialog notes, the OBS
    // property form's text areas). Re-evaluated when the active focus item changes.
    readonly property bool editorHasFocus: {
        const root = dialog.contentItem
        const win = root ? root.Window.window : null
        const item = win ? win.activeFocusItem : null
        return item !== null && item !== undefined && typeof item.lineCount === "number"
    }

    // Enter anywhere in the dialog accepts it, except in a multi-line editor.
    // Escape is handled by closePolicy.
    Shortcut {
        sequence: "Return"
        enabled: dialog.visible && !dialog.editorHasFocus
        onActivated: dialog.accepted()
    }

    Overlay.modal: Rectangle { color: Theme.scrim }

    background: Item {
        // A stacked-quad shadow: three static translucent surfaces, no blur pass
        // (docs/GPU-BUDGET.md: dialogs may not add a render pass).
        Rectangle {
            anchors.fill: surface
            anchors.margins: -Theme.space2
            y: Theme.space1
            radius: surface.radius + Theme.space2
            color: Theme.shadowModal
            opacity: 0.35
            z: -2
        }
        Rectangle {
            anchors.fill: surface
            anchors.margins: -Theme.space1
            y: Theme.space2
            radius: surface.radius + Theme.space1
            color: Theme.shadowModal
            opacity: 0.45
            z: -1
        }

        Rectangle {
            id: surface
            anchors.fill: parent
            color: Theme.modalFill
            radius: Theme.radiusPanel
            border.width: Theme.borderWidth
            border.color: Theme.border
        }
    }

    contentItem: FocusScope {
        // Every modal dialog in the shell announces itself as a dialog with its
        // own title, and states the two shortcuts the surface implements
        // (Escape closes via closePolicy, Return accepts via the Shortcut above).
        Accessible.role: Accessible.Dialog
        Accessible.name: dialog.title
        Accessible.description: qsTr("Press Escape to close, Return to accept.")
        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // ------------------------------------------------------ header
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.headerHeight

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space6
                    anchors.rightMargin: Theme.space4
                    spacing: Theme.space3

                    Column {
                        Layout.fillWidth: true
                        spacing: Theme.space1

                        Text {
                            width: parent.width
                            text: dialog.title
                            color: Theme.text
                            font.family: Theme.displayFont
                            font.pixelSize: Theme.fontHeading
                            font.weight: Font.DemiBold
                            elide: Text.ElideRight
                        }

                        Text {
                            width: parent.width
                            visible: text !== ""
                            text: dialog.subtitle
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            lineHeight: 16
                            lineHeightMode: Text.FixedHeight
                            elide: Text.ElideRight
                        }
                    }

                    Row {
                        id: headerActionsRow
                        spacing: Theme.space2
                        Layout.alignment: Qt.AlignVCenter
                    }

                    FerrousButton {
                        visible: dialog.showClose
                        iconOnly: true
                        iconName: "close"
                        implicitHeight: Theme.controlSm
                        implicitWidth: Theme.controlSm
                        Layout.alignment: Qt.AlignVCenter
                        Accessible.name: qsTr("Close %1").arg(dialog.title)
                        FerrousToolTip {
                            text: qsTr("Close (Esc)")
                            shown: parent.hovered
                        }
                        onClicked: dialog.close()
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // -------------------------------------------------------- body
            Item {
                id: bodyHost
                Layout.fillWidth: true
                Layout.fillHeight: true
            }

            // ------------------------------------------------------ footer
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.showFooter ? Theme.dividerWidth : 0
                color: Theme.lineSoft
                visible: dialog.showFooter
            }

            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.showFooter ? dialog.footerHeight : 0
                visible: dialog.showFooter

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space6
                    anchors.rightMargin: Theme.space4
                    spacing: Theme.space3

                    Row {
                        id: footerLeadRow
                        spacing: Theme.space3
                        Layout.alignment: Qt.AlignVCenter
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: text !== ""
                        text: dialog.footerText
                        color: dialog.footerTextWarn ? Theme.warn : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }

                    Row {
                        id: footerActionsRow
                        spacing: Theme.space2
                        Layout.alignment: Qt.AlignVCenter
                    }
                }
            }
        }
    }
}
