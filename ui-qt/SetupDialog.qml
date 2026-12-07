import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Setup & Benchmark — the "Auto-tune this PC" step.
//
// A Popup in the main window's overlay layer (not a KDDW dock, no native child
// HWND). The shell hides the Browser page and the VST3 editor while it is open
// (airspace guard in Main.qml), so this renders above ordinary QML content and
// the --verify screenshots of the root window include the dialog.
//
// Layout follows docs/mockups/ui-firstrun.html §2: the system line the sweep
// ran on, the sweep configuration, the five real phases with their own state,
// a candidate bar that counts candidates (never a time estimate), the measured
// results table (a missing value is "no data") and the recommendation card.
// Apply sends the same settings document it always did; nothing is applied
// until the footer's Apply is pressed.
//
// Type sizes are integers on purpose: Qt 6.8.3 qml.exe rejects fractional
// font.pixelSize at load time.
FerrousDialog {
    id: setupDialog

    // --verify drives the dialog through these helpers; normal runs use the
    // View menu item only.
    property bool advancedOpen: false
    property string lastActionText: ""

    implicitWidth: 820
    implicitHeight: 664
    title: qsTr("Setup & Benchmark")
    subtitle: qsTr("Auto-tune this PC — pick an encoder your machine can sustain")
    objectName: "setupDialog"

    readonly property bool busy: autotuneBridge.running
    readonly property bool hasResult: autotuneBridge.hasResult
    readonly property color phaseColor: autotuneBridge.phase === "DONE" ? Theme.ok
                                        : autotuneBridge.phase === "FAILED" ? Theme.rec
                                        : autotuneBridge.phase === "CANCELLED" ? Theme.warn
                                        : Theme.accent

    function openDialog() {
        advancedOpen = false
        open()
        forceActiveFocus()
    }

    function closeDialog() {
        close()
    }

    function resolutionSummary() {
        return autotuneBridge.configWidth + "x" + autotuneBridge.configHeight
                + "  -  " + autotuneBridge.configFps + " fps  -  "
                + autotuneBridge.configClipSecs.toFixed(1) + " s clip  -  "
                + autotuneBridge.configHeadroom.toFixed(1) + "x headroom  -  "
                + autotuneBridge.configBudgetSecs.toFixed(0) + " s budget  -  "
                + rateControlName(autotuneBridge.configRateControl) + " "
                + autotuneBridge.configQuality
    }

    function rateControlName(key) {
        if (key === "cbr")
            return "CBR"
        if (key === "vbr")
            return "VBR"
        if (key === "cqp")
            return "CQP"
        return "CRF/CQ"
    }

    // QVariantMap access for an empty chosen object yields undefined; render a
    // dash instead of letting Text coerce it (that logs a QML warning).
    function chosenText(key, fallback) {
        const value = autotuneBridge.chosen[key]
        if (value === undefined || value === null || value === "")
            return fallback !== undefined ? fallback : "-"
        return "" + value
    }

    // The bridge prints a missing measurement as "-". The table says "no data"
    // instead, so a skipped candidate never reads as a measured zero
    // (docs/mockups/README.md "Honesty").
    function cellText(value) {
        if (value === undefined || value === null)
            return "no data"
        const text = "" + value
        return (text === "" || text === "-") ? "no data" : text
    }

    function recommendationTitle() {
        const label = chosenText("label", "")
        if (label !== "")
            return label + "  (" + chosenText("encoder") + ")"
        if (autotuneBridge.hasResult && autotuneBridge.result.enabled === false)
            return "Auto-tune is disabled - nothing was measured"
        return "No candidate met the target"
    }

    function hasChosen() {
        return chosenText("label", "") !== ""
    }

    // The chosen candidate's own quality row, so "meets target" is a measured
    // fact rather than a second opinion.
    function chosenMeets() {
        if (!setupDialog.hasChosen())
            return false
        for (var i = 0; i < autotuneBridge.rows.length; ++i) {
            if (autotuneBridge.rows[i].chosen)
                return autotuneBridge.rows[i].meets === true
        }
        return false
    }

    // ------------------------------------------------------- phase strip
    // The five phases are the bridge's own, in its order. DONE marks all five;
    // a failed or cancelled run leaves the strip blank (the bridge no longer
    // names where it stopped) and the error text says what happened.
    function phaseState(name) {
        const order = ["PROBING", "PREPARING", "ENCODING", "MEASURING", "VERIFYING"]
        const phase = autotuneBridge.phase
        const self = order.indexOf(name)
        if (phase === "DONE")
            return "done"
        const at = order.indexOf(phase)
        if (at < 0 || self < 0)
            return "pending"
        if (self < at)
            return "done"
        return self === at ? "on" : "pending"
    }

    function phaseCellText(name) {
        const state = setupDialog.phaseState(name)
        if (state === "done")
            return "done"
        if (state === "pending")
            return "—"
        if (autotuneBridge.phaseTotal > 0)
            return autotuneBridge.phaseDone + " / " + autotuneBridge.phaseTotal
        return "…"
    }

    function phaseCellInk(name) {
        const state = setupDialog.phaseState(name)
        if (state === "done")
            return Theme.ok
        if (state === "on")
            return Theme.text
        return Theme.faint
    }

    function rowStatusInk(status) {
        if (status === "ok")
            return Theme.ok
        if (status === "skipped" || status === "failed" || status === "timeout"
                || status === "no fit")
            return Theme.warn
        return Theme.faint
    }

    onClosed: autotuneBridge.dialogClosed()

    component FieldLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
        verticalAlignment: Text.AlignVCenter
    }

    component FieldValue: Text {
        color: Theme.text
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontTable
        verticalAlignment: Text.AlignVCenter
    }

    component Chip: Rectangle {
        id: chip
        property string label: ""
        property color ink: Theme.muted
        implicitWidth: chipText.implicitWidth + 14
        implicitHeight: 20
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

    component TinyCombo: FerrousCombo {
        id: combo
        implicitHeight: Theme.controlMd
    }

    component FlatSlider: FerrousSlider {
        id: slider
        implicitHeight: Theme.controlSm
    }

    headerActions: [
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: setupDialog.closeDialog()
        }
    ]

    footerText: autotuneBridge.running
                ? qsTr("The sweep runs on its own thread; the UI stays responsive. "
                       + "Cancel stops it after the step in flight.")
                : qsTr("Recommendations are measured on this machine — nothing is applied "
                       + "until you press Apply.")
    footerActions: [
        FerrousButton {
            text: qsTr("Apply")
            accent: true
            implicitHeight: Theme.controlMd
            enabled: autotuneBridge.canApply
            onClicked: autotuneBridge.applyRecommended()
        },
        FerrousButton {
            text: qsTr("Discard")
            compact: true
            enabled: setupDialog.hasResult && !setupDialog.busy
            onClicked: autotuneBridge.discardResult()
        }
    ]

    Column {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            width: parent.width
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ------------------------------------------------- system summary
        Item {
            id: sysLine
            width: parent.width
            height: 52

            Column {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space1

                Text {
                    width: parent.width
                    text: "Renderer " + (engineBridge.renderer !== ""
                                         ? engineBridge.renderer : "-")
                    color: autotuneBridge.available ? Theme.muted : Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontTable
                    elide: Text.ElideRight
                }

                Text {
                    width: parent.width
                    text: "Engine " + (engineBridge.engineVersion !== ""
                                       ? engineBridge.engineVersion : "-")
                          + "   |   Auto-tune " + (autotuneBridge.versionString !== ""
                                                    ? autotuneBridge.versionString : "-")
                          + "   |   " + (autotuneBridge.libraryPath !== ""
                                          ? "ferrous_autotune_ffi.dll" : "DLL missing")
                    color: autotuneBridge.available ? Theme.faint : Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideMiddle
                }
            }
        }

        Rectangle {
            width: parent.width
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ---------------------------------------------------------- body
        ScrollView {
            // Page Up/Down and Home/End belong to the scroll area, not to a
            // focused child: the pane is its own Tab stop and moves its own flickable
            // (measured: with the flickable focused, Page Down left contentY at 0).
            activeFocusOnTab: true
            Accessible.role: Accessible.Pane
            Accessible.name: qsTr("Setup content")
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
            id: bodyScroll
            width: parent.width
            height: Math.max(0, parent.height - Theme.dividerWidth - sysLine.height
                             - Theme.dividerWidth)
            clip: true
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
            contentWidth: availableWidth
            ScrollBar.vertical.policy: ScrollBar.AsNeeded

            Column {
                width: bodyScroll.availableWidth
                spacing: 0

                // ---- sweep configuration + actions
                Item {
                    width: parent.width
                    height: configBlock.height + Theme.space4 * 2

                    Column {
                        id: configBlock
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space6
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space6
                        anchors.top: parent.top
                        anchors.topMargin: Theme.space4
                        spacing: Theme.space3

                        RowLayout {
                            width: parent.width
                            spacing: Theme.space3

                            FieldLabel {
                                text: "SWEEP"
                                font.letterSpacing: 1
                            }

                            Text {
                                Layout.fillWidth: true
                                text: setupDialog.resolutionSummary()
                                color: Theme.text
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            FerrousButton {
                                text: setupDialog.advancedOpen ? "Hide advanced" : "Advanced"
                                compact: true
                                selected: setupDialog.advancedOpen
                                onClicked: setupDialog.advancedOpen = !setupDialog.advancedOpen
                            }
                        }

                        GridLayout {
                            width: parent.width
                            visible: setupDialog.advancedOpen
                            columns: 4
                            columnSpacing: Theme.space4
                            rowSpacing: Theme.space3

                            FieldLabel { text: "Resolution" }
                            TinyCombo {
                                id: resolutionCombo
                                Layout.preferredWidth: 150
                                model: ["1280 x 720", "1920 x 1080", "2560 x 1440",
                                        "3840 x 2160"]
                                currentIndex: autotuneBridge.configWidth >= 3840 ? 3
                                              : autotuneBridge.configWidth >= 2560 ? 2
                                              : autotuneBridge.configWidth >= 1920 ? 1 : 0
                                onActivated: function (index) {
                                    const sizes = [[1280, 720], [1920, 1080],
                                                   [2560, 1440], [3840, 2160]]
                                    autotuneBridge.configWidth = sizes[index][0]
                                    autotuneBridge.configHeight = sizes[index][1]
                                }
                            }

                            FieldLabel { text: "Frame rate" }
                            TinyCombo {
                                id: fpsCombo
                                Layout.preferredWidth: 110
                                model: ["30", "60", "120", "144"]
                                currentIndex: model.indexOf("" + autotuneBridge.configFps) >= 0
                                              ? model.indexOf("" + autotuneBridge.configFps) : 1
                                onActivated: autotuneBridge.configFps = parseInt(model[index])
                            }

                            FieldLabel { text: "Clip length" }
                            RowLayout {
                                Layout.columnSpan: 3
                                spacing: Theme.space3
                                FlatSlider {
                                    Layout.fillWidth: true
                                    from: 0.5
                                    to: 10.0
                                    stepSize: 0.5
                                    value: autotuneBridge.configClipSecs
                                    onMoved: autotuneBridge.configClipSecs = value
                                }
                                FieldValue {
                                    Layout.preferredWidth: 46
                                    text: autotuneBridge.configClipSecs.toFixed(1) + " s"
                                }
                            }

                            FieldLabel { text: "Headroom" }
                            RowLayout {
                                Layout.columnSpan: 3
                                spacing: Theme.space3
                                FlatSlider {
                                    Layout.fillWidth: true
                                    from: 1.0
                                    to: 2.5
                                    stepSize: 0.1
                                    value: autotuneBridge.configHeadroom
                                    onMoved: autotuneBridge.configHeadroom = value
                                }
                                FieldValue {
                                    Layout.preferredWidth: 46
                                    text: autotuneBridge.configHeadroom.toFixed(1) + "x"
                                }
                            }

                            FieldLabel { text: "Time budget" }
                            RowLayout {
                                Layout.columnSpan: 3
                                spacing: Theme.space3
                                FlatSlider {
                                    Layout.fillWidth: true
                                    from: 15
                                    to: 180
                                    stepSize: 5
                                    value: autotuneBridge.configBudgetSecs
                                    onMoved: autotuneBridge.configBudgetSecs = value
                                }
                                FieldValue {
                                    Layout.preferredWidth: 46
                                    text: autotuneBridge.configBudgetSecs.toFixed(0) + " s"
                                }
                            }

                            FieldLabel { text: "Rate control" }
                            TinyCombo {
                                id: rateControlCombo
                                Layout.columnSpan: 3
                                Layout.preferredWidth: 220
                                model: ["Constant quality (CRF/CQ)", "CBR", "VBR", "CQP"]
                                property var keys: ["quality", "cbr", "vbr", "cqp"]
                                currentIndex: Math.max(0,
                                                       keys.indexOf(autotuneBridge.configRateControl))
                                onActivated: autotuneBridge.configRateControl = keys[index]
                            }

                            FieldLabel { text: "Quality" }
                            RowLayout {
                                Layout.columnSpan: 3
                                spacing: Theme.space3
                                FlatSlider {
                                    Layout.fillWidth: true
                                    from: 1
                                    to: 51
                                    stepSize: 1
                                    value: autotuneBridge.configQuality
                                    onMoved: autotuneBridge.configQuality = value
                                }
                                FieldValue {
                                    Layout.preferredWidth: 46
                                    text: "" + autotuneBridge.configQuality
                                }
                            }
                        }

                        RowLayout {
                            width: parent.width
                            spacing: Theme.space3

                            FerrousButton {
                                text: "Start sweep"
                                accent: !setupDialog.busy
                                enabled: autotuneBridge.available && !setupDialog.busy
                                onClicked: {
                                    setupDialog.lastActionText = ""
                                    autotuneBridge.start()
                                }
                            }

                            FerrousButton {
                                text: "Cancel"
                                compact: true
                                danger: true
                                enabled: setupDialog.busy
                                onClicked: {
                                    if (autotuneBridge.cancel())
                                        setupDialog.lastActionText = "cancel requested"
                                }
                            }

                            Item { Layout.fillWidth: true }

                            Text {
                                text: autotuneBridge.applyText !== ""
                                      ? autotuneBridge.applyText
                                      : setupDialog.lastActionText
                                color: autotuneBridge.applyState === "failed"
                                       || autotuneBridge.applyState === "refused"
                                       ? Theme.warn : Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                                Layout.maximumWidth: 240
                            }
                        }

                        Text {
                            width: parent.width
                            visible: !autotuneBridge.available
                            text: autotuneBridge.detail
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                            wrapMode: Text.WordWrap
                            lineHeight: Theme.leadingMeta
                            lineHeightMode: Text.FixedHeight
                        }
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // ---- progress
                Item {
                    width: parent.width
                    height: progressColumn.height + Theme.space4 * 2

                    Column {
                        id: progressColumn
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: Theme.space6
                        anchors.rightMargin: Theme.space6
                        anchors.top: parent.top
                        anchors.topMargin: Theme.space4
                        spacing: Theme.space3

                        RowLayout {
                            width: parent.width
                            spacing: Theme.space3

                            Chip {
                                label: autotuneBridge.phase
                                ink: setupDialog.phaseColor
                            }

                            Text {
                                Layout.fillWidth: true
                                text: autotuneBridge.statusText
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            FieldValue {
                                text: autotuneBridge.running
                                      ? (autotuneBridge.elapsedMs / 1000).toFixed(1) + " s"
                                      : autotuneBridge.hasResult
                                        ? (autotuneBridge.runtimeSecs < 1
                                           ? autotuneBridge.runtimeSecs.toFixed(2)
                                           : autotuneBridge.runtimeSecs.toFixed(1)) + " s run"
                                        : ""
                            }
                        }

                        // Determinate track. -1 means the phase is
                        // indeterminate (probe/prepare/verify).
                        Rectangle {
                            id: progressTrack
                            width: parent.width
                            height: 6
                            radius: 3
                            color: Theme.track

                            Rectangle {
                                visible: autotuneBridge.progress >= 0
                                width: progressTrack.width
                                       * Math.max(0, Math.min(1, autotuneBridge.progress))
                                height: parent.height
                                radius: 3
                                color: setupDialog.phaseColor
                            }

                            Rectangle {
                                id: indeterminateBar
                                visible: setupDialog.busy && autotuneBridge.progress < 0
                                width: progressTrack.width * 0.26
                                height: parent.height
                                radius: 3
                                color: Theme.accentDim

                                SequentialAnimation on x {
                                    running: indeterminateBar.visible && !Theme.reduceMotion
                                    loops: Animation.Infinite
                                    NumberAnimation {
                                        from: 0
                                        to: progressTrack.width * 0.74
                                        duration: 1100
                                        easing.type: Easing.InOutQuad
                                    }
                                    NumberAnimation {
                                        from: progressTrack.width * 0.74
                                        to: 0
                                        duration: 1100
                                        easing.type: Easing.InOutQuad
                                    }
                                }
                            }
                        }

                        // The bar counts candidates, not seconds. No estimate.
                        RowLayout {
                            width: parent.width
                            spacing: Theme.space3

                            Text {
                                Layout.fillWidth: true
                                text: autotuneBridge.phaseTotal > 0
                                      ? qsTr("phase %1 / %2").arg(autotuneBridge.phaseDone)
                                                             .arg(autotuneBridge.phaseTotal)
                                      : qsTr("phase —")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                text: autotuneBridge.running
                                      ? qsTr("elapsed %1 s of a %2 s budget")
                                            .arg((autotuneBridge.elapsedMs / 1000).toFixed(1))
                                            .arg(autotuneBridge.configBudgetSecs.toFixed(0))
                                      : autotuneBridge.hasResult
                                        ? qsTr("%1 s run").arg(
                                              autotuneBridge.runtimeSecs.toFixed(1))
                                        : ""
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        // The five phases, each with the state the bridge
                        // reports. A failed or cancelled run leaves them blank.
                        Rectangle {
                            width: parent.width
                            height: 34
                            color: Theme.bg
                            radius: Theme.radiusSm
                            border.width: Theme.borderWidth
                            border.color: Theme.border

                            Row {
                                anchors.fill: parent

                                Repeater {
                                    model: ["PROBING", "PREPARING", "ENCODING",
                                            "MEASURING", "VERIFYING"]

                                    Item {
                                        id: phaseCell
                                        required property int index
                                        required property var modelData
                                        width: parent.width / 5
                                        height: parent.height

                                        Rectangle {
                                            anchors.left: parent.left
                                            width: Theme.dividerWidth
                                            height: parent.height
                                            color: Theme.lineSoft
                                            visible: phaseCell.index > 0
                                        }

                                        Rectangle {
                                            anchors.fill: parent
                                            anchors.leftMargin: Theme.dividerWidth
                                            color: setupDialog.phaseState(phaseCell.modelData) === "on"
                                                   ? Qt.rgba(setupDialog.phaseColor.r,
                                                             setupDialog.phaseColor.g,
                                                             setupDialog.phaseColor.b, 0.09)
                                                   : "transparent"
                                        }

                                        Column {
                                            x: Theme.space3
                                            anchors.verticalCenter: parent.verticalCenter
                                            spacing: 1

                                            Text {
                                                text: phaseCell.modelData
                                                color: setupDialog.phaseState(phaseCell.modelData)
                                                       === "on"
                                                       ? Theme.muted : Theme.faint
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMicro
                                                font.letterSpacing: 1
                                            }

                                            Text {
                                                text: setupDialog.phaseCellText(phaseCell.modelData)
                                                color: setupDialog.phaseCellInk(phaseCell.modelData)
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Text {
                            width: parent.width
                            visible: autotuneBridge.errorText !== ""
                            text: autotuneBridge.errorText
                            color: Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                            lineHeight: Theme.leadingMeta
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                        }
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // ---- results
                Item {
                    width: parent.width
                    height: resultsColumn.height + Theme.space4 * 2

                    Column {
                        id: resultsColumn
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: Theme.space6
                        anchors.rightMargin: Theme.space6
                        anchors.top: parent.top
                        anchors.topMargin: Theme.space4
                        spacing: Theme.space3

                        Text {
                            visible: !setupDialog.hasResult
                            width: parent.width
                            text: qsTr("No sweep yet. Start a sweep to measure this PC; the "
                                       + "recommendation is applied only when you press Apply.")
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                        }

                        // Chosen candidate card.
                        Rectangle {
                            visible: setupDialog.hasResult
                            width: parent.width
                            height: chosenColumn.height + Theme.space4 * 2
                            radius: Theme.radiusSm
                            color: setupDialog.hasChosen()
                                   ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                             Theme.accent.b, 0.06)
                                   : Theme.panelFill
                            border.width: Theme.borderWidth
                            border.color: setupDialog.hasChosen()
                                          ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                    Theme.accent.b, 0.40)
                                          : Theme.border

                            Column {
                                id: chosenColumn
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.leftMargin: Theme.space4
                                anchors.rightMargin: Theme.space4
                                anchors.top: parent.top
                                anchors.topMargin: Theme.space4
                                spacing: Theme.space3

                                RowLayout {
                                    width: parent.width
                                    spacing: Theme.space3

                                    FieldLabel {
                                        text: "RECOMMENDATION"
                                        font.letterSpacing: 1
                                    }

                                    Text {
                                        Layout.fillWidth: true
                                        text: setupDialog.recommendationTitle()
                                        color: setupDialog.hasChosen() ? Theme.text
                                               : autotuneBridge.result.enabled === false
                                                 ? Theme.muted : Theme.warn
                                        font.family: Theme.displayFont
                                        font.pixelSize: Theme.fontTitle
                                        font.weight: Font.DemiBold
                                        elide: Text.ElideRight
                                    }

                                    Chip {
                                        visible: setupDialog.hasChosen()
                                        label: setupDialog.chosenText("encoder")
                                        ink: Theme.accent
                                    }

                                    Chip {
                                        // Only a measured "meets" is shown: a candidate with no
                                        // quality metric must not read as "below target".
                                        visible: setupDialog.hasChosen()
                                                 && setupDialog.chosenMeets()
                                        label: "meets target"
                                        ink: Theme.ok
                                    }
                                }

                                Row {
                                    id: chosenGrid
                                    width: parent.width
                                    visible: setupDialog.hasChosen()
                                    spacing: Theme.space4

                                    Repeater {
                                        model: [
                                            { key: "RESOLUTION", value: setupDialog.chosenText("resolution") },
                                            { key: "FPS", value: setupDialog.chosenText("fps", "0")
                                                          + " (" + setupDialog.chosenText("achievedFps")
                                                          + " real)" },
                                            { key: "BITRATE", value: setupDialog.cellText(
                                                                  setupDialog.chosenText("bitrate")) },
                                            { key: "QUALITY", value: setupDialog.cellText(
                                                                  setupDialog.chosenText("quality")) },
                                            { key: "SPEED", value: setupDialog.chosenText("speedX")
                                                          + "x" },
                                            { key: "HEADROOM", value: setupDialog.chosenText("headroom")
                                                              + "x" }
                                        ]

                                        Column {
                                            required property var modelData
                                            width: (chosenGrid.width
                                                    - chosenGrid.spacing * 5) / 6
                                            spacing: 1

                                            FieldLabel { text: modelData.key }
                                            FieldValue {
                                                width: parent.width
                                                text: modelData.value
                                                elide: Text.ElideRight
                                            }
                                        }
                                    }
                                }

                                Text {
                                    width: parent.width
                                    visible: autotuneBridge.chosen.rationale !== undefined
                                             && autotuneBridge.chosen.rationale !== ""
                                    text: autotuneBridge.chosen.rationale !== undefined
                                          ? autotuneBridge.chosen.rationale : ""
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    lineHeight: Theme.leadingTable
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }

                        // Candidate table.
                        Column {
                            width: parent.width
                            visible: setupDialog.hasResult && autotuneBridge.rows.length > 0
                            spacing: 0

                            Item {
                                width: parent.width
                                height: 24

                                Rectangle {
                                    width: parent.width
                                    height: parent.height
                                    color: Theme.chrome
                                }

                                Row {
                                    anchors.fill: parent
                                    anchors.leftMargin: Theme.space2
                                    spacing: Theme.space3

                                    FieldLabel { width: 220; text: "ENCODER" }
                                    FieldLabel { width: 100; text: "RESOLUTION" }
                                    FieldLabel { width: 54; text: "FPS" }
                                    FieldLabel { width: 116; text: "BITRATE" }
                                    FieldLabel { width: 140; text: "QUALITY" }
                                    FieldLabel { width: 70; text: "STATUS" }
                                }
                            }

                            Repeater {
                                model: autotuneBridge.rows

                                Item {
                                    id: candidateRow
                                    required property var modelData
                                    required property int index
                                    width: parent.width
                                    height: 24

                                    Rectangle {
                                        anchors.fill: parent
                                        color: candidateRow.modelData.chosen
                                               ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                         Theme.accent.b, 0.10)
                                               : "transparent"
                                    }

                                    Rectangle {
                                        width: 2
                                        height: parent.height
                                        color: Theme.accent
                                        visible: candidateRow.modelData.chosen
                                    }

                                    Row {
                                        anchors.fill: parent
                                        anchors.leftMargin: Theme.space2
                                        spacing: Theme.space3

                                        Text {
                                            width: 220
                                            height: 24
                                            text: candidateRow.modelData.label
                                            color: Theme.text
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            elide: Text.ElideRight
                                            verticalAlignment: Text.AlignVCenter
                                        }
                                        Text {
                                            width: 100
                                            height: 24
                                            text: setupDialog.cellText(
                                                      candidateRow.modelData.resolution)
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            verticalAlignment: Text.AlignVCenter
                                        }
                                        Text {
                                            width: 54
                                            height: 24
                                            text: "" + candidateRow.modelData.fps
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            verticalAlignment: Text.AlignVCenter
                                        }
                                        Text {
                                            width: 116
                                            height: 24
                                            text: setupDialog.cellText(
                                                      candidateRow.modelData.bitrate)
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            horizontalAlignment: Text.AlignRight
                                            verticalAlignment: Text.AlignVCenter
                                        }
                                        Text {
                                            width: 140
                                            height: 24
                                            text: setupDialog.cellText(
                                                      candidateRow.modelData.quality)
                                            color: candidateRow.modelData.meets ? Theme.text
                                                                                : Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontTable
                                            elide: Text.ElideRight
                                            verticalAlignment: Text.AlignVCenter
                                        }
                                        Text {
                                            width: 70
                                            height: 24
                                            text: candidateRow.modelData.status
                                            color: setupDialog.rowStatusInk(
                                                       candidateRow.modelData.status)
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            verticalAlignment: Text.AlignVCenter
                                        }
                                    }

                                    Rectangle {
                                        width: parent.width
                                        height: Theme.dividerWidth
                                        y: parent.height - height
                                        color: Theme.lineSoft
                                        visible: candidateRow.index
                                                 < autotuneBridge.rows.length - 1
                                    }
                                }
                            }
                        }

                        // Warnings / notes / skipped encoders.
                        Column {
                            width: parent.width
                            visible: autotuneBridge.warnings.length > 0
                            spacing: Theme.space2

                            FieldLabel {
                                text: qsTr("NOTES (%1)").arg(autotuneBridge.warnings.length)
                                font.letterSpacing: 1
                            }

                            Repeater {
                                model: autotuneBridge.warnings
                                Text {
                                    required property var modelData
                                    width: resultsColumn.width
                                    text: "! " + modelData
                                    color: Theme.warn
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMeta
                                    lineHeight: Theme.leadingMeta
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
