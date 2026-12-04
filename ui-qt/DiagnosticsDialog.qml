import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Save diagnostics — the support bundle consent dialog.
//
// Opening calls `ferrous_diag_preview_json` (through DiagnosticsBridge) and
// shows exactly what a bundle would contain: every member with its uncompressed
// size, the redacted field names, the warnings and the destination. "Save
// bundle" is the only write, and it re-checks that the config still matches the
// preview. Nothing is uploaded; "Show in folder" is Explorer /select.
//
// A Popup in the overlay layer: no dock, no native child HWND.
Popup {
    id: diagnosticsDialog

    property string lastAction: ""

    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.max(560, Math.min(900, (parent ? parent.width : 900) - 48))
    height: Math.max(420, Math.min(660, (parent ? parent.height : 660) - 48))
    modal: true
    dim: true
    focus: true
    padding: 0
    closePolicy: Popup.CloseOnEscape
    objectName: "diagnosticsDialog"

    function openDialog() {
        open()
        forceActiveFocus()
        if (diagnosticsBridge.available)
            diagnosticsBridge.preview()
    }

    function closeDialog() {
        close()
    }

    function stateColor() {
        if (diagnosticsBridge.state === "written")
            return Theme.ok
        if (diagnosticsBridge.state === "error")
            return Theme.rec
        if (diagnosticsBridge.state === "stale")
            return Theme.warn
        if (diagnosticsBridge.state === "preview")
            return Theme.accent
        return Theme.faint
    }

    function stateText() {
        if (diagnosticsBridge.state === "written")
            return "Bundle written - saved on this computer only."
        if (diagnosticsBridge.state === "error")
            return diagnosticsBridge.errorText
        if (diagnosticsBridge.state === "stale")
            return "Contents changed - refresh the preview before saving."
        if (diagnosticsBridge.previewing)
            return "Building the preview..."
        if (diagnosticsBridge.state === "preview")
            return "Preview only. Nothing has been written yet."
        return "Open the dialog to build the consent preview."
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
    }

    component Pill: Rectangle {
        id: pill
        property string label: ""
        property color ink: Theme.muted
        implicitWidth: pillText.implicitWidth + 18
        implicitHeight: 22
        radius: Theme.radiusSm
        color: Theme.panelFill
        border.width: 1
        border.color: Theme.border

        Text {
            id: pillText
            anchors.centerIn: parent
            text: pill.label
            color: pill.ink
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }
    }

    background: Rectangle {
        color: Theme.surface
        radius: Theme.radius
        border.width: 1
        border.color: Theme.border
    }

    contentItem: Item {
        implicitWidth: 900
        implicitHeight: 660

        Column {
            anchors.fill: parent
            spacing: 0

            // ---------------------------------------------------------- header
            Item {
                width: parent.width
                height: 58

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Text {
                        text: "Save diagnostics"
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontHeading
                        font.bold: true
                    }

                    Text {
                        text: "A local support bundle you attach to a bug report yourself"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    Pill {
                        label: "ABI " + (diagnosticsBridge.abiVersion !== ""
                                           ? diagnosticsBridge.abiVersion : "unavailable")
                    }

                    FerrousButton {
                        text: "Close"
                        compact: true
                        onClicked: diagnosticsDialog.closeDialog()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ------------------------------------------------- privacy banner
            Rectangle {
                width: parent.width
                height: 46
                color: Theme.panelFill

                Row {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    Rectangle {
                        width: 8
                        height: 8
                        radius: 4
                        color: diagnosticsBridge.state === "error" ? Theme.rec : Theme.ok
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    Text {
                        width: parent.width - 30
                        text: "Saved on this computer only. Nothing is sent. You attach it "
                              + "yourself. Open the .zip before sharing - paths and log lines "
                              + "can contain your Windows user name."
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ----------------------------------------------------------- body
            Row {
                width: parent.width
                height: parent.height - 58 - 1 - 46 - 1 - 64

                // ---- files
                Column {
                    width: 560
                    height: parent.height
                    spacing: 0

                    Item {
                        width: parent.width
                        height: 32
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 20
                            anchors.verticalCenter: parent.verticalCenter
                            text: "WHAT WILL BE INCLUDED (" + diagnosticsBridge.fileCount + " FILE(S))"
                        }
                        SectionLabel {
                            anchors.right: parent.right
                            anchors.rightMargin: 20
                            anchors.verticalCenter: parent.verticalCenter
                            text: diagnosticsBridge.totalText + " UNCOMPRESSED"
                        }
                    }

                    ListView {
                        id: fileList
                        width: parent.width - 40
                        height: parent.height - 32 - 42
                        x: 20
                        clip: true
                        model: diagnosticsBridge.files
                        boundsBehavior: Flickable.StopAtBounds

                        delegate: Item {
                            width: fileList.width
                            height: 30

                            Row {
                                anchors.fill: parent
                                spacing: Theme.space3

                                Text {
                                    width: parent.width - 180
                                    text: modelData.path
                                    color: Theme.text
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMeta
                                    elide: Text.ElideMiddle
                                    anchors.verticalCenter: parent.verticalCenter
                                }

                                Text {
                                    width: 90
                                    text: modelData.kind
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    anchors.verticalCenter: parent.verticalCenter
                                }

                                Text {
                                    width: 70
                                    horizontalAlignment: Text.AlignRight
                                    text: modelData.sizeText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    anchors.verticalCenter: parent.verticalCenter
                                }
                            }

                            Rectangle {
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.bottom: parent.bottom
                                height: 1
                                color: index < fileList.count - 1 ? Theme.lineSoft : "transparent"
                            }
                        }

                        Text {
                            anchors.centerIn: parent
                            visible: fileList.count === 0
                            text: diagnosticsBridge.previewing ? "Building preview..."
                                                               : "No preview."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }
                    }

                    Item {
                        width: parent.width
                        height: 42

                        Text {
                            anchors.left: parent.left
                            anchors.leftMargin: 20
                            anchors.right: parent.right
                            anchors.rightMargin: 20
                            anchors.verticalCenter: parent.verticalCenter
                            text: "Destination: " + (diagnosticsBridge.outputPath !== ""
                                                     ? diagnosticsBridge.outputPath : "-")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideMiddle
                        }
                    }
                }

                Rectangle {
                    width: 1
                    height: parent.height
                    color: Theme.lineSoft
                }

                // ---- hidden + warnings + notes
                Column {
                    width: parent.width - 561
                    height: parent.height
                    spacing: 0

                    Item {
                        width: parent.width
                        height: 32
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: "HIDDEN BEFORE WRITING (" + diagnosticsBridge.redacted.length + ")"
                        }
                    }

                    ScrollView {
                        width: parent.width - 36
                        height: 128
                        x: 18
                        clip: true
                        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                        contentWidth: availableWidth

                        Column {
                            width: parent.width
                            spacing: Theme.space1

                            Repeater {
                                model: diagnosticsBridge.redacted
                                delegate: Text {
                                    width: parent.width
                                    text: "- " + modelData
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }
                            }

                            Text {
                                width: parent.width
                                visible: diagnosticsBridge.redacted.length === 0
                                text: "Nothing named like a secret was found."
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }

                    Item {
                        width: parent.width
                        height: 28
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: "HEADS UP (" + diagnosticsBridge.warnings.length + ")"
                        }
                    }

                    ScrollView {
                        width: parent.width - 36
                        height: 90
                        x: 18
                        clip: true
                        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                        contentWidth: availableWidth

                        Column {
                            width: parent.width
                            spacing: Theme.space1

                            Repeater {
                                model: diagnosticsBridge.warnings
                                delegate: Text {
                                    width: parent.width
                                    text: "! " + modelData
                                    color: Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }
                            }

                            Text {
                                width: parent.width
                                visible: diagnosticsBridge.warnings.length === 0
                                text: "No warnings."
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }

                    Item {
                        width: parent.width
                        height: 28
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: "YOUR NOTES (OPTIONAL)"
                        }
                    }

                    Rectangle {
                        width: parent.width - 36
                        height: parent.height - 32 - 128 - 28 - 90 - 28 - 1
                        x: 18
                        radius: Theme.radiusSm
                        color: Theme.panelFill
                        border.width: 1
                        border.color: notesArea.activeFocus ? Theme.accent : Theme.border

                        TextArea {
                            id: notesArea
                            anchors.fill: parent
                            anchors.margins: 6
                            text: diagnosticsBridge.notes
                            color: Theme.text
                            placeholderText: "What happened? Steps, expected result. "
                                             + "Included word for word; a known secret is "
                                             + "still scrubbed."
                            placeholderTextColor: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            wrapMode: TextArea.Wrap
                            background: null
                            onTextChanged: {
                                if (text !== diagnosticsBridge.notes)
                                    diagnosticsBridge.notes = text
                            }
                        }
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ---------------------------------------------------------- footer
            Item {
                width: parent.width
                height: 64

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 380
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space2

                    Text {
                        width: parent.width
                        text: diagnosticsDialog.stateText()
                        color: diagnosticsDialog.stateColor()
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        visible: diagnosticsBridge.writtenPath !== ""
                        text: diagnosticsBridge.writtenPath
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideMiddle
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    FerrousButton {
                        text: "Refresh preview"
                        compact: true
                        enabled: diagnosticsBridge.available && !diagnosticsBridge.previewing
                                 && !diagnosticsBridge.writing
                        onClicked: diagnosticsBridge.preview()
                    }

                    FerrousButton {
                        text: "Show in folder"
                        compact: true
                        enabled: diagnosticsBridge.writtenPath !== ""
                        onClicked: diagnosticsBridge.reveal()
                    }

                    FerrousButton {
                        text: diagnosticsBridge.writing ? "Saving..."
                              : diagnosticsBridge.state === "written" ? "Saved"
                                                                     : "Save bundle"
                        accent: diagnosticsBridge.state !== "written"
                        compact: false
                        enabled: diagnosticsBridge.canWrite && !diagnosticsBridge.writing
                        onClicked: diagnosticsBridge.writeBundle()
                    }
                }
            }
        }
    }
}
