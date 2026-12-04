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

    onClosed: autotuneBridge.dialogClosed()

    component FieldLabel: Text {
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        verticalAlignment: Text.AlignVCenter
    }

    component FieldValue: Text {
        color: Theme.text
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMeta
        verticalAlignment: Text.AlignVCenter
    }

    component TinyCombo: FerrousCombo {
        id: combo
        implicitHeight: Theme.controlMd
    }

    component FlatSlider: Slider {
        id: slider
        implicitHeight: 24
        hoverEnabled: true

        background: Rectangle {
            x: 0
            y: (slider.height - 4) / 2
            width: slider.width
            height: 4
            radius: 2
            color: Theme.track

            Rectangle {
                width: slider.visualPosition * parent.width
                height: parent.height
                radius: 2
                color: slider.pressed ? Theme.accent : Theme.accentDim
            }
        }

        handle: Rectangle {
            x: slider.visualPosition * (slider.width - width)
            y: (slider.height - height) / 2
            width: 14
            height: 14
            radius: 7
            color: slider.pressed ? Theme.accent
                                  : slider.hovered ? Qt.lighter(Theme.accent, 1.12)
                                                   : Theme.surface
            border.width: 1
            border.color: slider.hovered ? Theme.accent : Theme.border
        }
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
                height: 1
                color: Theme.lineSoft
            }

            // ------------------------------------------------- system summary
            Item {
                width: parent.width
                height: 52

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space2

                    Text {
                        width: parent.width
                        text: "Renderer " + (engineBridge.renderer !== ""
                                             ? engineBridge.renderer : "-")
                        color: autotuneBridge.available ? Theme.muted : Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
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
                height: 1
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
                height: parent.height - 58 - 1 - 52 - 1 - 52
                clip: true
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                contentWidth: availableWidth
                ScrollBar.vertical.policy: ScrollBar.AsNeeded

                Column {
                    width: bodyScroll.availableWidth
                    spacing: 0

                    // ---- config | actions
                    Item {
                        width: parent.width
                        height: configBlock.height + 34

                        Column {
                            id: configBlock
                            anchors.left: parent.left
                            anchors.leftMargin: 20
                            anchors.right: parent.right
                            anchors.rightMargin: 20
                            anchors.top: parent.top
                            anchors.topMargin: 12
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
                                    font.pixelSize: Theme.fontMeta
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
                                columnSpacing: 10
                                rowSpacing: 6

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
                                    opacity: enabled ? 1.0 : 0.45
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
                                    opacity: enabled ? 1.0 : 0.45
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
                            }
                        }
                    }

                    Rectangle {
                        width: parent.width
                        height: 1
                        color: Theme.lineSoft
                    }

                    // ---- progress
                    Item {
                        width: parent.width
                        height: 74

                        Column {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: 20
                            anchors.rightMargin: 20
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space3

                            RowLayout {
                                width: parent.width
                                spacing: Theme.space3

                                Rectangle {
                                    width: phaseText.implicitWidth + 14
                                    height: 20
                                    radius: 4
                                    color: Qt.rgba(setupDialog.phaseColor.r,
                                                   setupDialog.phaseColor.g,
                                                   setupDialog.phaseColor.b, 0.18)
                                    border.width: 1
                                    border.color: setupDialog.phaseColor

                                    Text {
                                        id: phaseText
                                        anchors.centerIn: parent
                                        text: autotuneBridge.phase
                                        color: setupDialog.phaseColor
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 1
                                    }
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

                            Text {
                                width: parent.width
                                visible: autotuneBridge.errorText !== ""
                                text: autotuneBridge.errorText
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                            }
                        }
                    }

                    Rectangle {
                        width: parent.width
                        height: 1
                        color: Theme.lineSoft
                    }

                    // ---- results
                    Item {
                        width: parent.width
                        height: resultsColumn.height + 28

                        Column {
                            id: resultsColumn
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: 20
                            anchors.rightMargin: 20
                            anchors.top: parent.top
                            anchors.topMargin: 14
                            spacing: Theme.space3

                            Text {
                                visible: !setupDialog.hasResult
                                width: parent.width
                                text: "No sweep yet. Start a sweep to measure this PC; the "
                                      + "recommendation is applied only when you press Apply."
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                            }

                            // Chosen candidate card.
                            Rectangle {
                                visible: setupDialog.hasResult
                                width: parent.width
                                height: chosenColumn.height + 24
                                radius: Theme.radiusSm
                                color: Theme.panelFill
                                border.width: 1
                                border.color: setupDialog.hasChosen() ? Theme.accentDim
                                                                      : Theme.border

                                Column {
                                    id: chosenColumn
                                    anchors.left: parent.left
                                    anchors.right: parent.right
                                    anchors.leftMargin: 12
                                    anchors.rightMargin: 12
                                    anchors.top: parent.top
                                    anchors.topMargin: 12
                                    spacing: Theme.space3

                                    RowLayout {
                                        width: parent.width
                                        spacing: Theme.space3

                                        Text {
                                            text: "RECOMMENDATION"
                                            color: Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontMicro
                                            font.letterSpacing: 1
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            text: setupDialog.recommendationTitle()
                                            color: setupDialog.hasChosen() ? Theme.text
                                                   : autotuneBridge.result.enabled === false
                                                     ? Theme.muted : Theme.warn
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontTitle
                                            font.bold: true
                                            elide: Text.ElideRight
                                        }
                                    }

                                    GridLayout {
                                        width: parent.width
                                        visible: setupDialog.hasChosen()
                                        columns: 6
                                        columnSpacing: 12

                                        FieldLabel { text: "RESOLUTION" }
                                        FieldLabel { text: "FPS" }
                                        FieldLabel { text: "BITRATE" }
                                        FieldLabel { text: "QUALITY" }
                                        FieldLabel { text: "SPEED" }
                                        FieldLabel { text: "HEADROOM" }

                                        FieldValue { text: setupDialog.chosenText("resolution") }
                                        FieldValue {
                                            text: setupDialog.chosenText("fps", "0") + "  ("
                                                  + setupDialog.chosenText("achievedFps") + " real)"
                                        }
                                        FieldValue { text: setupDialog.chosenText("bitrate") }
                                        FieldValue { text: setupDialog.chosenText("quality") }
                                        FieldValue { text: setupDialog.chosenText("speedX") + "x" }
                                        FieldValue { text: setupDialog.chosenText("headroom") + "x" }
                                    }

                                    Text {
                                        width: parent.width
                                        visible: autotuneBridge.chosen.rationale !== undefined
                                                 && autotuneBridge.chosen.rationale !== ""
                                        text: autotuneBridge.chosen.rationale !== undefined
                                              ? autotuneBridge.chosen.rationale : ""
                                        color: Theme.muted
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        wrapMode: Text.WordWrap
                                    }
                                }
                            }

                            // Candidate table.
                            Column {
                                width: parent.width
                                visible: setupDialog.hasResult && autotuneBridge.rows.length > 0
                                spacing: 0

                                Rectangle {
                                    width: parent.width
                                    height: 24
                                    color: Theme.chrome

                                    Row {
                                        anchors.fill: parent
                                        anchors.leftMargin: 6
                                        spacing: Theme.space3

                                        FieldLabel { width: 220; text: "ENCODER" }
                                        FieldLabel { width: 100; text: "RESOLUTION" }
                                        FieldLabel { width: 54; text: "FPS" }
                                        FieldLabel { width: 116; text: "BITRATE" }
                                        FieldLabel { width: 148; text: "QUALITY" }
                                        FieldLabel { width: 70; text: "STATUS" }
                                    }
                                }

                                Repeater {
                                    model: autotuneBridge.rows

                                    Rectangle {
                                        required property var modelData
                                        required property int index

                                        width: resultsColumn.width
                                        height: 24
                                        color: modelData.chosen ? Theme.accentSoft
                                               : index % 2 === 0 ? "transparent" : Theme.chrome

                                        Row {
                                            anchors.fill: parent
                                            anchors.leftMargin: 6
                                            spacing: Theme.space3

                                            Text {
                                                width: 220
                                                text: modelData.label
                                                color: Theme.text
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                                elide: Text.ElideRight
                                                height: 24
                                                verticalAlignment: Text.AlignVCenter
                                            }
                                            Text {
                                                width: 100
                                                text: modelData.resolution
                                                color: Theme.muted
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                                height: 24
                                                verticalAlignment: Text.AlignVCenter
                                            }
                                            Text {
                                                width: 54
                                                text: "" + modelData.fps
                                                color: Theme.muted
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                                height: 24
                                                verticalAlignment: Text.AlignVCenter
                                            }
                                            Text {
                                                width: 116
                                                text: modelData.bitrate
                                                color: Theme.muted
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                                height: 24
                                                verticalAlignment: Text.AlignVCenter
                                            }
                                            Text {
                                                width: 148
                                                text: modelData.quality
                                                color: modelData.meets ? Theme.text : Theme.muted
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                                elide: Text.ElideRight
                                                height: 24
                                                verticalAlignment: Text.AlignVCenter
                                            }
                                            Text {
                                                width: 70
                                                text: modelData.status
                                                color: modelData.status === "ok" ? Theme.ok
                                                                                 : Theme.warn
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMeta
                                                height: 24
                                                verticalAlignment: Text.AlignVCenter
                                            }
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
                                    text: "NOTES (" + autotuneBridge.warnings.length + ")"
                                    font.letterSpacing: 1
                                }

                                Repeater {
                                    model: autotuneBridge.warnings
                                    Text {
                                        required property var modelData
                                        width: resultsColumn.width
                                        text: "- " + modelData
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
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
