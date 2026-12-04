import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// Filters tab of the Properties group (`filters` panel id).
//
// Everything below is generated: the Add-filter menu and each parameter editor
// come from `filtersBridge.kindGroups` / `filtersBridge.rows`, which are built
// from `ferrous.filters.schema/1`. Planned (not implemented) filters are never
// in the menu. Edits stay local until Apply, which writes one
// `ferrous_source_update_json` item with both chains.
Rectangle {
    id: root

    property real selectedSourceId: -1
    property string presetStatus: ""

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)

    function syncSelection() {
        const id = Number(root.selectedSourceId)
        filtersBridge.setSourceId(id > 0 ? id : 0)
    }

    function selectedPreset() {
        const list = filtersBridge.presets
        if (presetCombo.currentIndex < 0 || presetCombo.currentIndex >= list.length)
            return ""
        return list[presetCombo.currentIndex].name
    }

    function addFilter(kindId) {
        filtersBridge.add(kindId)
    }

    function showParam(row, param) {
        return param.advanced !== true || row.advancedOpen === true
    }

    // One flat menu model: a disabled header per schema category, then the
    // implemented kinds of that category. Only `kinds` (implemented) is read,
    // so a planned filter can never be offered.
    function addMenuModel() {
        const out = []
        const groups = filtersBridge.kindGroups
        for (let g = 0; g < groups.length; ++g) {
            out.push({ header: true, label: groups[g].category, id: "" })
            const kinds = groups[g].kinds
            for (let k = 0; k < kinds.length; ++k) {
                out.push({
                             header: false,
                             label: kinds[k].label,
                             id: kinds[k].id,
                             help: kinds[k].help
                         })
            }
        }
        return out
    }

    function savePreset() {
        const name = presetNameField.text.trim()
        if (name === "")
            return
        if (filtersBridge.savePreset(name)) {
            presetNameField.text = ""
            presetStatus = "saved " + name
        }
    }

    onSelectedSourceIdChanged: syncSelection()
    Component.onCompleted: syncSelection()

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        DockRail {
            Layout.fillWidth: true
            active: root.dockActive
            label: filtersBridge.available
                   ? (filtersBridge.media === "audio" ? qsTr("Audio filters")
                                                      : qsTr("Video filters"))
                   : qsTr("Filters unavailable")
            showMenu: true
            onFloatRequested: root.dockCommand("float")
            onCloseRequested: root.dockCommand("close")
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space3
            spacing: Theme.space3

        // Media switch stays; the eyebrow and the "FFI ready" chip go (C03/C15).
        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space2
            visible: filtersBridge.hasSource

            FerrousSegmented {
                model: [
                    { label: qsTr("Video"), width: 64 },
                    { label: qsTr("Audio"), width: 64 }
                ]
                currentIndex: filtersBridge.media === "audio" ? 1 : 0
                onActivated: function (index) {
                    filtersBridge.setMedia(index === 1 ? "audio" : "video")
                }
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                visible: !filtersBridge.available
                implicitWidth: ffiText.implicitWidth + Theme.space3
                implicitHeight: 20
                radius: Theme.radiusBadge
                color: Theme.panel
                border.width: Theme.borderWidth
                border.color: Theme.warn

                Text {
                    id: ffiText
                    anchors.centerIn: parent
                    text: qsTr("Filters unavailable")
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                }

                ToolTip.visible: ffiHover.hovered
                ToolTip.text: filtersBridge.detail
                HoverHandler { id: ffiHover }
            }
        }

        // -------------------------------------------------------- empty states
        Text {
            Layout.fillWidth: true
            visible: !filtersBridge.available
            text: qsTr("The filter service is not available.\n") + filtersBridge.detail
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            lineHeight: 16
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }

        Text {
            Layout.fillWidth: true
            visible: filtersBridge.available && !filtersBridge.hasSource
            text: "Select a source in the Sources dock to edit its video and audio filtered chain. "
                  + "The chain belongs to the selected scene item."
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            wrapMode: Text.WordWrap
        }

        // ------------------------------------------------------------- source
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: filtersBridge.available && filtersBridge.hasSource
            spacing: Theme.space2

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Text {
                    Layout.fillWidth: true
                    text: filtersBridge.sourceName
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTitle
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                }

                Text {
                    text: "id " + filtersBridge.sourceId
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Text {
                    Layout.fillWidth: true
                    text: filtersBridge.filterCount + " / " + filtersBridge.maxChain
                          + (filtersBridge.media === "video" ? " video" : " audio")
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }

                Text {
                    visible: filtersBridge.dirty
                    text: "unsaved"
                    color: Theme.warn
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }

                FerrousButton {
                    id: addButton
                    text: "Add filter ▾"
                    compact: true
                    accent: true
                    enabled: filtersBridge.filterCount < filtersBridge.maxChain
                    onClicked: addMenu.open()
                }

                Menu {
                    id: addMenu
                    parent: addButton
                    y: addButton.height + 2
                    width: 230

                    background: Rectangle {
                        color: Theme.surface
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: Theme.border
                    }

                    Repeater {
                        model: root.addMenuModel()

                        MenuItem {
                            id: addMenuItem
                            required property var modelData

                            text: modelData.header ? modelData.label.toUpperCase()
                                                   : modelData.label
                            enabled: !modelData.header
                            font.pixelSize: modelData.header ? 9 : 11
                            font.bold: modelData.header
                            font.family: Theme.uiFont
                            onTriggered: {
                                if (!modelData.header)
                                    root.addFilter(modelData.id)
                            }

                            ToolTip.visible: hovered && !modelData.header
                                             && modelData.help !== undefined
                                             && modelData.help !== ""
                            ToolTip.text: modelData.help !== undefined ? modelData.help : ""
                            ToolTip.delay: 500
                        }
                    }

                    MenuSeparator { visible: filtersBridge.planned.length > 0 }

                    MenuItem {
                        visible: filtersBridge.planned.length > 0
                        enabled: false
                        text: filtersBridge.planned.length + " planned filter(s) hidden"
                    }
                }
            }

            Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

            // --------------------------------------------------------- chain
            ScrollView {
                // Page Up/Down and Home/End belong to the scroll area, not to a
                // focused child: the pane is its own Tab stop and moves its own flickable
                // (measured: with the flickable focused, Page Down left contentY at 0).
                activeFocusOnTab: true
                Accessible.role: Accessible.Pane
                Accessible.name: qsTr("Filter chain")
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
                id: chainScroll
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                contentWidth: availableWidth
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                ScrollBar.vertical.policy: ScrollBar.AsNeeded

                Text {
                    anchors.centerIn: parent
                    width: parent.width - 20
                    visible: filtersBridge.filterCount === 0
                    text: "No filters on this source yet. Add one from the menu; "
                          + "the list only offers filters this renderer implements."
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    wrapMode: Text.WordWrap
                    horizontalAlignment: Text.AlignHCenter
                }

                ColumnLayout {
                    width: chainScroll.availableWidth
                    spacing: Theme.space2

                    Repeater {
                        model: filtersBridge.rows

                        Rectangle {
                            id: filterRow

                            required property var modelData
                            required property int index

                            readonly property var row: filterRow.modelData

                            Layout.fillWidth: true
                            implicitHeight: rowColumn.implicitHeight + 10
                            radius: Theme.radiusSm
                            color: Theme.panel
                            border.width: 1
                            border.color: (row.error !== "" || !row.valid)
                                          ? Theme.warn
                                          : (row.enabled ? Theme.border : Theme.lineSoft)

                            ColumnLayout {
                                id: rowColumn
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                spacing: Theme.space2

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    FerrousButton {
                                        text: filterRow.row.enabled ? "On" : "Off"
                                        compact: true
                                        implicitWidth: 34
                                        selected: filterRow.row.enabled
                                        onClicked: filtersBridge.setEnabled(
                                                       filterRow.index,
                                                       !filterRow.row.enabled)
                                    }

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 0

                                        Text {
                                            Layout.fillWidth: true
                                            text: filterRow.row.label
                                            color: filterRow.row.enabled ? Theme.text
                                                                         : Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontMeta
                                            font.weight: Font.DemiBold
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            text: filterRow.row.summary
                                            visible: filterRow.row.summary !== ""
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            elide: Text.ElideRight
                                        }
                                    }

                                    FerrousButton {
                                        text: "↑"
                                        compact: true
                                        implicitWidth: 24
                                        implicitHeight: Theme.controlSm
                                        enabled: filterRow.index > 0
                                        Accessible.name: qsTr("Move filter earlier")
                                        onClicked: filtersBridge.move(filterRow.index,
                                                                      filterRow.index - 1)

                                        ToolTip.visible: hovered
                                        ToolTip.text: "Move earlier in the chain"
                                    }

                                    FerrousButton {
                                        text: "↓"
                                        compact: true
                                        implicitWidth: 24
                                        implicitHeight: Theme.controlSm
                                        enabled: filterRow.index + 1 < filtersBridge.filterCount
                                        Accessible.name: qsTr("Move filter later")
                                        onClicked: filtersBridge.move(filterRow.index,
                                                                      filterRow.index + 1)

                                        ToolTip.visible: hovered
                                        ToolTip.text: "Move later in the chain"
                                    }

                                    FerrousButton {
                                        text: "×"
                                        compact: true
                                        implicitWidth: 24
                                        implicitHeight: Theme.controlSm
                                        danger: false
                                        Accessible.name: qsTr("Remove filter")
                                        onClicked: filtersBridge.remove(filterRow.index)

                                        ToolTip.visible: hovered
                                        ToolTip.text: "Remove this filter"
                                    }
                                }

                                Repeater {
                                    model: filterRow.row.params

                                    FilterParamRow {
                                        Layout.fillWidth: true
                                        filterIndex: filterRow.index
                                        param: modelData
                                        visible: root.showParam(filterRow.row, modelData)
                                        onEdited: function (paramId, value) {
                                            filtersBridge.setParam(filterRow.index, paramId, value)
                                        }
                                    }
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2
                                    visible: filterRow.row.hasAdvanced

                                    FerrousButton {
                                        text: filterRow.row.advancedOpen ? "Less" : "More"
                                        compact: true
                                        onClicked: filtersBridge.setAdvanced(
                                                       filterRow.index,
                                                       !filterRow.row.advancedOpen)

                                        ToolTip.visible: hovered
                                        ToolTip.text: "Advanced settings"
                                    }

                                    Item { Layout.fillWidth: true }
                                }

                                Text {
                                    Layout.fillWidth: true
                                    visible: filterRow.row.error !== ""
                                    text: filterRow.row.error
                                    color: Theme.warn
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    Layout.fillWidth: true
                                    visible: filterRow.row.error === "" && filterRow.row.incomplete
                                    text: "incomplete: choose the missing value before Apply"
                                    color: Theme.warn
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }
                    }
                }
            }

            // ------------------------------------------------------ validation
            ColumnLayout {
                Layout.fillWidth: true
                spacing: Theme.space1
                visible: filtersBridge.errors.length > 0 || filtersBridge.warnings.length > 0

                Repeater {
                    model: filtersBridge.errors

                    Text {
                        Layout.fillWidth: true
                        text: "• " + (modelData.path !== "" ? modelData.path + " — " : "")
                              + modelData.message
                        color: Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                Repeater {
                    model: filtersBridge.warnings

                    Text {
                        Layout.fillWidth: true
                        text: "• " + (modelData.path !== "" ? modelData.path + " — " : "")
                              + modelData.message
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }
            }

            // ---------------------------------------------------------- footer
            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                FerrousButton {
                    text: "Revert"
                    compact: true
                    enabled: filtersBridge.dirty
                    onClicked: filtersBridge.revert()

                    ToolTip.visible: hovered
                    ToolTip.text: "Discard local edits and reload the scene item's chain"
                }

                FerrousButton {
                    Layout.fillWidth: true
                    text: "Apply"
                    compact: true
                    accent: true
                    enabled: filtersBridge.canApply
                    onClicked: filtersBridge.apply()

                    ToolTip.visible: hovered
                    ToolTip.text: filtersBridge.valid
                                 ? "Validate and write both chains in one update"
                                 : "Fix the validation errors first"
                }
            }

            Text {
                Layout.fillWidth: true
                text: filtersBridge.lastError !== "" ? filtersBridge.lastError
                                                     : filtersBridge.status
                color: filtersBridge.lastError !== "" ? Theme.warn : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
                maximumLineCount: 3
                elide: Text.ElideRight
            }

            // ---------------------------------------------------- preset bar
            Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                ComboBox {
                    id: presetCombo
                    Layout.fillWidth: true
                    implicitHeight: 24
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    model: filtersBridge.presets
                    textRole: "label"
                    displayText: filtersBridge.presetCount === 0
                                 ? "no presets for this media"
                                 : (currentIndex >= 0 && currentIndex < filtersBridge.presetCount
                                    ? filtersBridge.presets[currentIndex].label : "")

                    ToolTip.visible: hovered && filtersBridge.presetCount > 0
                    ToolTip.text: root.selectedPreset() !== ""
                                 ? "Load '" + root.selectedPreset() + "' into the local chain"
                                 : ""
                }

                FerrousButton {
                    text: "Load"
                    compact: true
                    enabled: root.selectedPreset() !== ""
                    onClicked: {
                        const name = root.selectedPreset()
                        if (name !== "")
                            filtersBridge.loadPreset(name)
                    }
                }

                FerrousButton {
                    text: "Delete"
                    compact: true
                    enabled: root.selectedPreset() !== ""
                    onClicked: {
                        const name = root.selectedPreset()
                        if (name !== "")
                            filtersBridge.deletePreset(name)
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                TextField {
                    id: presetNameField
                    Layout.fillWidth: true
                    implicitHeight: 24
                    placeholderText: "Preset name"
                    selectByMouse: true
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    color: Theme.text
                    leftPadding: 6
                    rightPadding: 6
                    topPadding: 0
                    bottomPadding: 0
                    background: Rectangle {
                        color: Theme.surface
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: presetNameField.activeFocus ? Theme.accent : Theme.border
                    }
                    onAccepted: root.savePreset()
                }

                FerrousButton {
                    id: savePresetButton
                    text: "Save as"
                    compact: true
                    enabled: presetNameField.text.trim() !== "" && filtersBridge.filterCount > 0
                    onClicked: root.savePreset()
                }

                FerrousButton {
                    text: "Import…"
                    compact: true
                    onClicked: importDialog.open()
                }

                FerrousButton {
                    text: "Export…"
                    compact: true
                    enabled: root.selectedPreset() !== ""
                    onClicked: {
                        if (root.selectedPreset() !== "") {
                            exportDialog.currentFile = "file:///"
                                                       + verifyDir.split("\\").join("/")
                                                       + "/filter-presets-export.json"
                            exportDialog.open()
                        }
                    }
                }
            }

            Text {
                Layout.fillWidth: true
                visible: root.presetStatus !== ""
                text: root.presetStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }
        }
    }

    FileDialog {
        id: importDialog
        title: "Import filter presets"
        fileMode: FileDialog.OpenFile
        nameFilters: ["Filter presets (*.json)", "All files (*)"]
        onAccepted: {
            var path = importDialog.selectedFile.toString()
            if (path.indexOf("file:///") === 0)
                path = path.substring(8)
            filtersBridge.importPreset(decodeURIComponent(path))
        }
    }

    FileDialog {
        id: exportDialog
        title: "Export filter preset"
        fileMode: FileDialog.SaveFile
        defaultSuffix: "json"
        nameFilters: ["Filter presets (*.json)", "All files (*)"]
        onAccepted: {
            var path = exportDialog.selectedFile.toString()
            if (path.indexOf("file:///") === 0)
                path = path.substring(8)
            filtersBridge.exportPreset(decodeURIComponent(path), root.selectedPreset())
        }
    }
}
