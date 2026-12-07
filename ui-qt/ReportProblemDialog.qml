import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// "Report a problem" — the guided version of Save diagnostics.
//
// It does not own a bridge or any archive logic: the one bundle comes from the
// same DiagnosticsBridge the Save diagnostics dialog uses (preview() on open,
// writeBundle() for the only write, reveal() for Explorer /select). The value
// this dialog adds is the sequence and the plain statement of the privacy model:
// the bundle stays local, nothing is uploaded, known secrets are scrubbed, and
// the operator attaches the .zip to a GitHub issue themselves.
FerrousDialog {
    id: reportDialog

    property bool issuesOpened: false
    property bool revealFailed: false

    signal diagnosticsRequested()

    implicitWidth: 620
    implicitHeight: 520
    title: qsTr("Report a problem")
    subtitle: qsTr("Save a local bundle, attach it to a GitHub issue yourself")
    objectName: "reportProblemDialog"
    footerText: reportDialog.stateText()
    footerTextWarn: diagnosticsBridge.state === "error"
                    || diagnosticsBridge.state === "stale"
                    || reportDialog.revealFailed

    function openDialog() {
        reportDialog.issuesOpened = false
        reportDialog.revealFailed = false
        open()
        forceActiveFocus()
        if (diagnosticsBridge.available)
            diagnosticsBridge.preview()
    }

    function stateText() {
        if (!diagnosticsBridge.available)
            return qsTr("Diagnostics is unavailable in this build; the issue page still works.")
        if (diagnosticsBridge.state === "written")
            return qsTr("Bundle saved on this computer. Nothing has been sent.")
        if (diagnosticsBridge.state === "error")
            return diagnosticsBridge.errorText
        if (diagnosticsBridge.state === "stale")
            return qsTr("Contents changed - save a fresh bundle before attaching it.")
        if (diagnosticsBridge.previewing)
            return qsTr("Checking what the bundle would contain...")
        if (diagnosticsBridge.state === "preview")
            return qsTr("Preview ready. The bundle is written only when you choose Save bundle.")
        return qsTr("Open to build the consent preview. Nothing is written until you save.")
    }

    function reveal() {
        reportDialog.revealFailed = !diagnosticsBridge.reveal()
    }

    function openIssues() {
        reportDialog.issuesOpened = Qt.openUrlExternally(
            "https://github.com/KelboLive/FerrousStudio/issues")
    }

    onAccepted: {
        if (diagnosticsBridge.available && diagnosticsBridge.canWrite
                && !diagnosticsBridge.writing)
            diagnosticsBridge.writeBundle()
    }

    headerActions: [
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: reportDialog.close()
        }
    ]

    footerActions: [
        FerrousButton {
            text: qsTr("Show in folder")
            compact: true
            enabled: diagnosticsBridge.writtenPath !== ""
            onClicked: reportDialog.reveal()
        },
        FerrousButton {
            text: qsTr("Open GitHub issues")
            accent: true
            implicitHeight: Theme.controlMd
            onClicked: reportDialog.openIssues()
        }
    ]

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 52
            color: "transparent"

            Rectangle {
                width: 8
                height: 8
                radius: 4
                x: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                color: Theme.ok
            }

            Text {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6 + 8 + Theme.space3
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("Nothing is uploaded automatically. The bundle stays on this "
                           + "computer until you attach it to an issue yourself. Known "
                           + "secrets are removed before the .zip is written; open it and "
                           + "check it before sharing.")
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

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.margins: Theme.space6
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: qsTr("1. Save the bundle below")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("It contains the settings (redacted), the engine's log tail, "
                           + "the collection, environment details and any notes you add in "
                           + "Save diagnostics. That dialog lists every file in its preview "
                           + "before anything is written.")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("2. Describe what happened")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Open the issue page, say what you did, what you expected and "
                           + "what happened, and attach the .zip. A crash report is most "
                           + "useful with the last few lines of the engine log, which the "
                           + "bundle already carries.")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("3. Attach the file to the issue")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Show in folder opens Explorer with the saved .zip selected. "
                           + "There is no upload step in Ferrous Studio.")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                lineHeight: Theme.leadingTable
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Math.max(0, summaryColumn.implicitHeight + Theme.space3 * 2)
                radius: Theme.radiusSm
                color: Theme.bg
                border.width: Theme.borderWidth
                border.color: Theme.border

                Column {
                    id: summaryColumn
                    anchors.fill: parent
                    anchors.margins: Theme.space3
                    spacing: Theme.space1

                    Text {
                        width: parent.width
                        text: diagnosticsBridge.available
                              ? qsTr("Bundle: %1 file(s), %2 uncompressed")
                                    .arg(diagnosticsBridge.fileCount)
                                    .arg(diagnosticsBridge.totalText)
                              : qsTr("Diagnostics bridge unavailable")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        text: diagnosticsBridge.writtenPath !== ""
                              ? diagnosticsBridge.writtenPath
                              : diagnosticsBridge.outputPath !== ""
                                ? qsTr("Destination: %1").arg(diagnosticsBridge.outputPath)
                                : qsTr("Nothing has been written yet.")
                        color: diagnosticsBridge.writtenPath !== ""
                               ? Theme.muted : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideMiddle
                    }

                    Text {
                        width: parent.width
                        visible: reportDialog.issuesOpened
                        text: qsTr("The issue page was opened in your browser. "
                                   + "Ferrous Studio did not post anything.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        width: parent.width
                        visible: reportDialog.revealFailed
                        text: qsTr("Could not open Explorer for the bundle.")
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }
                }
            }

            Item {
                Layout.fillHeight: true
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.dividerWidth
            color: Theme.lineSoft
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space6
            Layout.rightMargin: Theme.space6
            Layout.topMargin: Theme.space3
            Layout.bottomMargin: Theme.space3
            spacing: Theme.space3

            FerrousButton {
                text: diagnosticsBridge.writing ? qsTr("Saving…")
                      : diagnosticsBridge.state === "written" ? qsTr("Saved")
                                                             : qsTr("Save bundle")
                accent: diagnosticsBridge.state !== "written"
                implicitHeight: Theme.controlMd
                enabled: diagnosticsBridge.available && diagnosticsBridge.canWrite
                         && !diagnosticsBridge.writing
                onClicked: diagnosticsBridge.writeBundle()
            }

            FerrousButton {
                text: qsTr("Save diagnostics…")
                compact: true
                onClicked: {
                    reportDialog.close()
                    reportDialog.diagnosticsRequested()
                }
            }

            Item {
                Layout.fillWidth: true
            }
        }
    }
}
