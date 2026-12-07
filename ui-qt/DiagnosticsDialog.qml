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
// A Popup in the overlay layer: no dock, no native child HWND. Chrome is the
// shared FerrousDialog surface (C13). The body uses the recovery mockup's
// language (docs/mockups/ui-recovery.html §1): a quiet read-only banner, a
// bordered contents block listed like the log tail, and the redaction facts as
// their own block - severity tints only, never the on-air red. There is no
// Copy report here: this dialog's one job is the consent preview and the local
// bundle, so nothing claims to send anything.
FerrousDialog {
    id: diagnosticsDialog

    property string lastAction: ""

    implicitWidth: 900
    implicitHeight: 660
    title: qsTr("Save diagnostics")
    subtitle: qsTr("A local support bundle you attach to a bug report yourself")
    objectName: "diagnosticsDialog"
    footerText: diagnosticsDialog.stateText()
    footerTextWarn: diagnosticsBridge.state === "error"
                    || diagnosticsBridge.state === "stale"

    function openDialog() {
        open()
        forceActiveFocus()
        if (diagnosticsBridge.available)
            diagnosticsBridge.preview()
    }

    function closeDialog() {
        close()
    }

    onAccepted: {
        if (diagnosticsBridge.canWrite && !diagnosticsBridge.writing)
            diagnosticsBridge.writeBundle()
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
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
        font.weight: Font.DemiBold
    }

    component Chip: Rectangle {
        id: chip
        property string label: ""
        property color ink: Theme.muted
        implicitWidth: chipText.implicitWidth + 14
        implicitHeight: 20
        width: implicitWidth
        height: implicitHeight
        radius: Theme.pill(height)
        color: Qt.rgba(chip.ink.r, chip.ink.g, chip.ink.b, 0.10)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(chip.ink.r, chip.ink.g, chip.ink.b, 0.42)

        Text {
            id: chipText
            anchors.centerIn: parent
            text: chip.label
            color: chip.ink
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
        }
    }

    headerActions: [
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: diagnosticsDialog.closeDialog()
        }
    ]

    footerActions: [
        FerrousButton {
            text: qsTr("Refresh preview")
            compact: true
            enabled: diagnosticsBridge.available && !diagnosticsBridge.previewing
                     && !diagnosticsBridge.writing
            onClicked: diagnosticsBridge.preview()
        },
        FerrousButton {
            text: qsTr("Show in folder")
            compact: true
            enabled: diagnosticsBridge.writtenPath !== ""
            onClicked: diagnosticsBridge.reveal()
        },
        FerrousButton {
            text: diagnosticsBridge.writing ? qsTr("Saving…")
                  : diagnosticsBridge.state === "written" ? qsTr("Saved")
                                                         : qsTr("Save bundle")
            accent: diagnosticsBridge.state !== "written"
            implicitHeight: Theme.controlMd
            enabled: diagnosticsBridge.canWrite && !diagnosticsBridge.writing
            onClicked: diagnosticsBridge.writeBundle()
        }
    ]

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // ------------------------------------------------------ privacy band
        Item {
            Layout.fillWidth: true
            Layout.preferredHeight: 48

            Rectangle {
                width: 8
                height: 8
                radius: 4
                x: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                color: diagnosticsBridge.state === "error" ? Theme.warn : Theme.ok
            }

            Text {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6 + 8 + Theme.space3
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("Saved on this computer only. Nothing is sent. You attach it "
                           + "yourself. Open the .zip before sharing - paths and log lines "
                           + "can contain your Windows user name.")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // -------------------------------------------------------------- body
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0

            // ---- bundle contents
            Column {
                Layout.preferredWidth: 560
                Layout.fillHeight: true
                spacing: 0

                Item {
                    width: parent.width
                    height: 30

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space6
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("BUNDLE CONTENTS (%1 FILE(S))")
                              .arg(diagnosticsBridge.fileCount)
                    }

                    SectionLabel {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space6
                        anchors.verticalCenter: parent.verticalCenter
                        text: diagnosticsBridge.totalText + qsTr(" UNCOMPRESSED")
                    }
                }

                Rectangle {
                    id: fileCard
                    x: Theme.space6
                    width: parent.width - Theme.space6 * 2
                    height: Math.max(0, parent.height - 30 - 34)
                    radius: Theme.radiusSm
                    color: Theme.bg
                    border.width: Theme.borderWidth
                    border.color: Theme.border

                    Column {
                        anchors.fill: parent
                        spacing: 0

                        Item {
                            width: parent.width
                            height: 22

                            Row {
                                anchors.fill: parent
                                anchors.leftMargin: Theme.space3
                                anchors.rightMargin: Theme.space3
                                spacing: Theme.space3

                                SectionLabel {
                                    width: parent.width - 176
                                    text: qsTr("FILE")
                                    anchors.verticalCenter: parent.verticalCenter
                                }

                                SectionLabel {
                                    width: 90
                                    text: qsTr("KIND")
                                    anchors.verticalCenter: parent.verticalCenter
                                }

                                SectionLabel {
                                    width: 70
                                    horizontalAlignment: Text.AlignRight
                                    text: qsTr("SIZE")
                                    anchors.verticalCenter: parent.verticalCenter
                                }
                            }
                        }

                        Rectangle {
                            width: parent.width
                            height: Theme.dividerWidth
                            color: Theme.lineSoft
                        }

                        ListView {
                            id: fileList
                            width: parent.width
                            height: Math.max(0, parent.height - 22 - Theme.dividerWidth)
                            clip: true
                            model: diagnosticsBridge.files
                            boundsBehavior: Flickable.StopAtBounds

                            delegate: Item {
                                width: fileList.width
                                height: 22

                                Row {
                                    anchors.fill: parent
                                    anchors.leftMargin: Theme.space3
                                    anchors.rightMargin: Theme.space3
                                    spacing: Theme.space3

                                    Text {
                                        width: parent.width - 176
                                        text: modelData.path
                                        color: Theme.text
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontTable
                                        elide: Text.ElideMiddle
                                        anchors.verticalCenter: parent.verticalCenter
                                    }

                                    Text {
                                        width: 90
                                        text: modelData.kind
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        elide: Text.ElideRight
                                        anchors.verticalCenter: parent.verticalCenter
                                    }

                                    Text {
                                        width: 70
                                        horizontalAlignment: Text.AlignRight
                                        text: modelData.sizeText
                                        color: Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        anchors.verticalCenter: parent.verticalCenter
                                    }
                                }

                                Rectangle {
                                    width: parent.width
                                    height: Theme.dividerWidth
                                    y: parent.height - height
                                    color: Theme.lineSoft
                                    visible: index < fileList.count - 1
                                }
                            }

                            Text {
                                anchors.centerIn: parent
                                visible: fileList.count === 0
                                text: diagnosticsBridge.previewing ? qsTr("Building preview…")
                                                                  : qsTr("No preview.")
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                            }
                        }
                    }
                }

                Item {
                    width: parent.width
                    height: 34

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space6
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space6
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("Destination: ")
                              + (diagnosticsBridge.outputPath !== ""
                                 ? diagnosticsBridge.outputPath : "-")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideMiddle
                    }
                }
            }

            Rectangle {
                Layout.preferredWidth: Theme.dividerWidth
                Layout.fillHeight: true
                color: Theme.lineSoft
            }

            // ---- hidden fields + warnings + notes
            Column {
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 0

                Item {
                    width: parent.width
                    height: 30

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("HIDDEN BEFORE WRITING (%1)")
                              .arg(diagnosticsBridge.redacted.length)
                    }

                    Chip {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        label: diagnosticsBridge.redacted.length === 0
                               ? "nothing found" : "redacted"
                        ink: diagnosticsBridge.redacted.length === 0
                             ? Theme.faint : Theme.ok
                    }
                }

                ScrollView {
                    // Page Up/Down and Home/End belong to the scroll area, not to a
                    // focused child: the pane is its own Tab stop and moves its own flickable
                    // (measured: with the flickable focused, Page Down left contentY at 0).
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Pane
                    Accessible.name: qsTr("Diagnostics detail")
                    Keys.onPressed: function (event) {
                        if (!contentItem)
                            return
                        const page = Math.max(40, height * 0.9)
                        const maxY = Math.max(0, contentItem.contentHeight - contentItem.height)
                        if (event.key === Qt.Key_PageDown) {
                            contentItem.contentY = Math.min(maxY, contentItem.contentY + page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_PageUp) {
                            contentItem.contentY = Math.max(0, contentItem.contentY - page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Home) {
                            contentItem.contentY = 0
                            event.accepted = true
                        } else if (event.key === Qt.Key_End) {
                            contentItem.contentY = maxY
                            event.accepted = true
                        }
                    }
                    width: parent.width - Theme.space5 * 2
                    height: 120
                    x: Theme.space5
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
                                text: "· " + modelData
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                            }
                        }

                        Text {
                            width: parent.width
                            visible: diagnosticsBridge.redacted.length === 0
                            text: qsTr("Nothing named like a secret was found.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }
                    }
                }

                Item {
                    width: parent.width
                    height: 30

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("HEADS UP (%1)").arg(diagnosticsBridge.warnings.length)
                        color: diagnosticsBridge.warnings.length > 0 ? Theme.warn
                                                                     : Theme.faint
                    }
                }

                ScrollView {
                    // Page Up/Down and Home/End belong to the scroll area, not to a
                    // focused child: the pane is its own Tab stop and moves its own flickable
                    // (measured: with the flickable focused, Page Down left contentY at 0).
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Pane
                    Accessible.name: qsTr("Diagnostics files")
                    Keys.onPressed: function (event) {
                        if (!contentItem)
                            return
                        const page = Math.max(40, height * 0.9)
                        const maxY = Math.max(0, contentItem.contentHeight - contentItem.height)
                        if (event.key === Qt.Key_PageDown) {
                            contentItem.contentY = Math.min(maxY, contentItem.contentY + page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_PageUp) {
                            contentItem.contentY = Math.max(0, contentItem.contentY - page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Home) {
                            contentItem.contentY = 0
                            event.accepted = true
                        } else if (event.key === Qt.Key_End) {
                            contentItem.contentY = maxY
                            event.accepted = true
                        }
                    }
                    width: parent.width - Theme.space5 * 2
                    height: 84
                    x: Theme.space5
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
                                font.pixelSize: Theme.fontMeta
                                lineHeight: Theme.leadingMeta
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }

                        Text {
                            width: parent.width
                            visible: diagnosticsBridge.warnings.length === 0
                            text: qsTr("No warnings.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }
                    }
                }

                Item {
                    width: parent.width
                    height: 30

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("YOUR NOTES (OPTIONAL)")
                    }
                }

                Rectangle {
                    width: parent.width - Theme.space5 * 2
                    height: Math.max(0, parent.height - 30 - 120 - 30 - 84 - 30
                                     - Theme.space4)
                    x: Theme.space5
                    radius: Theme.radiusControl
                    color: Theme.surface
                    border.width: notesArea.activeFocus ? Theme.focusWidth : Theme.borderWidth
                    border.color: notesArea.activeFocus ? Theme.accent : Theme.fieldEdge

                    FerrousArea {
                        id: notesArea
                        bare: true
                        anchors.fill: parent
                        anchors.margins: Theme.space3
                        text: diagnosticsBridge.notes
                        placeholderText: qsTr("What happened? Steps, expected result. "
                                              + "Included word for word; a known secret is "
                                              + "still scrubbed.")
                        wrapMode: TextArea.Wrap
                        onTextChanged: {
                            if (text !== diagnosticsBridge.notes)
                                diagnosticsBridge.notes = text
                        }
                    }
                }
            }
        }
    }
}
