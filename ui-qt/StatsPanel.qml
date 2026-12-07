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
// Style: the instrument cluster in docs/mockups/ui-studio-v4.html. At the
// dock's narrow/default width the body is the mockup's compact preset
// (`.st`, :231-241): an 18 px spark strip of real frame-time samples, four
// tracked mono readouts (ENCODE / COMPOSE / DROPPED / VRAM), then GPU and CPU
// each over a 4 px accent bar. Widened, the same rows appear as the full
// instrument list (tracked group labels, one right-aligned number per row, a
// 3 px ceiling bar where the engine reports one; counters without a ceiling
// stay plain readouts, and a readout with no sample prints a dash, never a
// zero). Both layouts read the same StatRowModel rows -- one source, no second
// sampling path.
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

    // At the approved 186 px column the dock is the mockup's compact preset
    // (`.st`); widening past 300 px brings the full instrument list back. The
    // rows, their order and the "Choose statistics" selection are the user's
    // in either layout -- only the presentation changes.
    readonly property bool compact: root.width > 0 && root.width < 300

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
            const bars = []
            // Honest scale: a frame against the 60 Hz budget (16.7 ms), not
            // against the window's own peak. Peak-normalising made an idle dock
            // draw a row of full-height blocks (a skeleton loader, not a graph);
            // now healthy reads small and a spike reads tall.
            const budgetMs = 16.7
            for (let k = start; k < values.length; ++k) {
                const v = Number(values[k])
                bars.push(v >= 0 ? Math.max(0.06, Math.min(1, v / budgetMs)) : 0.06)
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

    // ------------------------------------------------ compact preset values
    // `.stline` values come from the SAME StatRowModel rows the full list
    // draws; the models are delegate-only from QML, so an invisible tap below
    // mirrors the five rows this preset reads. Nothing is sampled twice, and a
    // metric with no source (`encode_ms` null while no output runs) prints the
    // mockup's dash -- never a zero, never an invention.
    property var metrics: ({})

    function tapStat(statId, value, unit, progress, shown) {
        const next = Object.assign({}, root.metrics)
        next[statId] = { value: value, unit: unit, progress: progress, shown: shown }
        root.metrics = next
    }

    // A row the user unchecked in "Choose statistics" leaves the preset too;
    // a metric the bridge does not publish at all has no row to tick, so it is
    // ABSENT rather than a dash (owner calm-dashboard pass).
    function metricShown(statId) {
        const m = root.metrics[statId]
        return m === undefined || m.shown
    }

    function metricExists(statId) {
        return root.metrics[statId] !== undefined
    }

    function metricText(statId) {
        const m = root.metrics[statId]
        if (m === undefined || m.value === "" || m.value.indexOf("n/a") === 0)
            return "—"
        return m.unit !== "" ? m.value + " " + m.unit : m.value
    }

    function metricProgress(statId) {
        const m = root.metrics[statId]
        if (m === undefined || !m.shown || !(m.progress >= 0))
            return -1
        return Math.max(0, Math.min(1, m.progress))
    }

    // The mockup's Stats header (`.dockh`, :230) is ONE 30 px row: the kicker
    // and the dock's own gear. Registered with the title bar (DockActions) so
    // the dock opens without the old rail row; Float/Close stay on the title
    // bar's own keys. The gear is the real "Choose statistics" picker.
    Component {
        id: headerActions

        Row {
            spacing: Theme.space1

            DockHeaderKey {
                iconName: "settings"                    // ui-qt/icons: the cog (was Segoe MDL2 \uE713)
                label: qsTr("Choose statistics")
                // The old body footnote lives here now: it is developer copy,
                // and it was the line that made the dock read like a build.
                tooltip: statsBridge.available
                         ? qsTr("250 ms engine sample. The system sampler runs only while this dock or Performance is open; hidden readouts are saved in QSettings.")
                         : statsBridge.detail
                onTriggered: root.openChoosePopup()
            }
        }
    }

    onWidthChanged: statsBridge.setPanelWidth(width)

    // One Component.onCompleted per object, so the header registration joins
    // the width sync here.
    Component.onCompleted: {
        statsBridge.setPanelWidth(width)
        DockActions.register("Stats", headerActions)
    }

    Component.onDestruction: DockActions.unregister("Stats")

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

    // Mockup .stline (:233-240): 9 px tracked mono label left, one 10 px mono
    // number on the right, no bar and no note.
    // Owner readability pass: the number is the readout, so it gets the body
    // size and weight (12 px DemiBold), with the unit in its own 9 px column so
    // digits line up down the dock. 10 px regular mono read thin and the units
    // were glued to the values.
    component StatLine: RowLayout {
        id: statLine

        property string label: ""
        property string value: "\u2014"
        readonly property var parts: {
            const m = String(value).match(/^(.*?)\s*(ms|MB|GB|kB|%|fps)$/)
            return m ? { n: m[1], u: m[2] } : { n: value, u: "" }
        }

        Layout.fillWidth: true
        spacing: 6

        // One spoken readout ("ENCODE 4.2 ms") instead of three loose fragments
        // ("ENCODE", "4.2", "ms") in the accessibility tree.
        Accessible.role: Accessible.StaticText
        Accessible.name: statLine.label + " "
                         + (statLine.value !== "" ? statLine.value : "\u2014")

        Text {
            text: statLine.label
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 0.9
            Layout.alignment: Qt.AlignVCenter
            Accessible.ignored: true
        }

        Item {
            Layout.fillWidth: true
        }

        Text {
            text: statLine.parts.n
            color: Theme.text
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontBody
            font.weight: Font.DemiBold
            horizontalAlignment: Text.AlignRight
            Layout.minimumWidth: Theme.scaled(46)
            Layout.alignment: Qt.AlignVCenter
            Accessible.ignored: true
        }

        Text {
            text: statLine.parts.u
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            Layout.preferredWidth: Theme.scaled(24)
            Layout.alignment: Qt.AlignVCenter
            Accessible.ignored: true
        }
    }

    // Mockup .bar (:237-239): 4 px well, 2 px radius, an accent -> accent2
    // gradient drawn at full width and revealed by clipping, so a 34 % bar
    // shows the left 34 % of the ramp instead of a squeezed copy of it.
    component StatBar: Item {
        id: statBar

        property real fraction: 0

        Layout.fillWidth: true
        implicitHeight: 4
        clip: true

        Rectangle {
            anchors.fill: parent
            radius: 2
            color: Theme.mockWell
        }

        Item {
            width: Math.round(statBar.width * Math.max(0, Math.min(1, statBar.fraction)))
            height: statBar.height
            clip: true

            Rectangle {
                width: statBar.width
                height: statBar.height
                radius: 2
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.0; color: Theme.accent }
                    GradientStop { position: 1.0; color: Theme.accent2 }
                }
            }
        }
    }

    // Invisible tap over the same StatRowModel rows the full list draws: the
    // compact preset mirrors this one source for its five readouts. Delegates
    // update in place at 250 ms, so the map is rebuilt only when a role moved.
    Item {
        visible: false

        Repeater {
            model: statsBridge.statRows

            delegate: Item {
                required property var rows

                Repeater {
                    model: rows

                    delegate: Item {
                        required property string statId
                        required property string value
                        required property string unit
                        required property real progress
                        required property bool shown

                        Component.onCompleted: root.tapStat(statId, value, unit, progress, shown)
                        onValueChanged: root.tapStat(statId, value, unit, progress, shown)
                        onUnitChanged: root.tapStat(statId, value, unit, progress, shown)
                        onProgressChanged: root.tapStat(statId, value, unit, progress, shown)
                        onShownChanged: root.tapStat(statId, value, unit, progress, shown)
                    }
                }
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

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
            // Mockup `.st{padding:8px 9px}`: 9 px sides, 8 px top and bottom.
            Layout.leftMargin: 9
            Layout.rightMargin: 9
            Layout.topMargin: 8
            Layout.bottomMargin: 8
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: scroll.availableWidth
                // Mockup `.st{gap:6px}`.
                spacing: 6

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
                            // Mockup `.spark i`: accent2 fading to 22 % cyan
                            // down the bar, one shared ramp for every sample.
                            gradient: Gradient {
                                orientation: Gradient.Vertical
                                GradientStop { position: 0.0; color: Theme.accent2 }
                                GradientStop {
                                    position: 1.0
                                    color: Qt.rgba(34 / 255, 211 / 255, 238 / 255, 0.22)
                                }
                            }
                        }
                    }
                }

                // ------------------------------------------- compact preset
                // The mockup's default body (`.st`, :231-241), shown at the
                // dock's narrow width: four tracked readouts, then GPU and CPU
                // each over its own 4 px bar. Values are the bridge's own
                // formatted rows -- a missing source reads as a dash.
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    visible: root.compact

                    StatLine {
                        label: qsTr("ENCODE")
                        value: root.metricText("encode")
                        // `encode_ms` is the engine's EMA of one frame's encode submission
                        // (`null` while no output runs, so the value above is the dash). The
                        // row exists as soon as this bridge publishes it; the readout is the
                        // user's to hide in "Choose statistics" like any other.
                        visible: root.metricExists("encode") && root.metricShown("encode")
                    }

                    StatLine {
                        label: qsTr("COMPOSE")
                        value: root.metricText("gpu_pass")
                        visible: root.metricShown("gpu_pass") && root.metricText("gpu_pass") !== "—"
                    }

                    StatLine {
                        label: qsTr("DROPPED")
                        value: root.metricText("dropped")
                        visible: root.metricShown("dropped") && root.metricText("dropped") !== "—"
                    }

                    StatLine {
                        label: qsTr("VRAM")
                        value: root.metricText("proc_vram")
                        visible: root.metricShown("proc_vram") && root.metricText("proc_vram") !== "—"
                    }

                    StatBar {
                        fraction: Math.max(0, root.metricProgress("gpu"))
                        visible: root.metricProgress("gpu") >= 0 && root.metricShown("gpu")
                                 && root.metricText("gpu") !== "—"
                    }

                    StatLine {
                        label: qsTr("GPU")
                        value: root.metricText("gpu")
                        visible: root.metricShown("gpu") && root.metricText("gpu") !== "—"
                    }

                    StatBar {
                        fraction: Math.max(0, root.metricProgress("sys_cpu"))
                        visible: root.metricProgress("sys_cpu") >= 0 && root.metricShown("sys_cpu")
                                 && root.metricText("sys_cpu") !== "—"
                    }

                    StatLine {
                        label: qsTr("CPU")
                        value: root.metricText("sys_cpu")
                        visible: root.metricShown("sys_cpu") && root.metricText("sys_cpu") !== "—"
                    }
                }

                GridLayout {
                    Layout.fillWidth: true
                    columns: statsBridge.columns
                    columnSpacing: Theme.space5
                    rowSpacing: Theme.space4
                    // The full instrument list is the wide layout: the compact
                    // preset above owns the narrow/default dock.
                    visible: !root.compact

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

                                    visible: shown
                                    Layout.fillWidth: true
                                    spacing: 0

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

                                        // One right edge for every number in
                                        // every column (C12).
                                        Text {
                                            Layout.preferredWidth: 82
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
                                            // "/ frame" is ~36 px at 9 px mono; the
                                            // 26 px column elided it to "/ fra".
                                            Layout.preferredWidth: rowCell.unit !== ""
                                                                  ? 40 : 0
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
                // Real monitoring, but the mockup's 186 px column carries only the
                // cluster above; the table returns with the wide layout (widen or
                // float the dock). Hiding rather than deleting keeps the data.
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1
                    visible: !root.compact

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
