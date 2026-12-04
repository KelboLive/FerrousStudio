import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Performance dock, engine-backed (30 s ring at 250 ms).
//
// Graphs read StatsBridge.graphSeries (five 120-point series: system CPU,
// process CPU, GPU, frame time, GPU time). They are `Canvas` items painted only
// when the series change / the item resizes, never per frame. Stage costs are
// per-frame work counters (passes / frame), not milliseconds: the ABI reports
// counters, so the bars are labelled honestly.
//
// Per-source cost: ferrous_engine_stats_json has no per-source array. The
// engine's per-source timings stay inside the shipping egui shell, so this
// section says so instead of inventing cards. See ui-qt/README.md.
Rectangle {
    id: root

    // Floating KDDW windows have no shared GlassBackdrop: use the opaque panel
    // colour there so the Glass palette stays legible (README).
    property var hostWindow: null
    readonly property bool detached: hostWindow !== null && root.window !== hostWindow

    color: detached ? Theme.panel : Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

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

    function paintGraph(canvas, series, axisMax, unit) {
        const ctx = canvas.getContext("2d")
        if (!ctx)
            return
        const w = canvas.width
        const h = canvas.height
        ctx.clearRect(0, 0, w, h)
        if (w < 24 || h < 24)
            return

        const left = 2
        const right = w - 38
        const top = 6
        const bottom = h - 14
        ctx.fillStyle = String(Theme.bg)
        ctx.fillRect(left, top, right - left, bottom - top)

        const monoFont = "8px '" + Theme.monoFont + "'"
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
                         right + 4, y)
        }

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
            ctx.font = "9px '" + Theme.uiFont + "'"
            ctx.textAlign = "center"
            ctx.textBaseline = "middle"
            ctx.fillText("waiting for engine samples", (left + right) / 2, (top + bottom) / 2)
        }

        ctx.fillStyle = String(Theme.faint)
        ctx.font = monoFont
        ctx.textBaseline = "alphabetic"
        ctx.textAlign = "left"
        ctx.fillText("30 s ago", left, h - 2)
        ctx.textAlign = "right"
        ctx.fillText("now", right, h - 2)
    }

    onWidthChanged: statsBridge.setPanelWidth(width)

    Component.onCompleted: statsBridge.setPanelWidth(width)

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

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        // ------------------------------------------------------------- header
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Text {
                text: "PERFORMANCE"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Rectangle {
                visible: statsBridge.stale
                implicitWidth: perfStale.implicitWidth + 12
                implicitHeight: 16
                radius: 3
                color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.18)

                Text {
                    id: perfStale
                    anchors.centerIn: parent
                    text: "STALE · " + statsBridge.sampleState.toUpperCase()
                    color: Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: 8
                }
            }

            Item { Layout.fillWidth: true }

            Text {
                Layout.maximumWidth: 260
                text: statsBridge.statusText
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 9
                elide: Text.ElideRight
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        ScrollView {
            id: perfScroll
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            ColumnLayout {
                width: perfScroll.availableWidth
                spacing: 10

                // --------------------------------------------------- graphs
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 2

                    Text {
                        Layout.fillWidth: true
                        text: "UTILISATION · LAST 30 S"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                        font.bold: true
                        font.letterSpacing: 0.8
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10

                        Repeater {
                            model: root.percentSeries

                            delegate: RowLayout {
                                required property var modelData
                                spacing: 4

                                Rectangle {
                                    width: 6
                                    height: 6
                                    radius: 3
                                    color: root.seriesColor(modelData.colorKey)
                                }

                                Text {
                                    text: modelData.label + " "
                                        + (modelData.valid
                                           ? modelData.last.toFixed(1) + modelData.unit
                                           : "—")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: 8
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

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10

                        Repeater {
                            model: root.msSeries

                            delegate: RowLayout {
                                required property var modelData
                                spacing: 4

                                Rectangle {
                                    width: 6
                                    height: 6
                                    radius: 3
                                    color: root.seriesColor(modelData.colorKey)
                                }

                                Text {
                                    text: modelData.label + " "
                                        + (modelData.valid
                                           ? modelData.last.toFixed(2) + modelData.unit
                                           : "—")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: 8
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
                        font.pixelSize: 8
                        wrapMode: Text.WordWrap
                    }
                }

                // -------------------------------------------------- encoder
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: encoderColumn.implicitHeight + 16
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: Theme.lineSoft

                    ColumnLayout {
                        id: encoderColumn
                        anchors.fill: parent
                        anchors.margins: 8
                        spacing: 4

                        RowLayout {
                            Layout.fillWidth: true

                            Text {
                                text: "ENCODER"
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: 9
                                font.bold: true
                                font.letterSpacing: 0.8
                            }

                            Item { Layout.fillWidth: true }

                            Text {
                                text: statsBridge.encoderInfo.summary !== undefined
                                      ? statsBridge.encoderInfo.summary : "no sample"
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: 8
                                elide: Text.ElideRight
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 14

                            Repeater {
                                model: root.encoderFields

                                delegate: ColumnLayout {
                                    required property var modelData
                                    spacing: 1

                                    Text {
                                        text: modelData.label
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: 8
                                        font.letterSpacing: 0.5
                                    }

                                    Text {
                                        text: statsBridge.encoderInfo[modelData.key] !== undefined
                                              ? statsBridge.encoderInfo[modelData.key] : "—"
                                        color: Theme.text
                                        font.family: Theme.monoFont
                                        font.pixelSize: 10
                                    }
                                }
                            }

                            Item { Layout.fillWidth: true }
                        }
                    }
                }

                // ----------------------------------------------- stage costs
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 3

                    Text {
                        Layout.fillWidth: true
                        text: "STAGE COST · PER FRAME"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                        font.bold: true
                        font.letterSpacing: 0.8
                    }

                    Repeater {
                        model: statsBridge.stageCosts

                        delegate: ColumnLayout {
                            id: stageRow

                            required property string label
                            required property real perFrame
                            required property real share
                            required property string text

                            Layout.fillWidth: true
                            spacing: 1

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6

                                Text {
                                    Layout.fillWidth: true
                                    text: stageRow.label
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: 10
                                    elide: Text.ElideRight
                                }

                                Text {
                                    text: stageRow.text + " / frame"
                                    color: stageRow.perFrame > 0 ? Theme.text : Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: 9
                                }
                            }

                            Rectangle {
                                Layout.fillWidth: true
                                height: 3
                                radius: 1.5
                                color: Theme.track

                                Rectangle {
                                    width: parent.width * Math.max(0, Math.min(1,
                                                                          stageRow.share))
                                    height: parent.height
                                    radius: parent.radius
                                    color: Theme.accent
                                }
                            }
                        }
                    }
                }

                // -------------------------------------------------- top list
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 2

                    Text {
                        Layout.fillWidth: true
                        text: "TOP STAGES BY PER-FRAME COST"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                        font.bold: true
                        font.letterSpacing: 0.8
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
                            spacing: 6

                            Text {
                                Layout.preferredWidth: 16
                                text: topRow.rank + "."
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: 9
                            }

                            Text {
                                Layout.fillWidth: true
                                text: topRow.label
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                                elide: Text.ElideRight
                            }

                            Text {
                                text: topRow.text + " / frame"
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: 9
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        text: "No per-frame work recorded yet: the engine's pipeline frame "
                            + "counter did not advance between samples (idle compositor), so "
                            + "the deltas are 0."
                        visible: !statsBridge.stageWork
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: 8
                        wrapMode: Text.WordWrap
                    }
                }

                // ------------------------------------------------- per source
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: sourceNote.implicitHeight + 14
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: Theme.lineSoft

                    Text {
                        id: sourceNote
                        anchors.fill: parent
                        anchors.margins: 7
                        text: "PER-SOURCE COST IS NOT EXPOSED YET\n"
                            + "ferrous_engine_stats_json carries process and pipeline totals only; "
                            + "the engine's per-source CPU/GPU timings stay inside the shipping "
                            + "egui shell. This panel shows what the ABI actually reports and "
                            + "adds no estimated cards. Per-source sparklines return when the "
                            + "stats snapshot grows a per-source array."
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: 8
                        wrapMode: Text.WordWrap
                    }
                }
            }
        }
    }
}
