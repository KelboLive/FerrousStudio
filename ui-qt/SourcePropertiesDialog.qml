import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// SourcePropertiesDialog — Properties, rebuilt as a staged modal
// (docs/mockups/ui-vertical-studio.html, "Properties is a dialog, not a dock";
// frame measured in docs/mockups/ui-chrome.html §02: 52 px header, body slot,
// 52 px footer, Esc closes, Return accepts).
//
// The dialog owns no data and calls no bridge. Everything it shows comes from
// the caller's bindings; everything it asks for leaves as a signal. The body
// is the caller's editor (today `SourceEditor`), and the footer drives it
// through the small staging protocol documented in NOTES.md:
//
//   editor.apply()        optional — commit the draft (OK, when canApply())
//   editor.create()       optional — commit a new source (OK, when canCreate())
//   editor.reload()       optional — re-read the engine and drop the draft (Cancel)
//   editor.canApply()     optional — is there a staged change to write?
//   editor.canCreate()    optional — is a staged new source ready?
//   editor.dirty          optional — fallback gate when there is no canApply()
//
// Without the optional members the dialog still works: it only emits
// applyRequested() / discardRequested() and the caller does the write.
//
// Usage (drop the file next to SourceEditor.qml, Theme.qml and FerrousButton.qml):
//
//   SourcePropertiesDialog {
//       id: propsDialog
//       sourceName: root.sourceData.name
//       kindLabel: root.sourceData.kindLabel
//       editor: propsEditor
//       onApplyRequested: root.applySource()
//       onDiscardRequested: root.forgetDraft()
//       SourceEditor { id: propsEditor; anchors.fill: parent; sourceId: root.selectedSourceId }
//   }
//   propsDialog.open()
Popup {
    id: dialog

    // ------------------------------------------------------------ caller data
    property string title: qsTr("Properties")
    // Quiet second line under the title (id, address, error). Empty by default.
    property string subtitle: ""
    // The two chips the mockup puts in the header. Empty hides one.
    property string sourceName: ""
    property string kindLabel: ""
    // The quiet text in the middle of the footer.
    property string footerNote: qsTr("Changes stage until OK · Cancel leaves the source as it was")
    property bool footerNoteWarn: false

    // The staged editor. Defaults to the first child of the body slot.
    property var editor: null
    // Optional explicit first field (an Item that can take focus). Falls back
    // to the first editable text input found inside the editor.
    property var firstField: null
    // Set false to keep the dialog open after OK (the caller closes it once the
    // bridge confirms). Default: OK closes.
    property bool closeOnApply: true
    // The body slot is flush; the hosted editor owns its own padding
    // (SourceEditor uses Theme.pad). Set this to add padding around it.
    property int bodyPadding: 0

    default property alias body: bodyHost.data

    signal applyRequested()
    signal discardRequested()

    // True once OK ran, so a repeated close() cannot discard the draft.
    property bool committed: false

    // ------------------------------------------------------------------ frame
    property int headerHeight: 52
    property int footerHeight: 52

    parent: Overlay.overlay
    anchors.centerIn: parent
    implicitWidth: 520
    implicitHeight: 520
    width: Math.max(320, Math.min(implicitWidth, (parent ? parent.width : implicitWidth) - 48))
    height: Math.max(240, Math.min(implicitHeight, (parent ? parent.height : implicitHeight) - 48))
    modal: true
    dim: false
    focus: true
    padding: 0
    // No automatic close: Esc is handled below so it can never race the
    // footer's Cancel, and a stray click outside does not throw away a draft.
    closePolicy: Popup.NoAutoClose

    // ------------------------------------------------------------ staging API
    function stageItem() {
        if (dialog.editor !== null && dialog.editor !== undefined)
            return dialog.editor
        return bodyHost.children.length > 0 ? bodyHost.children[0] : null
    }

    function canApply() {
        const stage = stageItem()
        if (stage === null)
            return false
        if (typeof stage.canApply === "function")
            return stage.canApply()
        if (typeof stage.dirty === "boolean")
            return stage.dirty
        return true
    }

    // Create mode (SourceEditor's pick-first flow): the same footer can add a
    // source instead of patching one.
    function canCreate() {
        const stage = stageItem()
        return stage !== null && typeof stage.canCreate === "function" && stage.canCreate()
    }

    // OK. Applies only here: nothing before this point writes the engine.
    // With nothing staged it is a plain close (no write, no applyRequested),
    // so OK never traps the user the way a disabled primary would.
    function accept() {
        const stage = stageItem()
        if (dialog.canCreate() && stage !== null && typeof stage.create === "function") {
            stage.create()
            dialog.committed = true
            dialog.applyRequested()
            if (dialog.closeOnApply)
                dialog.close()
            return
        }
        const staged = dialog.canApply()
        if (staged && stage !== null && typeof stage.apply === "function")
            stage.apply()
        dialog.committed = true
        if (staged)
            dialog.applyRequested()
        if (dialog.closeOnApply)
            dialog.close()
    }

    // Cancel / Esc / the header close. The draft is never written; the editor
    // re-reads what the engine stored.
    function discard() {
        if (dialog.committed) {
            dialog.committed = false
            dialog.close()
            return
        }
        const stage = stageItem()
        if (stage !== null && typeof stage.reload === "function")
            stage.reload()
        dialog.discardRequested()
        dialog.close()
    }

    // "Focus starts in the first field" — a caller-named field wins, then a
    // focusFirstField() the editor may expose, then the first editable
    // TextInput/TextField in the tree.
    function firstTextInput(item) {
        if (item === null || item === undefined)
            return null
        if (typeof item.text !== "undefined" && typeof item.cursorPosition !== "undefined"
                && item.visible === true && item.enabled === true && item.readOnly !== true)
            return item
        const kids = item.children
        if (kids !== undefined && kids !== null) {
            for (let i = 0; i < kids.length; ++i) {
                const found = firstTextInput(kids[i])
                if (found !== null)
                    return found
            }
        }
        const inner = item.contentItem
        if (inner !== undefined && inner !== null && inner !== item)
            return firstTextInput(inner)
        return null
    }

    function focusFirstField() {
        if (dialog.firstField !== null && dialog.firstField !== undefined) {
            dialog.firstField.forceActiveFocus()
            return true
        }
        const stage = stageItem()
        if (stage !== null && typeof stage.focusFirstField === "function") {
            stage.focusFirstField()
            return true
        }
        const field = firstTextInput(stage !== null ? stage : bodyHost)
        if (field !== null) {
            field.forceActiveFocus()
            return true
        }
        return false
    }

    // ------------------------------------------------------------------- keys
    // Esc is Cancel, Return is OK. Return is a window shortcut, so it accepts
    // from a focused field too (the documented frame behaviour).
    Shortcut {
        sequence: StandardKey.Cancel
        enabled: dialog.visible
        onActivated: dialog.discard()
    }

    Shortcut {
        sequence: "Return"
        enabled: dialog.visible
        onActivated: dialog.accept()
    }

    onOpened: {
        dialog.committed = false
        Qt.callLater(dialog.focusFirstField)
    }

    Overlay.modal: Rectangle { color: Theme.scrim }

    background: Item {
        // Stacked quads, no blur pass (GPU-BUDGET: a dialog adds no pass).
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

    // ------------------------------------------------------------------- chip
    component Chip: Rectangle {
        id: chip

        property string label: ""

        implicitWidth: Math.min(180, chipText.implicitWidth + 12)
        implicitHeight: 20
        radius: Theme.pill(height)
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.lineSoft

        Text {
            id: chipText
            anchors.centerIn: parent
            width: Math.min(implicitWidth, chip.width - 12)
            text: chip.label
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
        }
    }

    contentItem: FocusScope {
        id: scope

        focus: true
        Accessible.role: Accessible.Dialog
        Accessible.name: dialog.title
        Accessible.description: qsTr("Press Escape to cancel, Return to apply.")

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // ------------------------------------------------------- header
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.headerHeight

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space5
                    anchors.rightMargin: Theme.space3
                    spacing: Theme.space3

                    Column {
                        Layout.fillWidth: true
                        spacing: 0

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
                            elide: Text.ElideRight
                        }
                    }

                    Chip {
                        visible: dialog.sourceName !== ""
                        label: dialog.sourceName
                    }

                    Chip {
                        visible: dialog.kindLabel !== ""
                        label: dialog.kindLabel
                    }

                    FerrousButton {
                        iconOnly: true
                        iconName: "close"
                        Accessible.name: qsTr("Close")
                        onClicked: dialog.discard()

                        FerrousToolTip {
                            text: qsTr("Close without applying · Esc")
                            shown: parent.hovered
                        }
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // --------------------------------------------------------- body
            Item {
                id: bodyHost

                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.margins: dialog.bodyPadding
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // ------------------------------------------------------- footer
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.footerHeight

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space5
                    anchors.rightMargin: Theme.space3
                    spacing: Theme.space3

                    FerrousButton {
                        text: qsTr("Cancel")
                        compact: true
                        onClicked: dialog.discard()
                    }

                    Text {
                        Layout.fillWidth: true
                        text: dialog.footerNote
                        color: dialog.footerNoteWarn ? Theme.warn : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                        horizontalAlignment: Text.AlignRight
                    }

                    FerrousButton {
                        text: qsTr("OK")
                        compact: true
                        accent: true
                        onClicked: dialog.accept()

                        FerrousToolTip {
                            text: dialog.canCreate() ? qsTr("Create the source · Return")
                                          : dialog.canApply() ? qsTr("Write the staged changes · Return")
                                                              : qsTr("Nothing staged — OK closes without writing")
                            shown: parent.hovered
                        }
                    }
                }
            }
        }
    }
}
