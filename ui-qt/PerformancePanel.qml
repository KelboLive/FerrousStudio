import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Performance dock, engine-backed (30 s ring at 250 ms).
//
// Graphs read StatsBridge.graphSeries (five 120-point series: system CPU,
// process CPU, GPU, frame time, GPU time). They are `Canvas` items painted only
// when the series change / the item resizes, never per frame.
//
// The frame-time chart is the mockup's one idea that the ABI can already feed:
// bars against one deadline (16.7 ms), a dashed deadline rule, a dotted p95
// hairline, and only the part above the line emphasised. Fewer than 10 measured
// frames draws "no data", not a flat line at zero
// (docs/mockups/ui-data-docks.html §1).
//
// Stage costs are per-frame work counters (passes / frame), not milliseconds:
// the ABI reports counters, so the bars and the counter strip are labelled
// honestly and no per-stage millisecond is invented.
Rectangle {
    id: root

    // Floating KDDW windows have no shared GlassBackdrop: use the opaque panel
    // colour there so the Glass palette stays legible (README).
    property var hostWindow: null
    readonly property bool detached: hostWindow !== null && root.window !== hostWindow

    // Dock chrome: the KDDW title bar is this dock's single 30 px header
    // (mockup `.dockh`); Float/Close are its own keys. The rail's "Last 30 s" /
    // stale fact is dropped and the dock registers no header actions, so there
    // is no second row. `dockActive` stays the current-tab marker.
    property bool dockActive: false
    signal dockCommand(string command)

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: detached ? Theme.panel : Theme.panelFill
    radius: 0
    border.width: 0

    // 16.7 ms is one frame at 60 Hz: the engine's own output cadence, and the
    // only deadline the budget brief states.
    readonly property real frameDeadline: 16.7
    readonly property int frameMinimumSamples: 10

    readonly property var percentSeries: {
        const all = statsBridge.graphSeries
        const out = []
        for (let i = 0; i < all.length; ++i) {
            if (all[i].unit === "%")
                out.push(all[i])
        }
        return out
    }

    readonly property var msSeries: {
        const all = statsBridge.graphSeries
        const out = []
        for (let i = 0; i < all.length; ++i) {
            if (all[i].unit === "ms")
                out.push(all[i])
        }
        return out
    }

    readonly property real msAxisMax: {
        let peak = 1
        for (let i = 0; i < msSeries.length; ++i) {
            if (msSeries[i].max > peak)
                peak = msSeries[i].max
        }
        return peak
    }

    // The frame-time series is `frameMs` in StatsBridge::rebuildSeries.
    readonly property var frameSeries: {
        const all = statsBridge.graphSeries
        for (let i = 0; i < all.length; ++i) {
            if (all[i].id === "frameMs")
                return all[i]
        }
        return null
    }

    readonly property var frameValues: frameSeries !== null
                                          && frameSeries.values !== undefined
                                          ? frameSeries.values : []

    readonly property int frameSampleCount: {
        let count = 0
        for (let i = 0; i < frameValues.length; ++i) {
            if (frameValues[i] >= 0)
                ++count
        }
        return count
    }

    readonly property real framePeak: {
        let peak = 0
        for (let i = 0; i < frameValues.length; ++i) {
            if (frameValues[i] > peak)
                peak = frameValues[i]
        }
        return peak
    }

    readonly property real frameP95: root.percentile(frameValues, 0.95)

    readonly property int framesOverBudget: {
        let count = 0
        for (let i = 0; i < frameValues.length; ++i) {
            if (frameValues[i] > root.frameDeadline)
                ++count
        }
        return count
    }

    readonly property int framesWithinBudget: {
        let count = 0
        for (let i = 0; i < frameValues.length; ++i) {
            if (frameValues[i] >= 0 && frameValues[i] <= root.frameDeadline)
                ++count
        }
        return count
    }

    // Fewer than ten measured frames is "no data", never a flat line at zero.
    readonly property bool frameHasData: frameSampleCount >= frameMinimumSamples

    // Round the top up to a 5 ms step (24 -> 25 -> 30) so the bars keep a
    // readable headroom above the deadline instead of a rescaled chart.
    readonly property real frameAxisMax: {
        const wanted = Math.max(root.frameDeadline * 1.5, root.framePeak * 1.15)
        return Math.max(25, Math.ceil(wanted / 5) * 5)
    }

    readonly property var counterIds: ["compose", "copies", "readbacks", "skips"]

    readonly property var encoderFields: [
        { key: "sessionsText", label: "SESSIONS" },
        { key: "groupsText", label: "GROUPS" },
        { key: "conversionsText", label: "CONVERSIONS" },
        { key: "dropsText", label: "DROPS" },
        { key: "vramText", label: "VRAM" }
    ]

    function seriesColor(key) {
        if (key === "accent")
            return Theme.accent
        if (key === "accent2")
            return Theme.accent2
        if (key === "ok")
            return Theme.ok
        if (key === "warn")
            return Theme.warn
        if (key === "muted")
            return Theme.muted
        return Theme.text
    }

    // Nearest-rank 95th percentile of the measured (non-negative) samples.
    function percentile(values, fraction) {
        const measured = []
        for (let i = 0; i < values.length; ++i) {
            if (values[i] >= 0)
                measured.push(values[i])
        }
        if (measured.length === 0)
            return -1
        measured.sort(function (a, b) { return a - b })
        const index = Math.min(measured.length - 1,
                               Math.max(0, Math.ceil(measured.length * fraction) - 1))
        return measured[index]
    }

    function counterName(id) {
        if (id === "compose")
            return qsTr("COMPOSE PASSES")
        if (id === "copies")
            return qsTr("CANVAS COPIES")
        if (id === "readbacks")
            return qsTr("READ-BACKS")
        if (id === "skips")
            return qsTr("SKIPPED FRAMES")
        return id.toUpperCase()
    }

    // The budget brief's own targets for the four counters a regression moves
    // first (docs/PIPELINE-REBUILD-BRIEF.md §6): one composition per frame,
    // no copies, no read-backs, no skipped frames. Printed beside the value,
    // never invented per sample.
    function counterTarget(id) {
        if (id === "compose")
            return 1
        return 0
    }

    // A counter over its target is the one thing that turns amber; at or under
    // it stays ink. `text` is the bridge's formatted value ("1.00", "0").
    function counterOverTarget(id, text) {
        const value = parseFloat(String(text))
        if (!isFinite(value))
            return false
        return value > root.counterTarget(id) + 1e-9
    }

    // One horizontal rule, dashed, drawn by hand: Canvas 2D in Qt 6.8 has no
    // portable setLineDash, and a fake has to survive every device pixel ratio.
    function dashedLine(ctx, x0, x1, y, dash, gap) {
        let x = x0
        while (x < x1) {
            const end = Math.min(x1, x + dash)
            ctx.beginPath()
            ctx.moveTo(x, y)
            ctx.lineTo(end, y)
            ctx.stroke()
            x = end + gap
        }
    }

    function paintFrameChart(canvas) {
        const ctx = canvas.getContext("2d")
        if (!ctx)
            return
        const w = canvas.width
        const h = canvas.height
        ctx.clearRect(0, 0, w, h)
        if (w < 80 || h < 48)
            return

        const left = 30
        const right = w - Theme.space3
        const top = Theme.space3
        const bottom = h - 16
        const plotW = right - left
        const plotH = bottom - top

        // Grid: five lines (the mockup's 24/18/12/6/0 rungs), with the value
        // at the left of each. Five was measured as the most a 152 px chart
        // takes without the labels colliding with the bars.
        const mono = Theme.fontMicro + "px '" + Theme.monoFont + "'"
        ctx.font = mono
        ctx.lineWidth = 1
        ctx.textBaseline = "middle"
        for (let i = 0; i <= 4; ++i) {
            const y = top + plotH * i / 4
            ctx.strokeStyle = String(Theme.lineSoft)
            ctx.beginPath()
            ctx.moveTo(left, y)
            ctx.lineTo(right, y)
            ctx.stroke()
            ctx.fillStyle = String(Theme.faint)
            ctx.textAlign = "right"
            const value = root.frameAxisMax * (1 - i / 4)
            ctx.fillText((value >= 10 ? Math.round(value) : value.toFixed(1)),
                         left - Theme.space2, y)
        }

        const values = root.frameValues
        const count = values.length
        const barW = plotW / Math.max(1, count)
        for (let i = 0; i < count; ++i) {
            const value = values[i]
            if (!(value >= 0))
                continue
            const barH = Math.max(0, Math.min(1, value / root.frameAxisMax)) * plotH
            const x = left + i * barW
            const width = Math.max(1, barW - Math.max(1, barW * 0.2))
            ctx.fillStyle = String(Theme.accent)
            ctx.fillRect(x, bottom - barH, width, barH)
            if (value > root.frameDeadline) {
                const deadlineY = bottom
                                   - (root.frameDeadline / root.frameAxisMax) * plotH
                ctx.fillStyle = String(Theme.warn)
                ctx.fillRect(x, bottom - barH, width, deadlineY - (bottom - barH))
            }
        }

        // p95: a dotted hairline, quieter than the deadline rule.
        if (root.frameHasData) {
            const p95Y = bottom - (root.frameP95 / root.frameAxisMax) * plotH
            ctx.strokeStyle = String(Theme.faint)
            root.dashedLine(ctx, left, right, p95Y, 1, 3)
            ctx.fillStyle = String(Theme.faint)
            ctx.textAlign = "right"
            ctx.fillText(qsTr("p95 %1").arg(root.frameP95.toFixed(1)),
                         right - 2, p95Y - Theme.space3)
        }

        // Deadline: the one dashed amber line in the app.
        const deadlineY = bottom - (root.frameDeadline / root.frameAxisMax) * plotH
        ctx.strokeStyle = String(Theme.warn)
        root.dashedLine(ctx, left, right, deadlineY, 3, 3)
        ctx.fillStyle = String(Theme.warn)
        ctx.textAlign = "right"
        ctx.textBaseline = "bottom"
        ctx.fillText(qsTr("%1 ms").arg(root.frameDeadline.toFixed(1)),
                     right - 2, deadlineY - 1)

        // The peak callout: the mockup's labelled chip over the one bar that
        // went furthest (`.chart .call`). Only a measured peak gets one; the
        // empty state below owns the "no data" case.
        if (root.frameHasData && root.framePeak > 0) {
            let peakIndex = 0
            for (let i = 0; i < count; ++i) {
                if (values[i] > values[peakIndex])
                    peakIndex = i
            }
            const label = qsTr("peak %1 ms").arg(root.framePeak.toFixed(1))
            ctx.font = Theme.fontMicro + "px '" + Theme.monoFont + "'"
            const textW = ctx.measureText(label).width
            const chipW = Math.min(plotW, textW + 10)
            const chipX = Math.max(left, Math.min(left + peakIndex * barW + barW / 2 - chipW / 2,
                                                  right - chipW))
            const chipY = top + 2
            ctx.fillStyle = "rgba(255, 77, 109, 0.10)"
            ctx.fillRect(chipX, chipY, chipW, 13)
            ctx.strokeStyle = "rgba(255, 77, 109, 0.38)"
            ctx.strokeRect(chipX + 0.5, chipY + 0.5, chipW - 1, 12)
            ctx.fillStyle = String(Theme.warn)
            ctx.textAlign = "left"
            ctx.textBaseline = "middle"
            ctx.fillText(label, chipX + 5, chipY + 7)
            // The 13 px leader from the chip down to the plot.
            ctx.strokeStyle = "rgba(255, 77, 109, 0.45)"
            ctx.beginPath()
            ctx.moveTo(chipX + 14, chipY + 13)
            ctx.lineTo(chipX + 14, chipY + 26)
            ctx.stroke()
        }

        // The empty state is drawn, not animated: fewer than 10 frames measured.
        if (!root.frameHasData) {
            ctx.fillStyle = String(Theme.muted)
            ctx.font = Theme.fontTable + "px '" + Theme.uiFont + "'"
            ctx.textAlign = "center"
            ctx.textBaseline = "middle"
            ctx.fillText(root.frameSampleCount === 0
                         ? qsTr("No data — no frame has been measured yet")
                         : qsTr("No data — %1 of %2 frames measured")
                           .arg(root.frameSampleCount).arg(root.frameMinimumSamples),
                         left + plotW / 2, top + plotH / 2)
        }

        ctx.fillStyle = String(Theme.faint)
        ctx.font = mono
        ctx.textBaseline = "alphabetic"
        ctx.textAlign = "left"
        ctx.fillText(qsTr("−30 s"), left, h - 3)
        ctx.textAlign = "right"
        ctx.fillText(qsTr("now"), right, h - 3)
    }

    function paintGraph(canvas, series, axisMax, unit) {
        const ctx = canvas.getContext("2d")
        if (!ctx)
            return
        const w = canvas.width
        const h = canvas.height
        ctx.clearRect(0, 0, w, h)
        if (w < 24 || h < 24)
            return

        const left = Theme.space4
        const right = w - 42
        const top = Theme.space4
        const bottom = h - 18
        ctx.fillStyle = String(Theme.bg)
        ctx.fillRect(left, top, right - left, bottom - top)

        const monoFont = Theme.fontMicro + "px '" + Theme.monoFont + "'"
        ctx.font = monoFont
        ctx.lineWidth = 1
        for (let i = 0; i <= 2; ++i) {
            const y = top + (bottom - top) * i / 2
            ctx.strokeStyle = String(Theme.lineSoft)
            ctx.beginPath()
            ctx.moveTo(left, y)
            ctx.lineTo(right, y)
            ctx.stroke()
            ctx.fillStyle = String(Theme.muted)
            ctx.textAlign = "left"
            ctx.textBaseline = "middle"
            const value = axisMax * (1 - i / 2)
            ctx.fillText((value >= 10 ? Math.round(value) : value.toFixed(1)) + unit,
                         right + Theme.space2, y)
        }

        // 1 px baseline: the plot now has an axis edge instead of floating lines.
        ctx.strokeStyle = String(Theme.border)
        ctx.beginPath()
        ctx.moveTo(left, bottom)
        ctx.lineTo(right, bottom)
        ctx.stroke()

        let hasData = false
        for (let s = 0; s < series.length; ++s) {
            const entry = series[s]
            const values = entry.values
            if (!values || values.length < 2)
                continue
            let started = false
            ctx.beginPath()
            for (let i = 0; i < values.length; ++i) {
                const value = values[i]
                if (value < 0) {
                    started = false
                    continue
                }
                const x = left + (values.length > 1 ? i / (values.length - 1) : 0)
                          * (right - left)
                const y = bottom - Math.max(0, Math.min(1, value / axisMax)) * (bottom - top)
                if (started)
                    ctx.lineTo(x, y)
                else {
                    ctx.moveTo(x, y)
                    started = true
                }
            }
            ctx.strokeStyle = String(root.seriesColor(entry.colorKey))
            ctx.lineWidth = 1.5
            ctx.stroke()
            hasData = true
        }

        if (!hasData) {
            ctx.fillStyle = String(Theme.faint)
            ctx.font = Theme.fontMicro + "px '" + Theme.uiFont + "'"
            ctx.textAlign = "center"
            ctx.textBaseline = "middle"
            ctx.fillText("waiting for engine samples", (left + right) / 2, (top + bottom) / 2)
        }

        ctx.fillStyle = String(Theme.faint)
        ctx.font = monoFont
        ctx.textBaseline = "alphabetic"
        ctx.textAlign = "left"
        ctx.fillText("30 s ago", left, h - 3)
        ctx.textAlign = "right"
        ctx.fillText("now", right, h - 3)
    }

    onWidthChanged: statsBridge.setPanelWidth(width)

    Component.onCompleted: statsBridge.setPanelWidth(width)

    component SectionLabel: Text {
        Layout.minimumWidth: 0
        elide: Text.ElideRight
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

    component StatusChip: Rectangle {
        id: chip
        property string text: ""
        property color tone: Theme.faint

        implicitWidth: chipText.implicitWidth + Theme.space4
        implicitHeight: Theme.scaled(18)
        radius: Theme.pill(height)
        color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.10)
        border.width: 1
        border.color: Qt.rgba(chip.tone.r, chip.tone.g, chip.tone.b, 0.40)

        Text {
            id: chipText
            anchors.centerIn: parent
            text: chip.text
            color: chip.tone
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
        }
    }

    component LoadGraph: Item {
        id: graph

        property var series: []
        property real axisMax: 100
        property string unit: "%"
        implicitHeight: 104

        Canvas {
            id: canvas
            anchors.fill: parent
            onWidthChanged: canvas.requestPaint()
            onHeightChanged: canvas.requestPaint()
            onPaint: root.paintGraph(canvas, graph.series, graph.axisMax, graph.unit)

            Connections {
                target: statsBridge
                function onGraphSeriesChanged() {
                    canvas.requestPaint()
                }
            }
        }
    }

    component FrameChart: Item {
        implicitHeight: 152

        Canvas {
            id: frameCanvas
            anchors.fill: parent
            onWidthChanged: frameCanvas.requestPaint()
            onHeightChanged: frameCanvas.requestPaint()
            onPaint: root.paintFrameChart(frameCanvas)

            Connections {
                target: statsBridge
                function onGraphSeriesChanged() {
                    frameCanvas.requestPaint()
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
            Accessible.name: qsTr("Performance")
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
            id: perfScroll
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
                width: perfScroll.availableWidth
                spacing: Theme.space4

                // ------------------------------------------------ frame budget
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("FRAME TIME · LAST 30 S")
                            Layout.fillWidth: true
                        }

                        StatusChip {
                            text: !root.frameHasData
                                  ? qsTr("no data")
                                  : root.framesOverBudget === 0
                                    ? qsTr("within budget")
                                    : qsTr("%1 over budget").arg(root.framesOverBudget)
                            tone: !root.frameHasData
                                  ? Theme.faint
                                  : root.framesOverBudget === 0 ? Theme.ok : Theme.warn
                        }

                        StatusChip {
                            visible: statsBridge.stale
                            text: qsTr("stale")
                            tone: Theme.warn
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredHeight: 152
                        radius: Theme.radiusXs
                        color: Theme.bg
                        border.width: 1
                        border.color: Theme.lineSoft

                        FrameChart {
                            anchors.fill: parent
                            anchors.margins: 1
                        }
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space3

                        Repeater {
                            model: [
                                { label: qsTr("frame"), color: Theme.accent, line: false },
                                { label: qsTr("over deadline"), color: Theme.warn, line: false },
                                { label: qsTr("p95"), color: Theme.faint, line: true }
                            ]

                            delegate: RowLayout {
                                required property var modelData
                                spacing: Theme.space1

                                Rectangle {
                                    implicitWidth: modelData.line ? 11 : 8
                                    implicitHeight: modelData.line ? 1 : 8
                                    radius: 2
                                    color: modelData.color
                                }

                                Text {
                                    text: modelData.label
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }
                            }
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            // At the 186 px default column the legend plus this
                            // summary forced a 330 px content width; hide the
                            // summary rather than clip half the dock.
                            visible: root.frameHasData && root.width >= 260
                            Layout.minimumWidth: 0
                            text: qsTr("%1 of %2 within %3 ms")
                                  .arg(root.framesWithinBudget)
                                  .arg(root.framesWithinBudget + root.framesOverBudget)
                                  .arg(root.frameDeadline.toFixed(1))
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }
                    }
                }

                Rule {}

                // ------------------------------------------------ stage split
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    SectionLabel {
                        Layout.fillWidth: true
                        text: qsTr("STAGE COST · PASSES / FRAME")
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        Text {
                            Layout.fillWidth: true
                            text: qsTr("stage")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 56
                            horizontalAlignment: Text.AlignHCenter
                            text: qsTr("share")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                        Text {
                            Layout.preferredWidth: 72
                            horizontalAlignment: Text.AlignRight
                            text: qsTr("passes")
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                    }

                    Repeater {
                        model: statsBridge.stageCosts

                        delegate: RowLayout {
                            id: stageRow

                            required property string stageId
                            required property string label
                            required property real perFrame
                            required property real share
                            required property string text

                            visible: statsBridge.stageWork
                            Layout.fillWidth: true
                            Layout.preferredHeight: Theme.rowTable
                            spacing: Theme.space2

                            Text {
                                Layout.fillWidth: true
                                text: stageRow.label
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            Rectangle {
                                Layout.preferredWidth: 56
                                Layout.preferredHeight: 4
                                radius: 2
                                color: Theme.track

                                Rectangle {
                                    width: parent.width * Math.max(0, Math.min(1,
                                                                          stageRow.share))
                                    height: parent.height
                                    radius: parent.radius
                                    color: Theme.accent
                                }
                            }

                            Text {
                                Layout.preferredWidth: 72
                                horizontalAlignment: Text.AlignRight
                                text: stageRow.text
                                color: stageRow.perFrame > 0 ? Theme.text : Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: !statsBridge.stageWork
                        text: qsTr("No per-frame work recorded yet: the engine's pipeline frame "
                                   + "counter did not advance between samples (idle compositor), "
                                   + "so there is no stage cost to show. Nothing is drawn as 0.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }
                }

                // ------------------------------------------- pipeline counters
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    SectionLabel {
                        Layout.fillWidth: true
                        text: qsTr("PIPELINE COUNTERS · PER FRAME")
                    }

                    GridLayout {
                        Layout.fillWidth: true
                        columns: root.width >= 420 ? 4 : 2
                        columnSpacing: 1
                        rowSpacing: 1

                        Repeater {
                            model: statsBridge.stageCosts

                            delegate: Rectangle {
                                id: counterCell

                                required property string stageId
                                required property string text

                                visible: root.counterIds.indexOf(counterCell.stageId) >= 0
                                Layout.fillWidth: true
                                implicitHeight: counterBody.implicitHeight + Theme.space2 * 2
                                color: Theme.surface
                                radius: Theme.radiusXs

                                ColumnLayout {
                                    id: counterBody
                                    anchors.fill: parent
                                    anchors.margins: Theme.space2
                                    spacing: 0

                                    Text {
                                        Layout.fillWidth: true
                                        text: root.counterName(counterCell.stageId)
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 0.5
                                        elide: Text.ElideRight
                                    }

                                    // Value + the target it is measured
                                    // against, on one baseline (mockup
                                    // `.counter .v em`).
                                    RowLayout {
                                        Layout.fillWidth: true
                                        spacing: Theme.space1

                                        Text {
                                            Layout.minimumWidth: 0
                                            text: statsBridge.stageWork ? counterCell.text
                                                                        : qsTr("no data")
                                            color: !statsBridge.stageWork ? Theme.faint
                                                   : root.counterOverTarget(counterCell.stageId,
                                                                            counterCell.text)
                                                     ? Theme.warn : Theme.text
                                            font.family: Theme.monoFont
                                            font.pixelSize: statsBridge.stageWork
                                                             ? Theme.fontTitle : Theme.fontMicro
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            Layout.minimumWidth: 0
                                            visible: statsBridge.stageWork
                                            text: qsTr("target %1")
                                                  .arg(root.counterTarget(counterCell.stageId))
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            elide: Text.ElideRight
                                        }
                                    }
                                }
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("One composition feeds every output; read back only what the "
                                   + "frame needs. These counters move before frame time does.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                Rule {}

                // ------------------------------------------------- utilisation
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space2

                    SectionLabel {
                        Layout.fillWidth: true
                        text: qsTr("UTILISATION · LAST 30 S")
                    }

                    GridLayout {
                        Layout.fillWidth: true
                        columns: root.width >= 480 ? 3 : 2
                        columnSpacing: Theme.space4
                        rowSpacing: Theme.space1

                        Repeater {
                            model: root.percentSeries

                            delegate: RowLayout {
                                required property var modelData
                                Layout.fillWidth: true
                                spacing: Theme.space1

                                Rectangle {
                                    implicitWidth: 6
                                    implicitHeight: 6
                                    radius: 3
                                    color: root.seriesColor(modelData.colorKey)
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: modelData.label + " "
                                        + (modelData.valid
                                           ? modelData.last.toFixed(1) + modelData.unit
                                           : "—")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }
                            }
                        }
                    }

                    LoadGraph {
                        Layout.fillWidth: true
                        series: root.percentSeries
                        axisMax: 100
                        unit: "%"
                    }

                    GridLayout {
                        Layout.fillWidth: true
                        columns: root.width >= 480 ? 3 : 2
                        columnSpacing: Theme.space4
                        rowSpacing: Theme.space1

                        Repeater {
                            model: root.msSeries

                            delegate: RowLayout {
                                required property var modelData
                                Layout.fillWidth: true
                                spacing: Theme.space1

                                Rectangle {
                                    implicitWidth: 6
                                    implicitHeight: 6
                                    radius: 3
                                    color: root.seriesColor(modelData.colorKey)
                                }

                                Text {
                                    Layout.fillWidth: true
                                    text: modelData.label + " "
                                        + (modelData.valid
                                           ? modelData.last.toFixed(2) + modelData.unit
                                           : "—")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }
                            }
                        }
                    }

                    LoadGraph {
                        Layout.fillWidth: true
                        series: root.msSeries
                        axisMax: root.msAxisMax
                        unit: "ms"
                    }

                    Text {
                        Layout.fillWidth: true
                        text: "GPU time is n/a without FERROUS_GPU_STATS=1: the ABI exposes no "
                            + "timestamp toggle, so no number is fabricated."
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                // -------------------------------------------------- encoder
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: encoderColumn.implicitHeight + Theme.space4 * 2
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: Theme.lineSoft

                    ColumnLayout {
                        id: encoderColumn
                        anchors.fill: parent
                        anchors.margins: Theme.space4
                        spacing: Theme.space2

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.space2

                            SectionLabel {
                                Layout.fillWidth: true
                                text: qsTr("ENCODER")
                            }

                            Text {
                                text: statsBridge.encoderInfo.summary !== undefined
                                      ? statsBridge.encoderInfo.summary : qsTr("no sample")
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }

                        Rule {}

                        GridLayout {
                            Layout.fillWidth: true
                            columns: root.width >= 520 ? 5 : 3
                            columnSpacing: Theme.space4
                            rowSpacing: Theme.space2

                            Repeater {
                                model: root.encoderFields

                                delegate: ColumnLayout {
                                    required property var modelData
                                    Layout.fillWidth: true
                                    spacing: 0

                                    Text {
                                        Layout.fillWidth: true
                                        text: modelData.label
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 0.5
                                        elide: Text.ElideRight
                                    }

                                    Text {
                                        Layout.fillWidth: true
                                        text: statsBridge.encoderInfo[modelData.key] !== undefined
                                              ? statsBridge.encoderInfo[modelData.key]
                                              : qsTr("no data")
                                        color: Theme.text
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        elide: Text.ElideRight
                                    }
                                }
                            }
                        }
                    }
                }

                // -------------------------------------------------- top list
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space1

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("HOTTEST STAGES · PASSES / FRAME")
                        }

                        Rule { Layout.fillWidth: true }
                    }

                    Repeater {
                        model: statsBridge.topStages

                        delegate: RowLayout {
                            id: topRow

                            required property int rank
                            required property string label
                            required property real perFrame
                            required property string text

                            visible: topRow.rank <= 5 && topRow.perFrame > 0
                            Layout.fillWidth: true
                            Layout.preferredHeight: Theme.rowTable
                            spacing: Theme.space2

                            Text {
                                Layout.preferredWidth: 16
                                text: topRow.rank + "."
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontTable
                            }

                            Text {
                                Layout.fillWidth: true
                                text: topRow.label
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            Text {
                                Layout.preferredWidth: 72
                                horizontalAlignment: Text.AlignRight
                                text: topRow.text
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: qsTr("No per-frame work recorded yet: the engine's pipeline frame "
                                   + "counter did not advance between samples (idle compositor), "
                                   + "so the deltas are 0.")
                        visible: !statsBridge.stageWork
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }
                }

                // The old "Per-source cost" row is gone: the ABI carries process
                // and pipeline totals only, so the row could never hold a value
                // (pixel audit #9). The reason lives on the section label's
                // tooltip instead of a dead heading.
            }
        }
    }
}
