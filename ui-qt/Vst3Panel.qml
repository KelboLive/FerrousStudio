import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// VST3 source surface. The dock is a second tab in the Properties group (the
// egui app's Properties panel has no VST3 shape, so the Qt shell gives it a
// dedicated `vst3` panel id; see README "VST3 plugin dock").
//
// Picker/scan/parameters/programs/state live in QML; the hard parts (worker
// scan, JSON/string ownership, editor HWND) are in Vst3Bridge / Vst3EditorHost.
// `editorArea` is only a placeholder: a native child HWND composites above it,
// so no QML may be drawn on top while the editor is open.
Rectangle {
    id: root

    property alias editorItem: editorArea
    // Set by Main.qml from the KDDW dock: an editor opened while the dock is
    // too small floats (or resizes) it first.
    property bool dockFloating: false

    function startScan() {
        vst3Bridge.rescan()
    }

    function loadSelected() {
        return vst3Bridge.loadSelected()
    }

    // A fixed-size plugin editor (e.g. 721x296) cannot be shown in a 160x26
    // placeholder. Float or resize the dock before editor_open so the plugin is
    // attached to a usable window rect.
    function openEditorAction() {
        if (editorItem.width < 520 || editorItem.height < 320) {
            if (root.dockFloating) {
                if (!dockLayout.resizeFloating("vst3", 1180, 700))
                    console.warn("[vst3] resizeFloating failed:", dockLayout.lastError)
            } else if (!dockLayout.floatPanel("vst3", 1180, 700)) {
                console.warn("[vst3] floatPanel failed:", dockLayout.lastError)
            }
            Qt.callLater(function () { vst3Bridge.openEditor() })
            return true
        }
        return vst3Bridge.openEditor()
    }

    function formatValue(row) {
        if (row.display !== undefined && row.display !== "")
            return row.display
        if (row.steps === 1)
            return row.value >= 0.5 ? "On" : "Off"
        return Number(row.value).toFixed(2)
    }

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.space4
        spacing: Theme.space3

        // ------------------------------------------------------------- header
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                text: "VST3 PLUGIN"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                font.letterSpacing: 1.2
            }

            Rectangle {
                implicitWidth: availableText.implicitWidth + 12
                height: 18
                radius: Theme.radiusSm
                color: vst3Bridge.available ? Theme.surface : Theme.panel
                border.width: 1
                border.color: vst3Bridge.available ? Theme.border : Theme.warn

                Text {
                    id: availableText
                    anchors.centerIn: parent
                    text: vst3Bridge.available ? "FFI ready" : "FFI unavailable"
                    color: vst3Bridge.available ? Theme.muted : Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }

            Item { Layout.fillWidth: true }

            Text {
                text: vst3Bridge.loaded ? "loaded" : "no plugin"
                color: vst3Bridge.loaded ? Theme.ok : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }
        }

        Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

        // -------------------------------------------------------- picker row
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            FerrousCombo {
                id: picker
                Layout.fillWidth: true
                model: vst3Bridge.plugins
                textRole: "label"
                currentIndex: vst3Bridge.selectedIndex
                enabled: vst3Bridge.available && vst3Bridge.pluginCount > 0
                         && !vst3Bridge.scanning
                onActivated: function (index) { vst3Bridge.selectIndex(index) }

                FerrousToolTip {
                    text: vst3Bridge.selectedLabel
                    shown: parent.hovered && vst3Bridge.selectedLabel !== ""
                }
            }

            FerrousButton {
                text: vst3Bridge.scanning ? "Scanning…" : "Scan"
                compact: true
                enabled: vst3Bridge.available && !vst3Bridge.scanning
                onClicked: root.startScan()
            }

            FerrousButton {
                text: "Load"
                compact: true
                accent: true
                enabled: vst3Bridge.available && !vst3Bridge.scanning
                         && vst3Bridge.selectedIndex >= 0
                onClicked: root.loadSelected()
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: vst3Bridge.scanStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight

                FerrousToolTip {
                    text: vst3Bridge.searchPathText
                    shown: scanHover.hovered
                }
                HoverHandler { id: scanHover }
            }
        }

        // ------------------------------------------------------ loaded plugin
        ColumnLayout {
            Layout.fillWidth: true
            spacing: Theme.space2
            visible: vst3Bridge.loaded

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Text {
                    Layout.fillWidth: true
                    text: vst3Bridge.pluginName
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTitle
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                }

                FerrousButton {
                    text: vst3Bridge.editorOpen
                          ? "Close editor"
                          : (vst3Bridge.editorAvailable ? "Open editor" : "No editor")
                    compact: true
                    accent: vst3Bridge.editorAvailable && !vst3Bridge.editorOpen
                    enabled: vst3Bridge.loaded
                             && (vst3Bridge.editorOpen || vst3Bridge.editorAvailable)
                    onClicked: {
                        if (vst3Bridge.editorOpen)
                            vst3Bridge.closeEditor()
                        else
                            root.openEditorAction()
                    }
                }

                FerrousButton {
                    text: "Unload"
                    compact: true
                    onClicked: vst3Bridge.unload()
                }
            }

            Text {
                Layout.fillWidth: true
                text: {
                    let line = vst3Bridge.pluginVendor
                    if (vst3Bridge.pluginCategory !== "")
                        line += (line !== "" ? " · " : "") + vst3Bridge.pluginCategory
                    if (vst3Bridge.pluginCid !== "")
                        line += (line !== "" ? " · " : "") + "cid " + vst3Bridge.pluginCid
                    return line
                }
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }

            Text {
                Layout.fillWidth: true
                visible: !vst3Bridge.editorAvailable
                text: vst3Bridge.hasEditor
                      ? ("editor unavailable: " + vst3Bridge.editorError)
                      : "this plugin has no editor"
                color: Theme.warn
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }
        }

        // ------------------------------------------------- programs + state
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3
            visible: vst3Bridge.loaded

            Text {
                text: "PROGRAM"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 1
            }

            FerrousCombo {
                Layout.fillWidth: true
                compact: true
                model: vst3Bridge.programs
                enabled: vst3Bridge.hasPrograms
                currentIndex: vst3Bridge.currentProgram
                displayText: vst3Bridge.hasPrograms ? currentText : "no factory programs"
                onActivated: function (index) { vst3Bridge.setProgram(index) }

                FerrousToolTip {
                    text: vst3Bridge.hasPrograms
                                   ? vst3Bridge.programListName
                                   : "the plugin exposes no factory programs"
                    shown: parent.hovered
                }
            }

            FerrousButton {
                text: "Save state"
                compact: true
                onClicked: vst3Bridge.saveState()
            }

            FerrousButton {
                text: "Load state"
                compact: true
                onClicked: vst3Bridge.loadState()
            }
        }

        // ------------------------------------------------------ main content
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: Theme.space3

            // Parameter list. Sliders honour the ABI's step count: 0 is
            // continuous, 1 is a toggle, n snaps to n+1 positions. read_only
            // parameters are visible but disabled.
            ColumnLayout {
                Layout.preferredWidth: 300
                Layout.maximumWidth: 340
                Layout.minimumWidth: 180
                Layout.fillHeight: true
                spacing: Theme.space2

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.space3

                    Text {
                        text: "PARAMETERS · " + vst3Bridge.paramCount
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 1
                    }

                    Item { Layout.fillWidth: true }

                    FerrousButton {
                        text: "Refresh"
                        compact: true
                        onClicked: vst3Bridge.refreshParams()
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    color: Theme.panel
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: Theme.border
                    clip: true

                    Text {
                        anchors.centerIn: parent
                        width: parent.width - 24
                        visible: vst3Bridge.paramCount === 0
                        text: vst3Bridge.loaded
                              ? "this plugin exposes no visible parameters"
                              : "load a plugin to list its parameters"
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                        horizontalAlignment: Text.AlignHCenter
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }

                    ListView {
                        id: paramList
                        anchors.fill: parent
                        anchors.margins: Theme.space2
                        clip: true
                        spacing: Theme.space1
                        model: vst3Bridge.params
                        boundsBehavior: Flickable.StopAtBounds
                        ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

                        delegate: Rectangle {
                            id: paramRow

                            required property int index
                            required property var paramId
                            required property string paramName
                            required property string units
                            required property int steps
                            required property real value
                            required property string display
                            required property bool readOnly
                            required property bool isBypass

                            readonly property real stepSize: steps <= 0 ? 0.001 : 1.0 / steps

                            width: ListView.view ? ListView.view.width : 0
                            height: 38
                            radius: Theme.radiusSm
                            color: index % 2 === 0 ? "transparent" : Theme.surface

                            ColumnLayout {
                                anchors.fill: parent
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                anchors.topMargin: 3
                                spacing: 0

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    Text {
                                        Layout.fillWidth: true
                                        text: paramRow.paramName
                                        color: paramRow.readOnly ? Theme.faint : Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        elide: Text.ElideRight
                                    }

                                    // Units and value are two fixed columns, so the numbers
                                    // line up down the list whether or not a row has units.
                                    Text {
                                        Layout.preferredWidth: 32
                                        text: paramRow.units
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }

                                    Text {
                                        Layout.preferredWidth: 56
                                        horizontalAlignment: Text.AlignRight
                                        text: root.formatValue(paramRow)
                                        color: paramRow.readOnly ? Theme.faint : Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMono
                                        elide: Text.ElideRight
                                    }
                                }

                                FerrousSlider {
                                    Layout.fillWidth: true
                                    implicitHeight: Theme.controlSm
                                    from: 0
                                    to: 1
                                    value: paramRow.value
                                    stepSize: paramRow.stepSize
                                    Accessible.role: Accessible.Slider
                                    Accessible.name: paramRow.paramName
                                    Accessible.description: root.formatValue(paramRow)
                                                            + (paramRow.units !== ""
                                                               ? " " + paramRow.units : "")
                                    snapMode: paramRow.steps > 0 ? Slider.SnapAlways
                                                                 : Slider.NoSnap
                                    enabled: !paramRow.readOnly
                                    onMoved: vst3Bridge.setParam(paramRow.paramId, value)

                                    FerrousToolTip {
                                        text: paramRow.readOnly
                                                      ? "read-only parameter"
                                                      : (paramRow.paramName + " · "
                                                         + root.formatValue(paramRow))
                                        shown: parent.hovered
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Native editor placeholder. The child HWND is placed over this
            // item in physical pixels; QML behind it is not visible while open.
            Rectangle {
                id: editorArea

                property real cornerRadius: Theme.radiusSm

                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.minimumWidth: 160
                radius: cornerRadius
                color: Theme.bg
                border.width: 1
                border.color: vst3Bridge.editorOpen ? Theme.accentDim : Theme.border
                clip: true

                Column {
                    anchors.centerIn: parent
                    width: parent.width - 32
                    spacing: Theme.space3
                    visible: !vst3Bridge.editorOpen

                    Text {
                        width: parent.width
                        text: vst3Bridge.loaded
                              ? (vst3Bridge.editorAvailable
                                 ? "Plugin editor"
                                 : "No embedded editor")
                              : "No plugin loaded"
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontBody
                        horizontalAlignment: Text.AlignHCenter
                    }

                    Text {
                        width: parent.width
                        text: vst3Bridge.loaded
                              ? (vst3Bridge.editorAvailable
                                 ? "Open editor to host the plugin's own window here.\n"
                                   + vst3Bridge.editorSizeText
                                 : vst3Bridge.editorError)
                              : "Scan and load a VST3 plugin to see its parameters and editor."
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                        horizontalAlignment: Text.AlignHCenter
                    }
                }

                Text {
                    anchors.left: parent.left
                    anchors.bottom: parent.bottom
                    anchors.margins: 6
                    visible: vst3Bridge.editorOpen
                    text: vst3Bridge.editorMappingText
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }
        }

        // ------------------------------------------------------------ status
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: vst3Bridge.stateStatus + " · " + vst3Bridge.editorStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }

            Text {
                visible: vst3Bridge.statePath !== ""
                text: vst3Bridge.stateStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideMiddle

                FerrousToolTip {
                    text: vst3Bridge.statePath
                    shown: stateHover.hovered
                }
                HoverHandler { id: stateHover }
            }
        }

        // The bridge's own failure text, when there is one.
        FerrousBanner {
            Layout.fillWidth: true
            active: vst3Bridge.lastError !== ""
            tone: "warn"
            title: vst3Bridge.lastError
        }
    }
}
