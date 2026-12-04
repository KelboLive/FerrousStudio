import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Pre-flight checks — the "will recording/streaming start?" step.
//
// Opens, starts one run in `ferrous_preflight_ffi.dll`, polls at 15 Hz and
// renders the five checks with their status, detail and fix text. Fix actions
// are safe only: open Settings on the relevant tab / focus the field, or show
// the recording folder. Nothing here deletes, moves or creates anything.
//
// A Popup in the overlay layer: no dock, no native child HWND. Chrome is the
// shared FerrousDialog surface (C13): scrim, 56 px header/footer, modalFill.
FerrousDialog {
    id: preflightDialog

    property string lastAction: ""

    implicitWidth: 900
    implicitHeight: 620
    title: qsTr("Pre-flight checks")
    subtitle: qsTr("FFmpeg, encoders, ingest reachability, recording folder and the "
                   + "OBS plugin host")
    objectName: "preflightDialog"
    footerText: preflightDialog.summaryLine()
    footerTextWarn: preflightBridge.verdict === "fail"

    function openDialog() {
        open()
        forceActiveFocus()
        // The first open starts a run; reopening (or a verify screenshot) keeps
        // the completed result readable. "Re-run" is the explicit restart.
        if (preflightBridge.available && preflightBridge.state === "idle")
            preflightBridge.start()
        // Opening Pre-flight always refreshes the cached Start gate too, so a
        // path fixed in Settings clears the banner without a relaunch. It is a
        // separate `ffmpeg` + `encoders` run on the library's worker.
        preflightBridge.recheckMedia()
    }

    function closeDialog() {
        preflightBridge.stop()
        close()
    }

    onClosed: preflightBridge.stop()
    onAccepted: {
        if (preflightBridge.available && preflightBridge.state !== "running")
            preflightBridge.start()
    }

    function statusColor(status) {
        if (status === "ok")
            return Theme.ok
        if (status === "warn")
            return Theme.warn
        if (status === "fail")
            return Theme.rec
        return Theme.faint
    }

    function verdictText() {
        if (preflightBridge.state === "running")
            return "CHECKING"
        if (preflightBridge.verdict === "ok")
            return "READY"
        if (preflightBridge.verdict === "warn")
            return "READY WITH WARNINGS"
        if (preflightBridge.verdict === "fail")
            return "BLOCKED"
        if (preflightBridge.verdict === "cancelled")
            return "CANCELLED"
        return "NOT RUN"
    }

    function summaryText() {
        const ok = preflightBridge.summary.ok
        const warn = preflightBridge.summary.warn
        const fail = preflightBridge.summary.fail
        if (ok === undefined && warn === undefined && fail === undefined)
            return preflightBridge.state === "running" ? "checks in progress" : "no result yet"
        return (ok === undefined ? 0 : ok) + " ok  -  "
                + (warn === undefined ? 0 : warn) + " warning(s)  -  "
                + (fail === undefined ? 0 : fail) + " failed"
    }

    function summaryLine() {
        if (!preflightBridge.available)
            return qsTr("Pre-flight bridge unavailable")
        if (preflightBridge.state === "running")
            return qsTr("Running %1 checks…").arg(preflightBridge.rows.length)
        return preflightDialog.summaryText() + "  -  " + preflightBridge.elapsedMs + " ms"
    }

    component Pill: Rectangle {
        id: pill
        property string label: ""
        property color ink: Theme.muted
        implicitWidth: pillText.implicitWidth + 18
        implicitHeight: 20
        radius: Theme.pill(height)
        color: Qt.rgba(pill.ink.r, pill.ink.g, pill.ink.b, 0.14)

        Text {
            id: pillText
            anchors.centerIn: parent
            text: pill.label
            color: pill.ink
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
        }
    }

    headerActions: [
        Pill {
            label: preflightDialog.verdictText()
            ink: preflightDialog.statusColor(preflightBridge.verdict)
        },
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: preflightDialog.closeDialog()
        }
    ]

    footerActions: [
        FerrousButton {
            text: preflightBridge.state === "running" ? qsTr("Checking…") : qsTr("Re-run")
            implicitHeight: Theme.controlMd
            accent: true
            enabled: preflightBridge.available && preflightBridge.state !== "running"
            onClicked: preflightBridge.start()
        },
        FerrousButton {
            text: qsTr("Close")
            implicitHeight: Theme.controlMd
            onClicked: preflightDialog.closeDialog()
        }
    ]

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // -------------------------------------------------------- summary
        Item {
            Layout.fillWidth: true
            Layout.preferredHeight: 56

            Column {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space1

                Text {
                    width: parent.width
                    text: preflightBridge.available
                          ? (preflightBridge.state === "running"
                             ? qsTr("Running %1 checks…").arg(preflightBridge.rows.length)
                             : preflightDialog.summaryText()
                               + "  -  " + preflightBridge.elapsedMs + " ms")
                          : qsTr("Pre-flight bridge unavailable")
                    color: preflightBridge.available ? Theme.text : Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    elide: Text.ElideRight
                }

                Text {
                    width: parent.width
                    text: qsTr("config: ") + (preflightBridge.configSummary !== ""
                                              ? preflightBridge.configSummary : "-")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideMiddle
                }

                Text {
                    width: parent.width
                    visible: preflightBridge.errorText !== ""
                    text: qsTr("error: ") + preflightBridge.errorText
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideRight
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ----------------------------------------------------------- rows
        ScrollView {
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Pre-flight checks")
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
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
            contentWidth: availableWidth

            Column {
                width: parent.width
                spacing: 0

                Repeater {
                    model: preflightBridge.rows

                    delegate: Rectangle {
                        width: parent.width
                        height: 56
                        color: index % 2 === 0 ? Theme.panelFill : "transparent"

                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: Theme.dividerWidth
                            color: Theme.lineSoft
                            visible: index < preflightBridge.rows.length - 1
                        }

                        Row {
                            anchors.left: parent.left
                            anchors.leftMargin: Theme.space6
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space6
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space4

                            Rectangle {
                                width: 8
                                height: 8
                                radius: 4
                                color: modelData.status === "pending"
                                       ? Theme.faint
                                       : preflightDialog.statusColor(modelData.status)
                                anchors.verticalCenter: parent.verticalCenter
                            }

                            Column {
                                width: parent.width - 300
                                spacing: Theme.space1

                                Row {
                                    spacing: Theme.space3

                                    Text {
                                        text: modelData.label
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontBody
                                        font.weight: Font.DemiBold
                                    }

                                    Text {
                                        text: modelData.status.toUpperCase()
                                        color: modelData.status === "pending"
                                               ? Theme.faint
                                               : preflightDialog.statusColor(
                                                     modelData.status)
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                }

                                Text {
                                    width: parent.width
                                    text: modelData.detail
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    elide: Text.ElideRight
                                }
                            }

                            Row {
                                width: 260
                                spacing: Theme.space3
                                anchors.verticalCenter: parent.verticalCenter

                                FerrousButton {
                                    text: modelData.fix !== undefined
                                          && modelData.fix !== null
                                          && modelData.fix !== ""
                                          ? modelData.fix : qsTr("Open Settings")
                                    compact: true
                                    visible: modelData.status === "warn"
                                             || modelData.status === "fail"
                                             || modelData.id === "disk"
                                             || modelData.id === "ingest"
                                    enabled: preflightBridge.available
                                    onClicked: {
                                        if (!preflightBridge.applyFix(index))
                                            preflightDialog.lastAction = "No fix for "
                                                    + modelData.id
                                    }
                                }

                                FerrousButton {
                                    text: qsTr("Open folder")
                                    compact: true
                                    visible: modelData.id === "disk"
                                             && modelData.folder !== undefined
                                             && modelData.folder !== ""
                                    enabled: preflightBridge.available
                                    onClicked: preflightBridge.openFolderForRow(index)
                                }
                            }
                        }
                    }
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // The run is read-only: say so once, at 10 px, instead of in the footer.
        Text {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space6
            Layout.rightMargin: Theme.space6
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space2
            text: qsTr("The run only reads. Fix buttons open Settings, focus a field, or show "
                       + "the folder; the one write the service does is creating a missing "
                       + "recording folder.")
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            lineHeight: 14
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }
    }
}
