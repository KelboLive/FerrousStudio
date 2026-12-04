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
// A Popup in the overlay layer: no dock, no native child HWND.
Popup {
    id: preflightDialog

    property string lastAction: ""

    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.max(560, Math.min(900, (parent ? parent.width : 900) - 48))
    height: Math.max(420, Math.min(620, (parent ? parent.height : 620) - 48))
    modal: true
    dim: true
    focus: true
    padding: 0
    closePolicy: Popup.CloseOnEscape
    objectName: "preflightDialog"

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
        implicitHeight: 620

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
                        text: "Pre-flight checks"
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontHeading
                        font.bold: true
                    }

                    Text {
                        text: "FFmpeg, encoders, ingest reachability, recording folder and "
                              + "the OBS plugin host"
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
                        label: preflightDialog.verdictText()
                        ink: preflightDialog.statusColor(preflightBridge.verdict)
                    }

                    Pill {
                        label: "ABI " + (preflightBridge.abiVersion !== ""
                                           ? preflightBridge.abiVersion : "unavailable")
                    }

                    FerrousButton {
                        text: "Close"
                        compact: true
                        onClicked: preflightDialog.closeDialog()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // -------------------------------------------------------- summary
            Item {
                width: parent.width
                height: 62

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space2

                    Text {
                        width: parent.width
                        text: preflightBridge.available
                              ? (preflightBridge.state === "running"
                                 ? "Running " + preflightBridge.rows.length + " checks..."
                                 : preflightDialog.summaryText()
                                   + "  -  " + preflightBridge.elapsedMs + " ms")
                              : "Pre-flight bridge unavailable"
                        color: preflightBridge.available ? Theme.text : Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        text: "config: " + (preflightBridge.configSummary !== ""
                                            ? preflightBridge.configSummary : "-")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideMiddle
                    }

                    Text {
                        width: parent.width
                        visible: preflightBridge.errorText !== ""
                        text: "error: " + preflightBridge.errorText
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ----------------------------------------------------------- rows
            ScrollView {
                width: parent.width
                height: parent.height - 58 - 1 - 62 - 1 - 62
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
                            height: 62
                            color: index % 2 === 0 ? Theme.panelFill : "transparent"

                            Row {
                                anchors.left: parent.left
                                anchors.leftMargin: 20
                                anchors.right: parent.right
                                anchors.rightMargin: 20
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
                                    spacing: Theme.space2

                                    Row {
                                        spacing: Theme.space3

                                        Text {
                                            text: modelData.label
                                            color: Theme.text
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            font.bold: true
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
                                              ? modelData.fix : "Open Settings"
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
                                        text: "Open folder"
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
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ---------------------------------------------------------- footer
            Item {
                width: parent.width
                height: 62

                Text {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 240
                    anchors.verticalCenter: parent.verticalCenter
                    text: "The run only reads. Fix buttons open Settings, focus a field, or "
                          + "show the folder; the one write the service does is creating a "
                          + "missing recording folder."
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                    maximumLineCount: 3
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    FerrousButton {
                        text: preflightBridge.state === "running" ? "Checking..." : "Re-run"
                        compact: false
                        accent: true
                        enabled: preflightBridge.available
                                 && preflightBridge.state !== "running"
                        onClicked: preflightBridge.start()
                    }

                    FerrousButton {
                        text: "Close"
                        compact: false
                        onClicked: preflightDialog.closeDialog()
                    }
                }
            }
        }
    }
}
