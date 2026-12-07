pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// FiltersDialog — the Filters dock, rebuilt as a staged modal
// (docs/mockups/ui-vertical-studio.html, "Filters is a dialog too — the dock
// is gone"; chain, enable key, A/B preview and picker from
// docs/mockups/ui-editing-docks.html §1; frame measured in
// docs/mockups/ui-chrome.html §02: 52 px header, body slot, 52 px footer,
// Esc closes, Return applies).
//
// The dialog owns no chain and calls no bridge. The caller passes the chain
// rows, the add-picker's kind list and the frame cost; every edit leaves as a
// signal, and the caller's model (today `FiltersBridge`, whose local chain is
// already staged) updates the rows. Apply commits, Close discards — the same
// staged-diff language as Settings and the transform editors.
//
// Usage (drop the file next to Theme.qml, FerrousButton.qml and
// FilterParamRow.qml):
//
//   FiltersDialog {
//       id: filtersDialog
//       sourceName: filtersBridge.sourceName
//       rows: filtersBridge.rows
//       kindGroups: filtersBridge.kindGroups
//       maxChain: filtersBridge.maxChain
//       dirty: filtersBridge.dirty
//       valid: filtersBridge.valid
//       frameCostMs: -1                      // the bridge has no cost yet
//       statusText: filtersBridge.lastError !== "" ? filtersBridge.lastError
//                                                  : filtersBridge.status
//       statusWarn: filtersBridge.lastError !== "" || !filtersBridge.valid
//       onAddRequested: function (kindId) { filtersBridge.add(kindId) }
//       onMoveRequested: function (from, to) { filtersBridge.move(from, to) }
//       onEnabledRequested: function (index, enabled) { filtersBridge.setEnabled(index, enabled) }
//       onParamEdited: function (index, paramId, value) { filtersBridge.setParam(index, paramId, value) }
//       onRemoveRequested: function (index) { filtersBridge.remove(index) }
//       onResetRequested: function (index) { root.resetFilter(index) }
//       onAdvancedRequested: function (index, open) { filtersBridge.setAdvanced(index, open) }
//       onApplyRequested: filtersBridge.apply()
//       onCloseRequested: filtersBridge.revert()
//   }
//   filtersDialog.open()
Popup {
    id: dialog

    // ------------------------------------------------------------ caller data
    property string title: qsTr("Filters")
    property string subtitle: ""
    property string sourceName: ""

    // [{ index, id, label, category, enabled, summary, incomplete, valid,
    //    error, hasAdvanced, advancedOpen, params: [...] }] — the shape
    // FiltersBridge::rows already builds. Never mutated here.
    property var rows: []
    // The selected filter (index into `rows`); -1 when nothing is selected.
    property int selectedIndex: -1

    // The add picker: [{ category, kinds: [{ id, label, help }] }], the shape
    // FiltersBridge::kindGroups already builds. Only implemented kinds appear.
    property var kindGroups: []
    property int maxChain: 64

    // Per-filter cost in milliseconds per frame. -1 (or NaN) means the engine
    // has not measured it: the footer then says so instead of printing 0.00.
    property real frameCostMs: -1

    property bool dirty: false
    property bool valid: true
    property string statusText: ""
    property bool statusWarn: false

    // The A/B preview is the source's real output, not a stock image: the
    // caller supplies one frame before the selected filter and one after it
    // (file or qrc URL). Either may be empty; both empty shows the honest
    // "no preview frame yet" line instead of an invented picture.
    property string previewBefore: ""
    property string previewAfter: ""

    // Optional explicit first field; otherwise the first param editor is used.
    property var firstField: null
    // Set false to keep the dialog open after Apply (the caller closes it once
    // the bridge confirms the write).
    property bool closeOnApply: true

    signal addRequested(string kindId)
    signal removeRequested(int index)
    signal moveRequested(int from, int to)
    signal enabledRequested(int index, bool enabled)
    signal paramEdited(int index, string paramId, var value)
    signal resetRequested(int index)
    signal advancedRequested(int index, bool open)
    signal selectRequested(int index)
    signal applyRequested()
    signal closeRequested()

    // ------------------------------------------------------------------ frame
    property int headerHeight: 52
    property int footerHeight: 52
    property int chainWidth: 214
    // 27 px chain rows, the mockup's `.frow` height. The dock uses the same
    // metric, so the two surfaces cannot drift apart.
    readonly property int rowHeight: Theme.scaled(27)
    readonly property int rowPitch: rowHeight + Theme.space1

    // 2 px accent bar + a 10–15 % wash (docs/mockups/README.md, "Selection").
    readonly property color selectionWash: Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                    Theme.accent.b, 0.14)

    // Drag state for the chain grip (the only reorder affordance).
    property int dragFrom: -1
    property real dragDy: 0

    // The add picker's flattened, filtered rows (internal).
    property var pickerRows: []

    parent: Overlay.overlay
    anchors.centerIn: parent
    implicitWidth: 560
    implicitHeight: 520
    // 460 minimum: below that the 214 px chain and a usable param column stop
    // fitting side by side.
    width: Math.max(460, Math.min(implicitWidth, (parent ? parent.width : implicitWidth) - 48))
    height: Math.max(280, Math.min(implicitHeight, (parent ? parent.height : implicitHeight) - 48))
    modal: true
    dim: false
    focus: true
    padding: 0
    closePolicy: Popup.NoAutoClose

    // ------------------------------------------------------------------ state
    readonly property var selectedRow: (dialog.selectedIndex >= 0
                                       && dialog.selectedIndex < dialog.rows.length)
                                      ? dialog.rows[dialog.selectedIndex] : null
    readonly property bool canApply: dialog.dirty && dialog.valid
    readonly property bool canAdd: dialog.rows.length < dialog.maxChain

    function isUsed(kindId) {
        for (let i = 0; i < dialog.rows.length; ++i) {
            if (String(dialog.rows[i].id) === String(kindId))
                return true
        }
        return false
    }

    function select(index) {
        if (index === dialog.selectedIndex)
            return
        dialog.selectedIndex = index
        dialog.selectRequested(index)
    }

    function stepSelection(step) {
        if (dialog.rows.length === 0)
            return
        const next = dialog.selectedIndex + step
        if (next < 0 || next >= dialog.rows.length)
            return
        dialog.select(next)
    }

    function enable(index, enabledFlag) {
        dialog.enabledRequested(index, enabledFlag)
    }

    function apply() {
        if (!dialog.canApply)
            return
        dialog.applyRequested()
        if (dialog.closeOnApply)
            dialog.close()
    }

    // Close is the discard: the caller reverts its local chain (FiltersBridge
    // keeps one) or simply drops the dialog; nothing was written.
    function dismiss() {
        dialog.closeRequested()
        dialog.close()
    }

    // ------------------------------------------------------------ frame cost
    function costText() {
        const count = dialog.rows.length
        const filters = count === 1 ? qsTr("1 filter") : qsTr("%1 filters").arg(count)
        const cost = Number(dialog.frameCostMs)
        if (!isFinite(cost) || cost < 0)
            return filters + qsTr(" · frame cost not measured")
        return filters + qsTr(" · +%1 ms per frame").arg(cost.toFixed(2))
    }

    // --------------------------------------------------------------- reorder
    function beginDrag(index) {
        dialog.dragFrom = index
        dialog.dragDy = 0
    }

    function updateDrag(dy) {
        if (dialog.dragFrom >= 0)
            dialog.dragDy = dy
    }

    function finishDrag(index) {
        if (dialog.dragFrom < 0)
            return
        const steps = Math.round(dialog.dragDy / dialog.rowPitch)
        const to = Math.max(0, Math.min(dialog.rows.length - 1, index + steps))
        dialog.dragFrom = -1
        dialog.dragDy = 0
        if (to !== index)
            dialog.moveRequested(index, to)
    }

    function cancelDrag() {
        dialog.dragFrom = -1
        dialog.dragDy = 0
    }

    // Where the 2 px insertion line sits while a row is held.
    function dropLineY() {
        if (dialog.dragFrom < 0)
            return 0
        const steps = Math.round(dialog.dragDy / dialog.rowPitch)
        const landing = Math.max(0, Math.min(dialog.rows.length - 1, dialog.dragFrom + steps))
        return (landing + (steps > 0 ? 1 : 0)) * dialog.rowPitch
    }

    // ------------------------------------------------------------------- keys
    Shortcut {
        sequence: StandardKey.Cancel
        enabled: dialog.visible && !picker.opened
        onActivated: dialog.dismiss()
    }

    Shortcut {
        sequence: "Return"
        enabled: dialog.visible && !picker.opened
        onActivated: dialog.apply()
    }

    onOpened: {
        // Nothing selected (or a stale index from another source): start on the
        // first filter, so the first field is a real parameter, not the list.
        if (dialog.selectedIndex < 0 || dialog.selectedIndex >= dialog.rows.length)
            dialog.selectedIndex = dialog.rows.length > 0 ? 0 : -1
        Qt.callLater(dialog.focusFirstField)
    }

    function firstTextInput(item) {
        if (item === null || item === undefined)
            return null
        if (typeof item.text !== "undefined" && typeof item.cursorPosition !== "undefined"
                && item.visible === true && item.enabled === true && item.readOnly !== true)
            return item
        const kids = item.children
        if (kids !== undefined && kids !== null) {
            for (let i = 0; i < kids.length; ++i) {
                const found = firstTextInput(kids[i])
                if (found !== null)
                    return found
            }
        }
        const inner = item.contentItem
        if (inner !== undefined && inner !== null && inner !== item)
            return firstTextInput(inner)
        return null
    }

    // Focus starts in the first field: the selected filter's first parameter,
    // else the chain (so Up/Down work), else the add button.
    function focusFirstField() {
        if (dialog.firstField !== null && dialog.firstField !== undefined) {
            dialog.firstField.forceActiveFocus()
            return true
        }
        if (dialog.selectedRow !== null) {
            const field = firstTextInput(paramsColumn)
            if (field !== null) {
                field.forceActiveFocus()
                return true
            }
        }
        if (chainFlick !== null) {
            chainFlick.forceActiveFocus()
            return true
        }
        return false
    }

    Overlay.modal: Rectangle { color: Theme.scrim }

    background: Item {
        // Stacked quads, no blur pass (GPU-BUDGET: a dialog adds no pass).
        Rectangle {
            anchors.fill: surface
            anchors.margins: -Theme.space2
            y: Theme.space1
            radius: surface.radius + Theme.space2
            color: Theme.shadowModal
            opacity: 0.35
            z: -2
        }

        Rectangle {
            anchors.fill: surface
            anchors.margins: -Theme.space1
            y: Theme.space2
            radius: surface.radius + Theme.space1
            color: Theme.shadowModal
            opacity: 0.45
            z: -1
        }

        Rectangle {
            id: surface
            anchors.fill: parent
            color: Theme.modalFill
            radius: Theme.radiusPanel
            border.width: Theme.borderWidth
            border.color: Theme.border
        }
    }

    // ------------------------------------------------------------------- bits
    component Chip: Rectangle {
        id: chip

        property string label: ""

        implicitWidth: Math.min(180, chipText.implicitWidth + 12)
        implicitHeight: 20
        radius: Theme.pill(height)
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.lineSoft

        Text {
            id: chipText
            anchors.centerIn: parent
            width: Math.min(implicitWidth, chip.width - 12)
            text: chip.label
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            elide: Text.ElideRight
        }
    }

    // The enable key: 24 × 20, a power glyph, lit accent = on, faint = off.
    // Never a switch (docs/mockups/ui-editing-docks.html, "enable is a key").
    component PowerKey: Item {
        id: key

        // Not `onState`: a root-level `onXxx` property is parsed as a signal
        // handler and its binding is silently dropped (see Theme.accentInk).
        property bool keyOn: false
        property string filterLabel: ""

        signal toggled()

        implicitWidth: 24
        implicitHeight: 20
        activeFocusOnTab: true
        Accessible.role: Accessible.CheckBox
        Accessible.name: qsTr("Enable %1").arg(key.filterLabel)
        Accessible.checked: key.keyOn

        Keys.onSpacePressed: key.toggled()
        Keys.onReturnPressed: key.toggled()

        Rectangle {
            anchors.fill: parent
            radius: Theme.radiusSm
            color: key.keyOn ? Theme.accentSoft
                             : (keyHover.hovered ? Theme.hover : Theme.panel)
            border.width: key.activeFocus ? Theme.focusWidth : Theme.borderWidth
            border.color: key.keyOn ? Theme.accentDim
                                    : (key.activeFocus ? Theme.accent : Theme.border)

            Text {
                anchors.centerIn: parent
                text: "\uE7E8"                        // MDL2 PowerButton; the sheet has no power mark
                color: key.keyOn ? Theme.accent : Theme.faint
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconSm
            }

            HoverHandler {
                id: keyHover
                cursorShape: Qt.PointingHandCursor
            }

            TapHandler {
                onTapped: {
                    key.forceActiveFocus()
                    key.toggled()
                }
            }
        }
    }

    contentItem: FocusScope {
        focus: true
        Accessible.role: Accessible.Dialog
        Accessible.name: dialog.title
        Accessible.description: qsTr("Press Escape to close, Return to apply.")

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // ------------------------------------------------------- header
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.headerHeight

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space5
                    anchors.rightMargin: Theme.space3
                    spacing: Theme.space3

                    Column {
                        Layout.fillWidth: true
                        spacing: 0

                        Text {
                            width: parent.width
                            text: dialog.title
                            color: Theme.text
                            font.family: Theme.displayFont
                            font.pixelSize: Theme.fontHeading
                            font.weight: Font.DemiBold
                            elide: Text.ElideRight
                        }

                        Text {
                            width: parent.width
                            visible: text !== ""
                            text: dialog.subtitle
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            elide: Text.ElideRight
                        }
                    }

                    Chip {
                        visible: dialog.sourceName !== ""
                        label: dialog.sourceName
                    }

                    FerrousButton {
                        id: addButton
                        iconOnly: true
                        iconName: "plus"
                        enabled: dialog.canAdd
                        Accessible.name: qsTr("Add a filter")
                        onClicked: dialog.openPicker()

                        FerrousToolTip {
                            text: dialog.canAdd
                                          ? qsTr("Add a filter · %1 of %2 used")
                                            .arg(dialog.rows.length).arg(dialog.maxChain)
                                          : qsTr("The chain is full (%1)").arg(dialog.maxChain)
                            shown: parent.hovered
                        }
                    }

                    FerrousButton {
                        iconOnly: true
                        iconName: "close"
                        Accessible.name: qsTr("Close")
                        onClicked: dialog.dismiss()

                        FerrousToolTip {
                            text: qsTr("Close and discard the staged chain · Esc")
                            shown: parent.hovered
                        }
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // --------------------------------------------------------- body
            RowLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.margins: Theme.space5
                spacing: Theme.space4

                // ------------------------------------------- the ordered chain
                ColumnLayout {
                    Layout.preferredWidth: dialog.chainWidth
                    Layout.fillHeight: true
                    spacing: Theme.space2

                    Flickable {
                        id: chainFlick
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        contentWidth: width
                        contentHeight: chainRows.height
                        activeFocusOnTab: true
                        Accessible.role: Accessible.List
                        Accessible.name: qsTr("Filter chain")

                        Keys.onUpPressed: dialog.stepSelection(-1)
                        Keys.onDownPressed: dialog.stepSelection(1)

                        ScrollBar.vertical: ScrollBar {
                            policy: ScrollBar.AsNeeded
                        }

                        Item {
                            id: chainRows
                            width: chainFlick.width - Theme.space3
                            height: Math.max(1, dialog.rows.length * dialog.rowPitch)

                            Repeater {
                                model: dialog.rows

                                Rectangle {
                                    id: chainRow

                                    required property var modelData
                                    required property int index

                                    readonly property var row: chainRow.modelData
                                    readonly property bool current: dialog.selectedIndex === chainRow.index

                                    width: chainRows.width
                                    height: dialog.rowHeight
                                    y: chainRow.index * dialog.rowPitch
                                       + (dialog.dragFrom === chainRow.index ? dialog.dragDy : 0)
                                    z: dialog.dragFrom === chainRow.index ? 2 : 0
                                    opacity: dialog.dragFrom === chainRow.index ? 0.92 : 1
                                    radius: Theme.radiusSm
                                    color: chainRow.current ? dialog.selectionWash
                                                            : (rowHover.hovered ? Theme.hover
                                                                                : "transparent")
                                    border.width: (chainRow.row.error !== "" || chainRow.row.valid === false)
                                                  ? Theme.borderWidth : 0
                                    border.color: Theme.warn

                                    HoverHandler { id: rowHover }

                                    // Selection: the whole row except the grip and the key.
                                    MouseArea {
                                        anchors.fill: parent
                                        acceptedButtons: Qt.LeftButton
                                        onClicked: dialog.select(chainRow.index)
                                    }

                                    // 2 px accent bar on the selected row.
                                    Rectangle {
                                        visible: chainRow.current
                                        x: 0
                                        y: Theme.space1
                                        width: Theme.focusWidth
                                        height: chainRow.height - 2 * Theme.space1
                                        radius: Theme.space1
                                        color: Theme.accent
                                    }

                                    RowLayout {
                                        anchors.fill: parent
                                        anchors.leftMargin: Theme.space2
                                        anchors.rightMargin: Theme.space2
                                        spacing: Theme.space2

                                        // The grip is the only reorder affordance.
                                        Item {
                                            id: grip
                                            Layout.preferredWidth: 14
                                            Layout.fillHeight: true
                                            activeFocusOnTab: true
                                            Accessible.name: qsTr("Reorder %1").arg(chainRow.row.label)

                                            Keys.onUpPressed: function (event) {
                                                if (event.modifiers & Qt.AltModifier) {
                                                    dialog.moveRequested(chainRow.index,
                                                                         chainRow.index - 1)
                                                    event.accepted = true
                                                }
                                            }
                                            Keys.onDownPressed: function (event) {
                                                if (event.modifiers & Qt.AltModifier) {
                                                    dialog.moveRequested(chainRow.index,
                                                                         chainRow.index + 1)
                                                    event.accepted = true
                                                }
                                            }

                                            Text {
                                                anchors.centerIn: parent
                                                text: "⋮⋮"
                                                color: grip.activeFocus ? Theme.muted : Theme.faint
                                                font.family: Theme.monoFont
                                                font.pixelSize: Theme.fontMicro
                                                font.letterSpacing: -1
                                            }

                                            MouseArea {
                                                id: gripDrag
                                                anchors.fill: parent
                                                cursorShape: Qt.SizeVerCursor
                                                property real pressY: 0

                                                onPressed: function (mouse) {
                                                    grip.forceActiveFocus()
                                                    gripDrag.pressY = mapToItem(chainRows, mouse.x,
                                                                                mouse.y).y
                                                    dialog.beginDrag(chainRow.index)
                                                }
                                                onPositionChanged: function (mouse) {
                                                    if (!pressed)
                                                        return
                                                    dialog.updateDrag(mapToItem(chainRows, mouse.x,
                                                                                mouse.y).y
                                                                      - gripDrag.pressY)
                                                }
                                                onReleased: dialog.finishDrag(chainRow.index)
                                                onCanceled: dialog.cancelDrag()
                                            }
                                        }

                                        PowerKey {
                                            id: key
                                            Layout.alignment: Qt.AlignVCenter
                                            keyOn: chainRow.row.enabled === true
                                            filterLabel: chainRow.row.label
                                            onToggled: dialog.enable(chainRow.index, !chainRow.row.enabled)
                                        }

                                        Text {
                                            Layout.fillWidth: true
                                            text: chainRow.row.label
                                            color: chainRow.row.enabled === true ? Theme.text
                                                                                 : Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontBody
                                            elide: Text.ElideRight
                                        }

                                        Text {
                                            visible: chainRow.row.category !== undefined
                                                     && String(chainRow.row.category) !== ""
                                            text: String(chainRow.row.category).toUpperCase()
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                            font.letterSpacing: 0.5
                                        }
                                    }
                                }
                            }

                            // The insertion line while a grip is held.
                            Rectangle {
                                visible: dialog.dragFrom >= 0
                                x: 0
                                y: dialog.dropLineY()
                                width: chainRows.width
                                height: Theme.space1
                                radius: Theme.space1
                                color: Theme.accent
                            }
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredHeight: Theme.dividerWidth
                        color: Theme.lineSoft
                    }

                    FerrousButton {
                        Layout.fillWidth: true
                        text: qsTr("Add filter")
                        compact: true
                        enabled: dialog.canAdd
                        onClicked: dialog.openPicker()
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: dialog.rows.length > 0
                        text: qsTr("Order is draw order. Drag the grip to reorder · Alt+↑↓")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }

                // -------------------------------------- the selected filter
                ScrollView {
                    id: paramsScroll
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    clip: true
                    ScrollBar.vertical.policy: ScrollBar.AsNeeded
                    ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

                    ColumnLayout {
                        id: paramsColumn
                        width: paramsScroll.availableWidth
                        spacing: Theme.space3

                        // ---- empty: a source with no filters is not an error.
                        ColumnLayout {
                            Layout.fillWidth: true
                            visible: dialog.rows.length === 0
                            spacing: Theme.space3

                            Text {
                                Layout.fillWidth: true
                                text: qsTr("No filters")
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTitle
                                font.weight: Font.DemiBold
                            }

                            Text {
                                Layout.fillWidth: true
                                text: qsTr("Filters change this source's picture. Nothing is applied yet.")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WordWrap
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                            }

                            FerrousButton {
                                text: qsTr("Add filter")
                                compact: true
                                accent: true
                                enabled: dialog.canAdd
                                onClicked: dialog.openPicker()
                            }

                            Text {
                                Layout.fillWidth: true
                                text: qsTr("Filters run top to bottom. Chroma Key after Color Correction "
                                           + "keys the corrected picture, not the raw one.")
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                            }
                        }

                        // ---- nothing selected but a chain exists
                        Text {
                            Layout.fillWidth: true
                            visible: dialog.rows.length > 0 && dialog.selectedRow === null
                            text: qsTr("Select a filter in the chain to edit it.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            wrapMode: Text.WordWrap
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                        }

                        // ---- the selected filter's block
                        ColumnLayout {
                            Layout.fillWidth: true
                            visible: dialog.selectedRow !== null
                            spacing: Theme.space3

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Theme.space2

                                Text {
                                    Layout.fillWidth: true
                                    text: dialog.selectedRow !== null ? dialog.selectedRow.label : ""
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTitle
                                    font.weight: Font.DemiBold
                                    elide: Text.ElideRight
                                }

                                Chip {
                                    label: dialog.selectedRow !== null
                                           && dialog.selectedRow.enabled === true
                                           ? qsTr("enabled") : qsTr("bypassed")
                                }

                                FerrousButton {
                                    text: qsTr("Reset")
                                    compact: true
                                    enabled: dialog.selectedRow !== null
                                    onClicked: dialog.resetRequested(dialog.selectedIndex)

                                    FerrousToolTip {
                                        text: qsTr("Reset every parameter of this filter")
                                        shown: parent.hovered
                                    }
                                }

                                FerrousButton {
                                    text: qsTr("Remove")
                                    compact: true
                                    enabled: dialog.selectedRow !== null
                                    onClicked: {
                                        const index = dialog.selectedIndex
                                        dialog.removeRequested(index)
                                        dialog.selectedIndex = Math.max(-1, index - 1)
                                    }

                                    FerrousToolTip {
                                        text: qsTr("Remove this filter from the chain")
                                        shown: parent.hovered
                                    }
                                }
                            }

                            // ---- A/B: the filter's real output, split.
                            Rectangle {
                                id: abFrame
                                Layout.fillWidth: true
                                implicitHeight: Math.round(width * 9 / 16)
                                radius: Theme.radiusSm
                                color: Theme.bg
                                border.width: Theme.borderWidth
                                border.color: Theme.lineSoft
                                clip: true

                                Image {
                                    id: beforeImage
                                    anchors.fill: parent
                                    source: dialog.previewBefore
                                    visible: source !== ""
                                    fillMode: Image.PreserveAspectCrop
                                    asynchronous: true
                                    cache: false
                                }

                                Item {
                                    id: afterClip
                                    anchors.top: parent.top
                                    anchors.bottom: parent.bottom
                                    anchors.right: parent.right
                                    width: Math.round(abFrame.width * 0.48)
                                    clip: true

                                    Image {
                                        id: afterImage
                                        x: -Math.round(abFrame.width * 0.52)
                                        y: 0
                                        width: abFrame.width
                                        height: abFrame.height
                                        source: dialog.previewAfter
                                        visible: source !== ""
                                        fillMode: Image.PreserveAspectCrop
                                        asynchronous: true
                                        cache: false
                                    }
                                }

                                Rectangle {
                                    x: Math.round(abFrame.width * 0.52)
                                    y: 0
                                    width: Theme.dividerWidth
                                    height: abFrame.height
                                    color: Theme.accent
                                    visible: beforeImage.visible && afterImage.visible
                                }

                                Text {
                                    anchors.left: parent.left
                                    anchors.bottom: parent.bottom
                                    anchors.margins: Theme.space2
                                    visible: beforeImage.visible
                                    text: qsTr("A · ORIGINAL")
                                    color: Theme.text
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 0.4
                                }

                                Text {
                                    anchors.right: parent.right
                                    anchors.bottom: parent.bottom
                                    anchors.margins: Theme.space2
                                    visible: afterImage.visible
                                    text: qsTr("B · FILTERED")
                                    color: Theme.text
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 0.4
                                }

                                // Honesty: no frame, no picture.
                                Text {
                                    anchors.centerIn: parent
                                    width: parent.width - 2 * Theme.space4
                                    visible: !beforeImage.visible && !afterImage.visible
                                    text: qsTr("No preview frame for this chain yet.")
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    horizontalAlignment: Text.AlignHCenter
                                    wrapMode: Text.WordWrap
                                    lineHeight: Theme.leadingMeta
                                    lineHeightMode: Text.FixedHeight
                                }
                            }

                            // ---- parameters, generated from the schema
                            // The wrapper exists because the delegate needs an
                            // explicit model carrier (pragma ComponentBehavior:
                            // Bound): FilterParamRow takes `param`, not modelData.
                            Repeater {
                                model: dialog.selectedRow !== null ? dialog.selectedRow.params : []

                                Item {
                                    id: paramHost

                                    required property var modelData

                                    Layout.fillWidth: true
                                    Layout.preferredHeight: visible ? paramRow.implicitHeight : 0
                                    visible: paramHost.modelData.advanced !== true
                                             || (dialog.selectedRow !== null
                                                 && dialog.selectedRow.advancedOpen === true)

                                    FilterParamRow {
                                        id: paramRow
                                        width: parent.width
                                        filterIndex: dialog.selectedIndex
                                        param: paramHost.modelData
                                        onEdited: function (paramId, value) {
                                            dialog.paramEdited(dialog.selectedIndex, paramId, value)
                                        }
                                    }
                                }
                            }

                            FerrousButton {
                                Layout.fillWidth: true
                                visible: dialog.selectedRow !== null
                                         && dialog.selectedRow.hasAdvanced === true
                                text: dialog.selectedRow !== null && dialog.selectedRow.advancedOpen === true
                                      ? qsTr("Fewer settings") : qsTr("More settings")
                                compact: true
                                onClicked: dialog.advancedRequested(
                                               dialog.selectedIndex,
                                               !(dialog.selectedRow !== null
                                                 && dialog.selectedRow.advancedOpen === true))
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: dialog.selectedRow !== null
                                         && dialog.selectedRow.error !== undefined
                                         && String(dialog.selectedRow.error) !== ""
                                text: dialog.selectedRow !== null
                                      && dialog.selectedRow.error !== undefined
                                      ? String(dialog.selectedRow.error) : ""
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                Layout.fillWidth: true
                                visible: dialog.selectedRow !== null
                                         && (dialog.selectedRow.error === undefined
                                             || String(dialog.selectedRow.error) === "")
                                         && dialog.selectedRow.incomplete === true
                                text: qsTr("incomplete: choose the missing value before Apply")
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                            }
                        }
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            // ------------------------------------------------------- footer
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: dialog.footerHeight

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space5
                    anchors.rightMargin: Theme.space3
                    spacing: Theme.space3

                    Text {
                        text: dialog.costText()
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }

                    Text {
                        Layout.fillWidth: true
                        text: dialog.statusText !== ""
                              ? dialog.statusText
                              : (dialog.dirty ? qsTr("Unsaved changes · Apply commits the chain")
                                              : qsTr("No changes"))
                        color: dialog.statusWarn ? Theme.warn : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                        horizontalAlignment: Text.AlignRight
                    }

                    FerrousButton {
                        text: qsTr("Close")
                        compact: true
                        onClicked: dialog.dismiss()

                        FerrousToolTip {
                            text: qsTr("Discard the staged chain · Esc")
                            shown: parent.hovered
                        }
                    }

                    FerrousButton {
                        text: qsTr("Apply")
                        compact: true
                        accent: true
                        enabled: dialog.canApply
                        onClicked: dialog.apply()

                        FerrousToolTip {
                            text: !dialog.valid
                                          ? qsTr("Fix the chain's validation errors first")
                                          : (dialog.dirty ? qsTr("Commit the staged chain · Return")
                                                          : qsTr("Nothing staged to apply"))
                            shown: parent.hovered
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------- add picker
    // The picker lives inside the dialog (docs/mockups/ui-editing-docks.html,
    // "Add filter"): search, category sections, USED tag, ↑↓ and Return.
    function kindTotal() {
        let total = 0
        for (let g = 0; g < dialog.kindGroups.length; ++g) {
            const kinds = dialog.kindGroups[g].kinds
            if (kinds !== undefined)
                total += kinds.length
        }
        return total
    }

    function pickerModel(query) {
        const out = []
        const q = String(query).trim().toLowerCase()
        for (let g = 0; g < dialog.kindGroups.length; ++g) {
            const group = dialog.kindGroups[g]
            const category = group.category !== undefined ? String(group.category) : ""
            const kinds = group.kinds !== undefined ? group.kinds : []
            for (let k = 0; k < kinds.length; ++k) {
                const kind = kinds[k]
                const label = kind.label !== undefined ? String(kind.label) : String(kind.id)
                if (q !== "" && (label + " " + category).toLowerCase().indexOf(q) < 0)
                    continue
                out.push({
                             id: String(kind.id),
                             label: label,
                             category: category,
                             help: kind.help !== undefined ? String(kind.help) : ""
                         })
            }
        }
        return out
    }

    function openPicker() {
        if (!dialog.canAdd)
            return
        dialog.pickerRows = dialog.pickerModel("")
        pickerSearch.text = ""
        picker.open()
    }

    function refreshPicker() {
        dialog.pickerRows = dialog.pickerModel(pickerSearch.text)
        if (dialog.pickerRows.length > 0)
            kindList.currentIndex = 0
    }

    function movePicker(step) {
        if (dialog.pickerRows.length === 0)
            return
        const next = Math.max(0, Math.min(dialog.pickerRows.length - 1,
                                          kindList.currentIndex + step))
        kindList.currentIndex = next
        kindList.positionViewAtIndex(next, ListView.Contain)
    }

    function chooseKind() {
        if (kindList.currentIndex < 0 || kindList.currentIndex >= dialog.pickerRows.length)
            return
        const kindId = dialog.pickerRows[kindList.currentIndex].id
        picker.close()
        dialog.addRequested(kindId)
    }

    Popup {
        id: picker

        parent: addButton
        x: addButton.width - width
        y: addButton.height + Theme.space2
        width: 280
        padding: Theme.space3
        modal: false
        focus: true
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        onOpened: Qt.callLater(function () {
            kindList.currentIndex = dialog.pickerRows.length > 0 ? 0 : -1
            pickerSearch.forceActiveFocus()
        })

        onClosed: addButton.forceActiveFocus()

        background: Rectangle {
            color: Theme.popupFill
            radius: Theme.radiusSm
            border.width: Theme.borderWidth
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: Theme.space2

            Text {
                text: qsTr("Add filter")
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTitle
                font.weight: Font.DemiBold
            }

            FerrousField {
                id: pickerSearch
                Layout.fillWidth: true
                compact: true
                placeholderText: qsTr("Search %1 filters").arg(dialog.kindTotal())
                onTextEdited: dialog.refreshPicker()
                onAccepted: dialog.chooseKind()

                // Up/Down are not handled by a single-line field, so the
                // picker's own key model lives here.
                Keys.onDownPressed: dialog.movePicker(1)
                Keys.onUpPressed: dialog.movePicker(-1)
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.dividerWidth
                color: Theme.lineSoft
            }

            ListView {
                id: kindList

                Layout.fillWidth: true
                Layout.preferredHeight: 220
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                model: dialog.pickerRows
                currentIndex: -1
                section.property: "category"
                section.criteria: ViewSection.FullString
                section.delegate: Text {
                    required property string section

                    text: section.toUpperCase()
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 0.5
                    height: 20
                    verticalAlignment: Text.AlignVCenter
                    elide: Text.ElideRight
                    width: kindList.width
                }

                delegate: Rectangle {
                    id: kindRow

                    required property var modelData
                    required property int index

                    width: kindList.width
                    height: Theme.controlSm
                    radius: Theme.radiusSm
                    color: kindRow.index === kindList.currentIndex ? Theme.accentSoft
                                                                   : (kindHover.hovered ? Theme.hover
                                                                                        : "transparent")

                    HoverHandler { id: kindHover }

                    TapHandler {
                        onTapped: {
                            kindList.currentIndex = kindRow.index
                            dialog.chooseKind()
                        }
                    }

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: Theme.space2
                        anchors.rightMargin: Theme.space2
                        spacing: Theme.space2

                        Text {
                            Layout.fillWidth: true
                            text: kindRow.modelData.label
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            elide: Text.ElideRight
                        }

                        Text {
                            visible: dialog.isUsed(kindRow.modelData.id)
                            text: qsTr("USED")
                            color: Theme.accent
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }

                        Text {
                            visible: !dialog.isUsed(kindRow.modelData.id)
                                     && kindRow.modelData.category !== ""
                            text: kindRow.modelData.category.toUpperCase()
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.letterSpacing: 0.5
                        }
                    }
                }
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("↑↓ move · ↵ add · shown %1 of %2")
                      .arg(dialog.pickerRows.length).arg(dialog.kindTotal())
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }
    }
}
