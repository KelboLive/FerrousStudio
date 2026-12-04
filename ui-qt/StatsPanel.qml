import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Stats dock, engine-backed (ferrous_engine_stats_json + outputs snapshot).
//
// Readouts come from StatsBridge's grouped row models, so a 250 ms refresh
// updates delegate roles in place: the panel is never rebuilt, scroll position
// survives, and the "Choose stats" checkboxes keep their identity. Hidden rows
// are `visible: false`, which Qt Quick Layouts ignore, so the 1-4 column
// reflow closes the gap automatically.
//
// Progress bars appear only where a value has a natural ceiling (frame time as
// a share of the observed frame interval, CPU/GPU 0-100 %, memory shares);
// counters without a ceiling are plain readouts.
Rectangle {
    id: root

    // The ApplicationWindow that hosts the dock. A floating KDDW window has no
    // shared GlassBackdrop (README), so the panel falls back to the opaque
    // Theme.panel fill there instead of a translucent film over a white window.
    property var hostWindow: null
    readonly property bool detached: hostWindow !== null && root.window !== hostWindow

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)

    color: detached ? Theme.panel : Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    function statusColor(status) {
        if (status === "ok")
            return Theme.ok
        if (status === "warn")
            return Theme.warn
        if (status === "bad")
            return Theme.live
        if (status === "idle")
            return Theme.muted
        return Theme.text
    }

    function outputColor(stateText) {
        if (stateText === "LIVE")
            return Theme.ok
        if (stateText === "FAILED")
            return Theme.live
        if (stateText === "RECONNECTING" || stateText === "STARTING"
                || stateText === "STOPPING" || stateText === "DOWN")
            return Theme.warn
        return Theme.faint
    }

    onWidthChanged: statsBridge.setPanelWidth(width)

    Component.onCompleted: statsBridge.setPanelWidth(width)

    function openChoosePopup() {
        choosePopup.open()
    }

    function closeChoosePopup() {
        choosePopup.close()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        DockRail {
            Layout.fillWidth: true
            active: root.dockActive
            label: qsTr("Statistics")
            detail: statsBridge.stale
                    ? qsTr("Stale · %1").arg(statsBridge.sampleState)
                    : (verifyMode ? statsBridge.statusText : "")
            showEdit: true
            editGlyph: "\uE713"
            editTooltip: qsTr("Choose statistics")
            editAccessibleName: qsTr("Choose statistics")
            onEditRequested: choosePopup.open()
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ScrollView {
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Stats")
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
            id: scroll
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space4
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: scroll.availableWidth
                spacing: Theme.space3

                GridLayout {
                    Layout.fillWidth: true
                    columns: statsBridge.columns
                    columnSpacing: Theme.space5
                    rowSpacing: Theme.space3

                    Repeater {
                        model: statsBridge.statRows

                        delegate: ColumnLayout {
                            id: groupCell

                            required property string title
                            required property var rows
                            required property bool groupShown

                            visible: groupShown
                            Layout.fillWidth: true
                            Layout.alignment: Qt.AlignTop
                            spacing: Theme.space2

                            Text {
                                Layout.fillWidth: true
                                text: groupCell.title
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontBody
                                font.weight: Font.DemiBold
                            }

                            Repeater {
                                model: groupCell.rows

                                delegate: ColumnLayout {
                                    id: rowCell

                                    required property string statId
                                    required property string label
                                    required property string value
                                    required property string unit
                                    required property string status
                                    required property string note
                                    required property real progress
                                    required property bool shown

                                    visible: shown
                                    Layout.fillWidth: true
                                    spacing: Theme.space1

                                    RowLayout {
                                        Layout.fillWidth: true
                                        Layout.preferredHeight: Theme.rowTable
                                        spacing: Theme.space2

                                        Text {
                                            Layout.fillWidth: true
                                            text: rowCell.label
                                            color: Theme.muted
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            elide: Text.ElideRight
                                        }

                                        // Fixed 96 px value column so every row
                                        // shares one right edge (C12).
                                        Text {
                                            Layout.preferredWidth: 96
                                            text: rowCell.value
                                            color: root.statusColor(rowCell.status)
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            horizontalAlignment: Text.AlignRight
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            visible: rowCell.unit !== ""
                                            text: rowCell.unit
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            Layout.preferredWidth: rowCell.unit !== ""
                                                                  ? 28 : 0
                                        }
                                    }

                                    Rectangle {
                                        Layout.fillWidth: true
                                        visible: rowCell.progress >= 0
                                        height: 4
                                        radius: 2
                                        color: Qt.rgba(1, 1, 1, 0.12)

                                        Rectangle {
                                            width: parent.width * Math.max(0, Math.min(1,
                                                                                  rowCell.progress))
                                            height: parent.height
                                            radius: parent.radius
                                            color: root.statusColor(rowCell.status)
                                        }
                                    }

                                    Text {
                                        Layout.fillWidth: true
                                        visible: rowCell.note !== ""
                                        text: rowCell.note
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }
                                }
                            }
                        }
                    }
                }

                // --------------------------------------------------- outputs
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1

                    Text {
                        Layout.fillWidth: true
                        text: "OUTPUTS · DESTINATIONS · FERROUS LINK"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        font.bold: true
                        font.letterSpacing: 0.8
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        visible: statsBridge.columns >= 2

                        Text {
                            Layout.fillWidth: true
                            text: "Output"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 84
                            text: "State"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }
                        Text {
                            Layout.preferredWidth: 56
                            text: "Time"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }
                        Text {
                            Layout.preferredWidth: 76
                            text: "Bitrate"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }
                        Text {
                            Layout.preferredWidth: 72
                            text: "Skipped"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    Repeater {
                        model: statsBridge.outputRows

                        delegate: RowLayout {
                            id: outputRow

                            required property string rowId
                            required property string label
                            required property string kind
                            required property string stateText
                            required property string timeText
                            required property string bitrateText
                            required property string skippedText
                            required property string speedText
                            required property bool active
                            required property string errorText

                            Layout.fillWidth: true
                            spacing: Theme.space3

                            Rectangle {
                                Layout.preferredWidth: 4
                                Layout.preferredHeight: 14
                                radius: 2
                                color: root.outputColor(outputRow.stateText)
                            }

                            Text {
                                Layout.fillWidth: true
                                text: outputRow.label
                                    + (outputRow.kind === "destination" ? "  (destination)"
                                       : outputRow.kind === "link" ? "  (link)" : "")
                                color: outputRow.active ? Theme.text : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                            }

                            Text {
                                Layout.preferredWidth: 84
                                text: outputRow.stateText
                                color: root.outputColor(outputRow.stateText)
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }

                            Text {
                                Layout.preferredWidth: 56
                                text: outputRow.timeText
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }

                            Text {
                                Layout.preferredWidth: 76
                                text: outputRow.bitrateText
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }

                            Text {
                                Layout.preferredWidth: 72
                                text: outputRow.skippedText
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: root.width >= 520
                                text: outputRow.speedText
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: outputRow.errorText !== ""
                                text: outputRow.errorText
                                color: Theme.warn
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }
                    }
                }

                Text {
                    Layout.fillWidth: true
                    text: statsBridge.available
                          ? "250 ms engine sample · the system sampler runs only while this dock "
                            + "or Performance is open · hidden readouts are saved in QSettings"
                          : statsBridge.detail
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                }
            }
        }
    }

    // ------------------------------------------------------- choose stats
    Popup {
        id: choosePopup
        parent: root
        anchors.centerIn: root
        width: Math.min(380, root.width - 16)
        height: Math.min(520, root.height - 24)
        modal: false
        padding: 10
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        background: Rectangle {
            color: Theme.panelFill
            radius: Theme.radius
            border.width: 1
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space3

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Text {
                    text: "CHOOSE STATS"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    font.bold: true
                    font.letterSpacing: 1.2
                }

                Item { Layout.fillWidth: true }

                FerrousButton {
                    text: "All"
                    compact: true
                    implicitHeight: Theme.controlSm
                    Accessible.name: qsTr("Show all stats")
                    onClicked: statsBridge.setAllVisible(true)
                }

                FerrousButton {
                    text: "None"
                    compact: true
                    implicitHeight: Theme.controlSm
                    Accessible.name: qsTr("Hide all stats")
                    onClicked: statsBridge.setAllVisible(false)
                }
            }

            Text {
                Layout.fillWidth: true
                text: "Saved in QSettings · hidden rows collapse out of the grid."
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }

            ScrollView {
                // Page Up/Down and Home/End belong to the scroll area, not to a
                // focused child: the pane is its own Tab stop and moves its own flickable
                // (measured: with the flickable focused, Page Down left contentY at 0).
                activeFocusOnTab: true
                Accessible.role: Accessible.Pane
                Accessible.name: qsTr("Choose stats")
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
                id: chooseScroll
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                contentWidth: availableWidth
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

                ColumnLayout {
                    width: chooseScroll.availableWidth
                    spacing: Theme.space1

                    Repeater {
                        model: statsBridge.statRows

                        delegate: ColumnLayout {
                            id: chooseGroup

                            required property string title
                            required property var rows

                            Layout.fillWidth: true
                            spacing: 0

                            Text {
                                Layout.fillWidth: true
                                text: chooseGroup.title.toUpperCase()
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                font.bold: true
                                topPadding: 6
                                bottomPadding: 2
                            }

                            Repeater {
                                model: chooseGroup.rows

                                delegate: CheckBox {
                                    id: check

                                    required property string statId
                                    required property string label
                                    required property bool shown

                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 22
                                    spacing: Theme.space3
                                    text: check.label
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    palette.windowText: Theme.text
                                    palette.text: Theme.text
                                    Component.onCompleted: check.checked = check.shown
                                    onToggled: statsBridge.setVisible(check.statId, checked)

                                    // Basic's default indicator is a white system
                                    // square; paint a theme-tinted one instead.
                                    indicator: Rectangle {
                                        x: 0
                                        y: (check.height - height) / 2
                                        implicitWidth: 14
                                        implicitHeight: 14
                                        radius: 3
                                        color: check.checked ? Theme.accent : "transparent"
                                        border.width: 1
                                        border.color: check.checked ? Theme.accent
                                                                    : Theme.border

                                        Text {
                                            anchors.centerIn: parent
                                            visible: check.checked
                                            text: "✓"
                                            color: Theme.accentInk
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontMicro
                                            font.bold: true
                                        }
                                    }

                                    Connections {
                                        target: statsBridge
                                        function onVisibleStatsChanged() {
                                            check.checked = statsBridge.isVisible(check.statId)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
