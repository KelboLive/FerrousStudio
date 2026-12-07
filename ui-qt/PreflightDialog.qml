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
// shared FerrousDialog surface (C13): scrim, 52 px header/footer, modalFill.
// The body follows docs/mockups/ui-firstrun.html §3: a verdict pill in the
// header (never a colour on the title), the summary counts + the config the run
// used, then one row per check with the engine's own detail and exactly one
// action. Row order is the crate's: ffmpeg, encoders, ingest, disk, OBS host.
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

    // pending | ok | warn | fail, printed under the name (mockup `.prow .stt`).
    function statusText(status) {
        return status === undefined || status === null || status === ""
               ? "PENDING" : ("" + status).toUpperCase()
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
        implicitWidth: pillRow.implicitWidth + 16
        implicitHeight: 20
        radius: Theme.pill(height)
        color: Qt.rgba(pill.ink.r, pill.ink.g, pill.ink.b, 0.12)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(pill.ink.r, pill.ink.g, pill.ink.b, 0.42)

        Row {
            id: pillRow
            anchors.centerIn: parent
            spacing: Theme.space1

            Rectangle {
                width: 5
                height: 5
                radius: Theme.pill(height)
                color: pill.ink
                anchors.verticalCenter: parent.verticalCenter
            }

            Text {
                text: pill.label
                color: pill.ink
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.weight: Font.DemiBold
                font.letterSpacing: 1
                anchors.verticalCenter: parent.verticalCenter
            }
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
                    font.pixelSize: Theme.fontMicro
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

                    delegate: Item {
                        id: checkRow
                        required property int index
                        required property var modelData
                        // The crate's fix sentence, or empty. A row with no fix
                        // (a healthy check, or a check that did not run) gets no
                        // action: the mockup draws one only on warn/fail rows.
                        readonly property string fixText: modelData.fix !== undefined
                                                          && modelData.fix !== null
                                                          ? "" + modelData.fix : ""
                        width: parent.width
                        height: 56

                        Rectangle {
                            width: parent.width
                            height: Theme.dividerWidth
                            y: parent.height - height
                            color: Theme.lineSoft
                            visible: checkRow.index < preflightBridge.rows.length - 1
                        }

                        Rectangle {
                            width: 8
                            height: 8
                            radius: 4
                            x: Theme.space6
                            y: Theme.space4 + Theme.space1
                            color: checkRow.modelData.status === "pending"
                                   ? Theme.faint
                                   : preflightDialog.statusColor(checkRow.modelData.status)
                            opacity: checkRow.modelData.status === "pending"
                                     ? Theme.disabledOpacity : 1.0
                        }

                        Column {
                            x: Theme.space6 + 8 + Theme.space4
                            width: parent.width - x - actionColumn.width - Theme.space4
                                   - Theme.space6
                            y: Theme.space2
                            spacing: Theme.space1

                            Row {
                                width: parent.width
                                spacing: Theme.space3

                                Text {
                                    text: checkRow.modelData.label
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    font.weight: Font.DemiBold
                                    elide: Text.ElideRight
                                }

                                Text {
                                    text: preflightDialog.statusText(checkRow.modelData.status)
                                    color: checkRow.modelData.status === "pending"
                                           ? Theme.faint
                                           : preflightDialog.statusColor(
                                                 checkRow.modelData.status)
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 1
                                    anchors.verticalCenter: parent.verticalCenter
                                }
                            }

                            Text {
                                width: parent.width
                                text: checkRow.modelData.detail
                                color: checkRow.modelData.status === "pending"
                                       ? Theme.faint : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                lineHeight: 14
                                lineHeightMode: Text.FixedHeight
                                elide: Text.ElideRight
                            }

                            // The mockup's `.todo` line: "Do this · ...". The fix
                            // sentence belongs here, not on the action button, so
                            // the detail keeps its width and the action stays a
                            // predictable "Open Settings".
                            Text {
                                width: parent.width
                                visible: checkRow.fixText !== ""
                                         && (checkRow.modelData.status === "warn"
                                             || checkRow.modelData.status === "fail")
                                text: checkRow.fixText
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }

                        Row {
                            id: actionColumn
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space6
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space2

                            FerrousButton {
                                text: qsTr("Open Settings")
                                compact: true
                                visible: checkRow.fixText !== ""
                                         && (checkRow.modelData.status === "warn"
                                             || checkRow.modelData.status === "fail")
                                enabled: preflightBridge.available
                                onClicked: {
                                    if (!preflightBridge.applyFix(checkRow.index))
                                        preflightDialog.lastAction = "No fix for "
                                                + checkRow.modelData.id
                                }
                            }

                            FerrousButton {
                                text: qsTr("Open folder")
                                compact: true
                                visible: checkRow.modelData.id === "disk"
                                         && checkRow.modelData.folder !== undefined
                                         && checkRow.modelData.folder !== ""
                                enabled: preflightBridge.available
                                onClicked: preflightBridge.openFolderForRow(checkRow.index)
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
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }
    }
}
