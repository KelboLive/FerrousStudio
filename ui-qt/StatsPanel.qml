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
// Style: the instrument cluster in docs/mockups/ui-studio-v4.html (a spark
// strip of the last frame-time samples, tracked mono group labels, one
// right-aligned number per row, a 3 px ceiling bar where the engine reports
// one). Progress bars appear only where a value has a natural
// ceiling (frame time as a share of the observed frame interval, CPU/GPU 0-100 %,
// memory shares); counters without a ceiling stay plain readouts, and a readout
// with no sample prints the bridge's own "no data" text, never a zero.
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

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: detached ? Theme.panel : Theme.panelFill
    radius: 0
    border.width: 0

    // The outputs table drops its narrower columns instead of overflowing a
    // docked (300 px) panel: the values stay the same, the table just stops
    // pretending it has room for all five.
    readonly property bool showOutputTime: root.width >= 420
    readonly property bool showOutputBitrate: root.width >= 260
    readonly property bool showOutputSkipped: root.width >= 500
    readonly property bool showOutputSpeed: root.width >= 600

    // At the approved 186 px column the full instrument labels elide to
    // nonsense ("Frame time (ren...", "Frames skipped (pipeli..."). The mockup's
    // own narrow stats use short tracked labels (ENCODE, COMPOSE, DROPPED), so
    // the dock switches to them below 240 px; widen or float the dock and the
    // full labels come back. Only the wording changes: the rows, their order
    // and the "Choose statistics" selection are the user's.
    readonly property bool compact: root.width > 0 && root.width < 240

    function shortLabel(statId) {
        switch (statId) {
        case "fps": return qsTr("FPS")
        case "frame_interval": return qsTr("INTERVAL")
        case "frame_time": return qsTr("RENDER")
        case "max_frame": return qsTr("WORST")
        case "lagged": return qsTr("MISSED")
        case "dropped": return qsTr("DROPPED")
        case "renderer": return qsTr("COMPOSITOR")
        case "gpu_pass": return qsTr("COMPOSE")
        case "gpu_wait": return qsTr("GPU WAIT")
        case "gpu_stalls": return qsTr("GPU STALLS")
        case "proc_cpu": return qsTr("CPU")
        case "proc_gpu": return qsTr("GPU")
        case "proc_mem": return qsTr("MEMORY")
        case "proc_vram": return qsTr("VRAM")
        case "sys_cpu": return qsTr("SYS CPU")
        case "sys_mem": return qsTr("SYS MEM")
        case "gpu": return qsTr("GPU")
        case "vram_used": return qsTr("VRAM")
        case "disk_free": return qsTr("DISK")
        case "scene_count": return qsTr("SCENES")
        default: return ""
        }
    }

    // The renderer row's value is the backend's own name ("GPU: NVIDIA …"),
    // a static fact that cannot fit 186 px; the mockup's narrow stats carry
    // metrics only. Every other chosen row stays.
    function compactHidden(statId) {
        return statId === "renderer"
    }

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

    // The mockup's `.spark` strip: the last eight frame-time samples as bars,
    // real history from the bridge's graph series — no new sampling, and empty
    // (hidden) until the sampler has at least two samples. Never fabricated.
    function sparkHeights(series) {
        for (var i = 0; i < series.length; ++i) {
            if (series[i].id !== "frameMs" || series[i].valid !== true)
                continue
            const values = series[i].values
            const start = Math.max(0, values.length - 8)
            if (values.length - start < 2)
                return []
            let peak = 0
            for (let j = start; j < values.length; ++j)
                peak = Math.max(peak, Number(values[j]))
            if (peak <= 0)
                return []
            const bars = []
            for (let k = start; k < values.length; ++k) {
                const v = Number(values[k])
                bars.push(v >= 0 ? Math.max(0.08, Math.min(1, v / peak)) : 0.08)
            }
            return bars
        }
        return []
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

    // Mockup .lbl: 9 px tracked mono, uppercase, faint. Nothing below the 9 px
    // floor carries a value; this is a label only.
    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1.0
    }

    component Rule: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.dividerWidth
        color: Theme.lineSoft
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
                spacing: Theme.space4

                // ------------------------------------------ instrument cluster
                // The mockup's spark strip sits above the readouts: the last
                // eight frame-time samples, tallest = worst of the window.
                RowLayout {
                    id: sparkRow
                    Layout.fillWidth: true
                    Layout.preferredHeight: 18
                    visible: sparkRow.heights.length > 0
                    spacing: 2

                    property var heights: root.sparkHeights(statsBridge.graphSeries)

                    Repeater {
                        model: sparkRow.heights

                        delegate: Rectangle {
                            required property var modelData
                            Layout.fillWidth: true
                            Layout.alignment: Qt.AlignBottom
                            Layout.preferredHeight: 18 * Math.max(0.08,
                                                               Math.min(1, Number(modelData)))
                            radius: 2
                            color: Theme.accent2
                        }
                    }
                }

                GridLayout {
                    Layout.fillWidth: true
                    columns: statsBridge.columns
                    columnSpacing: Theme.space5
                    rowSpacing: Theme.space4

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
                            spacing: Theme.space1

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space2

                                SectionLabel {
                                    text: groupCell.title.toUpperCase()
                                }

                                Rule { Layout.fillWidth: true }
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

                                    visible: shown && (!root.compact
                                                      || !root.compactHidden(statId))
                                    Layout.fillWidth: true
                                    spacing: 0

                                    RowLayout {
                                        Layout.fillWidth: true
                                        Layout.preferredHeight: Theme.rowTable
                                        spacing: Theme.space2

                                        Text {
                                            Layout.fillWidth: true
                                            text: root.compact && root.shortLabel(rowCell.statId) !== ""
                                                  ? root.shortLabel(rowCell.statId)
                                                  : rowCell.label
                                            color: Theme.muted
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTable
                                            elide: Text.ElideRight
                                        }

                                        // One right edge for every number in
                                        // every column (C12).
                                        Text {
                                            Layout.preferredWidth: root.compact ? 72 : 82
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
                                                                  ? 26 : 0
                                        }
                                    }

                                    // The mockup's 3 px ceiling bar: track in
                                    // the well, fill in the status colour.
                                    Rectangle {
                                        Layout.fillWidth: true
                                        Layout.topMargin: 1
                                        visible: rowCell.progress >= 0
                                        Layout.preferredHeight: 3
                                        radius: 2
                                        color: Theme.track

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

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("OUTPUTS")
                        }

                        Rule { Layout.fillWidth: true }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Item { Layout.preferredWidth: 3 }

                        Text {
                            Layout.fillWidth: true
                            text: qsTr("Output")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 64
                            text: qsTr("State")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 52
                            text: qsTr("Time")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 72
                            visible: root.showOutputBitrate
                            text: qsTr("Bitrate")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 60
                            visible: root.showOutputSkipped
                            text: qsTr("Skipped")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                    }

                    Repeater {
                        model: statsBridge.outputRows

                        delegate: ColumnLayout {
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
                            spacing: 0

                            RowLayout {
                                Layout.fillWidth: true
                                Layout.preferredHeight: Theme.rowTable
                                spacing: Theme.space2

                                Rectangle {
                                    Layout.preferredWidth: 3
                                    Layout.preferredHeight: 12
                                    radius: 2
                                    color: root.outputColor(outputRow.stateText)
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: outputRow.label
                                        + (outputRow.kind === "destination"
                                           ? qsTr(" · destination")
                                           : outputRow.kind === "link" ? qsTr(" · link") : "")
                                    color: outputRow.active ? Theme.text : Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 64
                                    text: outputRow.stateText
                                    color: root.outputColor(outputRow.stateText)
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 52
                                    visible: root.showOutputTime
                                    text: outputRow.timeText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 72
                                    visible: root.showOutputBitrate
                                    text: outputRow.bitrateText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 60
                                    visible: root.showOutputSkipped
                                    text: outputRow.skippedText
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 48
                                    visible: root.showOutputSpeed
                                    text: outputRow.speedText
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }
                            }

                            Text {
                                Layout.fillWidth: true
                                Layout.leftMargin: Theme.space2 + 3
                                visible: outputRow.errorText !== ""
                                text: outputRow.errorText
                                color: Theme.warn
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Rule { Layout.topMargin: 1 }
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

                SectionLabel {
                    text: qsTr("CHOOSE STATS")
                    Layout.fillWidth: true
                }

                FerrousButton {
                    text: qsTr("All")
                    compact: true
                    implicitHeight: Theme.controlSm
                    Accessible.name: qsTr("Show all stats")
                    onClicked: statsBridge.setAllVisible(true)
                }

                FerrousButton {
                    text: qsTr("None")
                    compact: true
                    implicitHeight: Theme.controlSm
                    Accessible.name: qsTr("Hide all stats")
                    onClicked: statsBridge.setAllVisible(false)
                }
            }

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Saved in QSettings · hidden rows collapse out of the grid.")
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
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.letterSpacing: 1.0
                                topPadding: Theme.space2
                                bottomPadding: Theme.space1
                            }

                            Repeater {
                                model: chooseGroup.rows

                                delegate: FerrousCheck {
                                    id: check

                                    required property string statId
                                    required property string label
                                    required property bool shown

                                    Layout.fillWidth: true
                                    spacing: Theme.space3
                                    text: check.label
                                    Component.onCompleted: check.checked = check.shown
                                    onToggled: statsBridge.setVisible(check.statId, checked)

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
