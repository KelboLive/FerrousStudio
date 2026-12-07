import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// Filters tab of the Properties group (`filters` panel id), rebuilt to the
// editing-docks mockup (docs/mockups/ui-editing-docks.html §1):
//
//   * 27 px chain rows — grip, 24 × 20 power key, name, kind, chevron — with a
//     2 px accent edge and a 14 % wash on the selected row;
//   * one expanded block under the selected row (never a second panel): the
//     enable/bypass chip, Reset/Remove, the A/B split of the filter's real
//     output and the schema-driven parameter grid;
//   * the parameter row is `62 px name / rail / 52 px value`
//     (FilterParamRow.qml), and the rail commits once per gesture.
//
// The design is FiltersDialog's, not a second one: the same power key, the
// same chain-row metrics, the same A/B block, the same FilterParamRow and the
// same staged-diff language (`filtersBridge` holds the chain; Apply writes both
// chains in one `ferrous_source_update_json`). The dialog remains the modal
// surface for Properties → Filters; this dock is the always-available one.
//
// The preset/import/export controls sit below the chain, one row high, so they
// stay reachable without competing with the chain for width.
//
// Everything is generated: the Add-filter menu and each parameter editor come
// from `filtersBridge.kindGroups` / `filtersBridge.rows`, built from
// `ferrous.filters.schema/1`. Planned (not implemented) filters are never in
// the menu.
Rectangle {
    id: root

    property real selectedSourceId: -1
    property string presetStatus: ""

    // The expanded row. -1 = nothing expanded; only one at a time, exactly as
    // the mockup's "expand" decision states.
    property int selectedIndex: -1

    // Presets are one disclosure below the chain: collapsed by default so the
    // chain owns the height.
    property bool presetsOpen: false

    // The grip's drag state (the only reorder affordance).
    property int dragFrom: -1
    property real dragDy: 0
    readonly property int rowPitch: 27 + Theme.space2

    // Dock chrome: the KDDW title bar is this dock's single 30 px header
    // (mockup `.dockh`); Float/Close are its own keys. The rail's filter-kind
    // fact ("Audio filters") is dropped and the dock registers no header
    // actions, so there is no second row. `dockActive` stays the current-tab
    // marker.
    property bool dockActive: false
    signal dockCommand(string command)

    // FILTERS-AB: the comparison is a *request* to the engine, not a filter
    // edit. It is live while the toggle is on and this dock is on screen, and
    // withdrawn on toggle-off, dock close or item change (§4.5). The bridge
    // gates its 4 Hz status poll on the same visibility, so a closed dock has
    // no timer and the engine composes nothing for it.
    //
    // `compareOn` is the user's intent (the toggle); `filtersBridge.
    // filterPreviewRequested` is what the engine accepted. They differ only
    // while a request is refused, which the status line explains.
    property bool compareOn: false

    // The side the comparison asks for: 1 = the staged (filtered) picture B, 0 = the original A.
    // §4.1 wants one control, so the side flips on the same pill (secondary click) instead of a
    // second button; the caption names whichever side is on the screen.
    property int compareSide: 1

    function setCompare(on) {
        // Nothing to compare without a source: keep the toggle off instead of requesting an item
        // the bridge cannot name.
        if (on && filtersBridge.sourceId <= 0)
            on = false
        root.compareOn = on
        if (on)
            filtersBridge.setFilterPreview(Number(filtersBridge.sourceId), root.compareSide,
                                           filtersBridge.filterPreviewEditSerial)
        else
            filtersBridge.clearFilterPreview()
    }

    function flipCompareSide() {
        root.compareSide = root.compareSide === 1 ? 0 : 1
        // A side change applies at once (§10.4), so a live comparison re-sends the same edit serial
        // with the other side; the caption follows the bridge's own side.
        if (filtersBridge.filterPreviewRequested)
            filtersBridge.setFilterPreview(Number(filtersBridge.sourceId), root.compareSide,
                                           filtersBridge.filterPreviewEditSerial)
    }

    function syncSelection() {
        const id = Number(root.selectedSourceId)
        filtersBridge.setSourceId(id > 0 ? id : 0)
    }

    // FILTERS-AB §10.7: Main.qml is the single writer of the demand flag
    // (`filtersBridge.setPreviewPaneVisible`); this panel no longer reports its own visibility,
    // it only supplies the toggle. When the pane comes back on screen (restored from minimise,
    // studio mode's pane closed, the dock re-shown) Main asks for a re-arm, because its `false`
    // withdrew the request and the bridge does not re-send a withdrawn one by itself.
    function rearmCompare() {
        if (root.compareOn && filtersBridge.sourceId > 0)
            root.setCompare(true)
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

    // ------------------------------------------------------------- selection
    function select(index) {
        root.selectedIndex = (index === root.selectedIndex) ? -1 : index
    }

    function collapse() {
        root.selectedIndex = -1
    }

    function kindText(row) {
        const category = row.category !== undefined ? String(row.category) : ""
        return category.toUpperCase()
    }

    // The mockup's cost line, with the engine's own honesty rule: an
    // unmeasured cost is printed as unmeasured, never as 0.
    function costText() {
        const count = filtersBridge.filterCount
        const filters = count === 1 ? qsTr("1 filter") : qsTr("%1 filters").arg(count)
        return filters + qsTr(" \u00b7 frame cost not measured")
    }

    // ---------------------------------------------------------------- drag
    function beginDrag(index) {
        root.dragFrom = index
        root.dragDy = 0
    }

    function updateDrag(dy) {
        if (root.dragFrom >= 0)
            root.dragDy = dy
    }

    function finishDrag(index) {
        if (root.dragFrom < 0)
            return
        const steps = Math.round(root.dragDy / root.rowPitch)
        const to = Math.max(0, Math.min(filtersBridge.filterCount - 1, index + steps))
        root.dragFrom = -1
        root.dragDy = 0
        if (to !== index)
            filtersBridge.move(index, to)
    }

    function cancelDrag() {
        root.dragFrom = -1
        root.dragDy = 0
    }

    onSelectedSourceIdChanged: {
        root.selectedIndex = -1
        // A different item is a different picture: the toggle goes off, which withdraws the
        // request (the bridge withdraws it in setSourceId too), and the side returns to B (§4.5).
        root.compareOn = false
        root.compareSide = 1
        root.setCompare(false)
        syncSelection()
    }
    Component.onCompleted: syncSelection()

    // Dock close: the request is withdrawn by the demand flag Main.qml owns (§10.7: the single
    // writer of `setPreviewPaneVisible`; this panel's visibility is one of its inputs), but the
    // toggle survives, so reopening returns to the same comparison - Main re-arms it through
    // `rearmCompare()`. The side resets to B (§4.5: the pane shows the effect being edited by
    // default).
    onVisibleChanged: {
        if (!visible)
            root.compareSide = 1
    }

    // Collapsing the block hides the only comparison control, so the request goes with it (§4.5:
    // "row collapsed" is not on screen).
    onSelectedIndexChanged: {
        if (root.selectedIndex < 0 && root.compareOn) {
            root.compareOn = false
            root.setCompare(false)
        }
    }

    Connections {
        target: filtersBridge
        function onChainChanged() {
            // A removed/loaded chain can leave the expanded index past the end.
            if (root.selectedIndex >= filtersBridge.filterCount)
                root.selectedIndex = filtersBridge.filterCount > 0
                                     ? filtersBridge.filterCount - 1 : -1
        }
        function onMediaChanged() {
            root.selectedIndex = -1
            // Audio filters have no picture: the comparison is a video-only request.
            if (filtersBridge.media === "audio") {
                root.compareOn = false
                root.setCompare(false)
            }
        }
    }

    // Flat dock cell: the mockup's 1 px grid hairline is the only edge.
    color: Theme.panelFill
    radius: 0
    border.width: 0

    component Rule: Rectangle {
        Layout.fillWidth: true
        implicitHeight: Theme.dividerWidth
        color: Theme.lineSoft
    }

    // The enable key: 24 × 20, a power glyph, lit accent = on, faint = off.
    // Never a switch (docs/mockups/ui-editing-docks.html, "enable is a key").
    // Mirrors FiltersDialog's PowerKey so the dock and the modal cannot drift.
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
            radius: Theme.radius6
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

    // FILTERS-AB's single comparison control (§4.1/§4.2): one checkable stop in the expanded
    // block's header, the enable key's shape so the block keeps one control row. Checked = the
    // comparison is on. It is the only A/B control — no second button, no divider drag — and the
    // picture's side is named by the caption under the frame.
    //
    // Primary (click, Space, Return) turns the comparison on/off; secondary click flips the side
    // (A ⇄ B) on the *same* stop, so the pane still has exactly one Tab stop and one accessible
    // name. While comparing, the pill's label is the side on screen (A or B); off it reads "A/B".
    component CompareKey: Item {
        id: compare

        // The user's intent; the engine's acceptance is `filterPreviewRequested` on the bridge.
        // A programmatic write (the harness) or a click/keypress flips it; `toggled` carries the
        // intent to the root, which talks to the bridge.
        property bool checked: false
        // The side the comparison asks for (1 = filtered/B, 0 = original/A): the pill shows it.
        property int side: 1

        signal toggled()
        signal flipped()

        implicitWidth: Math.max(30, compareLabel.implicitWidth + Theme.space3)
        implicitHeight: 20
        activeFocusOnTab: true
        Accessible.role: Accessible.CheckBox
        Accessible.name: qsTr("Compare the original and the filtered picture")
        Accessible.checked: compare.checked
        Accessible.description: (compare.checked
                                 ? (compare.side === 0 ? qsTr("Showing the original (A).")
                                                       : qsTr("Showing the filtered picture (B)."))
                                 : qsTr("The comparison is off."))
                                + qsTr(" Right-click or Shift+Space flips between A and B.")

        // Space/Return turn the comparison on/off; Shift+Space flips the side, so the whole control
        // is keyboard-reachable on the one stop (the flip is also the pill's secondary click).
        Keys.onSpacePressed: function (event) {
            if (event.modifiers & Qt.ShiftModifier)
                compare.flipped()
            else
                compare.toggled()
        }
        Keys.onReturnPressed: compare.toggled()
        Keys.onEnterPressed: compare.toggled()

        Rectangle {
            anchors.fill: parent
            radius: Theme.radius6
            color: compare.checked ? Theme.accentSoft
                                   : (compareHover.hovered ? Theme.hover : Theme.panel)
            border.width: compare.activeFocus ? Theme.focusWidth : Theme.borderWidth
            border.color: compare.checked ? Theme.accentDim
                                          : (compare.activeFocus ? Theme.accent : Theme.border)

            Text {
                id: compareLabel
                anchors.centerIn: parent
                text: compare.checked ? (compare.side === 0 ? qsTr("A") : qsTr("B"))
                                      : qsTr("A/B")
                color: compare.checked ? Theme.accent : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 0.5
            }

            HoverHandler {
                id: compareHover
                cursorShape: Qt.PointingHandCursor
            }

            TapHandler {
                acceptedButtons: Qt.LeftButton
                onTapped: {
                    compare.forceActiveFocus()
                    compare.toggled()
                }
            }

            // A ⇄ B on the same stop (no second control, no second Tab stop). Only meaningful while
            // comparing; off, the flip still chooses the side the next activation asks for.
            TapHandler {
                acceptedButtons: Qt.RightButton
                onTapped: {
                    compare.forceActiveFocus()
                    compare.flipped()
                }
            }

            FerrousToolTip {
                text: compare.checked
                      ? qsTr("Showing %1 · right-click or Shift+Space flips the side")
                            .arg(compare.side === 0 ? qsTr("the original (A)")
                                                    : qsTr("the filtered picture (B)"))
                      : qsTr("Compare the original and the filtered picture · right-click or "
                             + "Shift+Space flips the side")
                shown: compareHover.hovered
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // ------------------------------------------------------- source bar
        // One row: media, name, count, add. The old id line and the separate
        // count row are folded in (the mockup's dock body starts at the chain).
        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            spacing: Theme.space2
            visible: filtersBridge.available && filtersBridge.hasSource

            FerrousSegmented {
                model: [
                    { label: qsTr("Video"), width: 56 },
                    { label: qsTr("Audio"), width: 56 }
                ]
                currentIndex: filtersBridge.media === "audio" ? 1 : 0
                onActivated: function (index) {
                    filtersBridge.setMedia(index === 1 ? "audio" : "video")
                }
            }

            Text {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                text: filtersBridge.sourceName
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }

            Text {
                text: filtersBridge.filterCount + " / " + filtersBridge.maxChain
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }

            FerrousButton {
                id: addButton
                text: qsTr("+ Filter")
                compact: true
                accent: true
                enabled: filtersBridge.filterCount < filtersBridge.maxChain
                Accessible.name: qsTr("Add a filter")
                Accessible.description: filtersBridge.filterCount < filtersBridge.maxChain
                                        ? qsTr("%1 of %2 filters used. Opens the filter menu.")
                                          .arg(filtersBridge.filterCount)
                                          .arg(filtersBridge.maxChain)
                                        : qsTr("Unavailable: the chain is full at %1 filters.")
                                          .arg(filtersBridge.maxChain)
                onClicked: addMenu.open()

                FerrousToolTip {
                    text: filtersBridge.filterCount < filtersBridge.maxChain
                                  ? qsTr("Add a filter \u00b7 %1 of %2 used")
                                    .arg(filtersBridge.filterCount).arg(filtersBridge.maxChain)
                                  : qsTr("The chain is full (%1)").arg(filtersBridge.maxChain)
                    shown: parent.hovered
                }
            }

            FerrousMenu {
                id: addMenu
                parent: addButton
                y: addButton.height + Theme.space2
                width: 230

                Repeater {
                    model: root.addMenuModel()

                    FerrousMenuItem {
                        id: addMenuItem
                        required property var modelData

                        text: modelData.header ? modelData.label.toUpperCase()
                                               : modelData.label
                        enabled: !modelData.header
                        section: modelData.header
                        onTriggered: {
                            if (!modelData.header)
                                root.addFilter(modelData.id)
                        }

                        FerrousToolTip {
                            text: modelData.help !== undefined ? modelData.help : ""
                            shown: parent.hovered && !modelData.header
                                             && modelData.help !== undefined
                                             && modelData.help !== ""
                            hoverDelay: 500
                        }
                    }
                }

                FerrousMenuRule { visible: filtersBridge.planned.length > 0 }

                FerrousMenuItem {
                    visible: filtersBridge.planned.length > 0
                    enabled: false
                    text: filtersBridge.planned.length + " planned filter(s) hidden"
                }
            }
        }

        // One hairline under the source bar: the chain starts below it, as the
        // mockup's dock header rule does.
        Rule {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            visible: filtersBridge.available && filtersBridge.hasSource
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space2
            spacing: Theme.space2
            visible: !filtersBridge.available

            Rectangle {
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

                FerrousToolTip {
                    text: filtersBridge.detail
                    shown: ffiHover.hovered
                }
                HoverHandler { id: ffiHover }
            }
        }

        Text {
            Layout.fillWidth: true
            Layout.margins: Theme.space4
            visible: !filtersBridge.available
            text: qsTr("The filter service is not available.\n") + filtersBridge.detail
            color: Theme.warn
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            lineHeight: Theme.leadingBody
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }

        Text {
            Layout.fillWidth: true
            Layout.margins: Theme.space4
            visible: filtersBridge.available && !filtersBridge.hasSource
            text: qsTr("Select a source in the Sources dock to edit its video and audio "
                       + "filter chain. The chain belongs to the selected scene item.")
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            wrapMode: Text.WordWrap
            lineHeight: Theme.leadingTable
            lineHeightMode: Text.FixedHeight
        }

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
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            visible: filtersBridge.available && filtersBridge.hasSource
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
            ScrollBar.vertical.policy: ScrollBar.AsNeeded

            ColumnLayout {
                width: chainScroll.availableWidth
                spacing: Theme.space2

                // ---------------------------------------------- empty chain
                // The mockup's dashed empty block: what a filter does, then the
                // two ways forward. A source with no filters is not an error.
                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: emptyColumn.implicitHeight + Theme.space4 * 2
                    visible: filtersBridge.filterCount === 0
                    radius: Theme.radiusSm
                    color: "transparent"
                    border.width: 1
                    border.color: Theme.border

                    ColumnLayout {
                        id: emptyColumn
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.margins: Theme.space4
                        spacing: Theme.space2

                        Text {
                            Layout.fillWidth: true
                            horizontalAlignment: Text.AlignHCenter
                            text: qsTr("No filters")
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            font.weight: Font.DemiBold
                        }

                        Text {
                            Layout.fillWidth: true
                            horizontalAlignment: Text.AlignHCenter
                            text: qsTr("Filters change this source's picture. Nothing is applied yet.")
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            wrapMode: Text.WordWrap
                            lineHeight: Theme.leadingMeta
                            lineHeightMode: Text.FixedHeight
                        }

                        RowLayout {
                            Layout.alignment: Qt.AlignHCenter
                            spacing: Theme.space2

                            FerrousButton {
                                text: qsTr("Add filter")
                                compact: true
                                accent: true
                                enabled: filtersBridge.filterCount < filtersBridge.maxChain
                                Accessible.description: enabled
                                                        ? qsTr("Opens the filter menu.")
                                                        : qsTr("Unavailable: the chain is full at %1 "
                                                               + "filters.").arg(filtersBridge.maxChain)
                                onClicked: addMenu.open()
                            }

                            FerrousButton {
                                text: qsTr("Presets")
                                compact: true
                                Accessible.description: qsTr("Opens the filter preset picker.")
                                onClicked: {
                                    root.presetsOpen = true
                                    presetCombo.forceActiveFocus()
                                }
                            }
                        }
                    }
                }

                // ---------------------------------------------- chain rows
                Repeater {
                    model: filtersBridge.rows

                    Item {
                        id: rowHost

                        required property var modelData
                        required property int index

                        readonly property var row: rowHost.modelData
                        readonly property bool current: root.selectedIndex === rowHost.index
                        readonly property bool dragged: root.dragFrom === rowHost.index
                        // 27 px row + one expanded block (or a 4 px gap).
                        readonly property real rowTop: rowHost.dragged ? root.dragDy : 0

                        Layout.fillWidth: true
                        implicitHeight: rowRect.height
                                        + (rowHost.current ? block.height + Theme.space2 : 0)
                        z: rowHost.dragged ? 2 : 0
                        opacity: rowHost.dragged ? 0.92 : 1

                        // ------------------------------------------ the row
                        Rectangle {
                            id: rowRect

                            y: rowHost.rowTop
                            width: parent.width
                            height: 27
                            radius: Theme.radius6
                            color: rowHost.current
                                   ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.14)
                                   : (rowHover.hovered ? Theme.hover : "transparent")
                            border.width: (rowHost.row.error !== "" || rowHost.row.valid === false)
                                          ? Theme.borderWidth : 0
                            border.color: Theme.warn

                            HoverHandler { id: rowHover }

                            // 2 px accent bar on the selected row.
                            Rectangle {
                                visible: rowHost.current
                                x: 0
                                y: Theme.space1
                                width: Theme.focusWidth
                                height: rowRect.height - 2 * Theme.space1
                                radius: Theme.space1
                                color: Theme.accent
                            }

                            // Selection is the whole row except the grip and the key.
                            MouseArea {
                                anchors.fill: parent
                                acceptedButtons: Qt.LeftButton
                                onClicked: root.select(rowHost.index)
                            }

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: Theme.space2
                                anchors.rightMargin: Theme.space3
                                spacing: Theme.space2

                                // The grip is the only reorder affordance.
                                Item {
                                    id: grip
                                    Layout.preferredWidth: 12
                                    Layout.fillHeight: true
                                    activeFocusOnTab: true
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("Reorder %1").arg(rowHost.row.label)
                                    Accessible.description: qsTr("Alt+Up or Alt+Down moves the filter in "
                                                                 + "the chain; Space opens its settings.")

                                    // The grip used to signal focus with ink alone. A 2 px
                                    // ring (the kit's focus treatment) draws around it
                                    // without moving the row.
                                    Rectangle {
                                        anchors.fill: parent
                                        anchors.margins: 1
                                        radius: Theme.radiusXs
                                        color: "transparent"
                                        border.width: Theme.focusWidth
                                        border.color: Theme.focusRing
                                        visible: grip.activeFocus
                                    }

                                    Keys.onUpPressed: function (event) {
                                        if (event.modifiers & Qt.AltModifier) {
                                            filtersBridge.move(rowHost.index, rowHost.index - 1)
                                            event.accepted = true
                                        }
                                    }
                                    Keys.onDownPressed: function (event) {
                                        if (event.modifiers & Qt.AltModifier) {
                                            filtersBridge.move(rowHost.index, rowHost.index + 1)
                                            event.accepted = true
                                        }
                                    }
                                    // The grip is the row's one Tab stop, so it also
                                    // opens the row: Space/Return toggles the block.
                                    Keys.onSpacePressed: root.select(rowHost.index)
                                    Keys.onReturnPressed: root.select(rowHost.index)

                                    Text {
                                        anchors.centerIn: parent
                                        text: "\u22EE\u22EE"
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
                                            gripDrag.pressY = mouse.y
                                            root.beginDrag(rowHost.index)
                                        }
                                        onPositionChanged: function (mouse) {
                                            if (!pressed)
                                                return
                                            root.updateDrag(mouse.y - gripDrag.pressY)
                                        }
                                        onReleased: root.finishDrag(rowHost.index)
                                        onCanceled: root.cancelDrag()
                                    }
                                }

                                PowerKey {
                                    Layout.alignment: Qt.AlignVCenter
                                    keyOn: rowHost.row.enabled === true
                                    filterLabel: rowHost.row.label
                                    onToggled: filtersBridge.setEnabled(rowHost.index,
                                                                        !rowHost.row.enabled)
                                }

                                Text {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    text: rowHost.row.label
                                    color: rowHost.row.enabled === true ? Theme.text
                                                                        : Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.minimumWidth: 0
                                    visible: text !== ""
                                    text: root.kindText(rowHost.row)
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    font.letterSpacing: 0.5
                                    elide: Text.ElideRight
                                }

                                Text {
                                    Layout.preferredWidth: 10
                                    horizontalAlignment: Text.AlignRight
                                    text: rowHost.current ? "\u25BE" : "\u25B8"
                                    color: rowHost.current ? Theme.muted : Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }
                            }
                        }

                        // ------------------------------- the expanded block
                        // Under the row, never in a second panel; a 1 px rule
                        // from the row into the block reads as one card.
                        Item {
                            id: block

                            y: rowRect.height + Theme.space2
                            width: parent.width
                            height: rowHost.current ? blockColumn.implicitHeight + Theme.space4 * 2 : 0
                            visible: rowHost.current
                            clip: true

                            Rectangle {
                                anchors.fill: parent
                                radius: Theme.radiusSm
                                color: Theme.panel
                                border.width: Theme.borderWidth
                                border.color: Theme.lineSoft
                            }

                            ColumnLayout {
                                id: blockColumn

                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.topMargin: Theme.space4
                                anchors.leftMargin: Theme.space3
                                anchors.rightMargin: Theme.space3
                                spacing: Theme.space3

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: Theme.space2

                                    Text {
                                        Layout.fillWidth: true
                                        Layout.minimumWidth: 0
                                        text: rowHost.row.label
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontTable
                                        font.weight: Font.DemiBold
                                        elide: Text.ElideRight
                                    }

                                    Rectangle {
                                        implicitWidth: stateText.implicitWidth + Theme.space3
                                        implicitHeight: 18
                                        radius: Theme.pill(height)
                                        color: Theme.surface
                                        border.width: Theme.borderWidth
                                        border.color: Theme.lineSoft

                                        Text {
                                            id: stateText
                                            anchors.centerIn: parent
                                            text: rowHost.row.enabled === true
                                                  ? qsTr("enabled") : qsTr("bypassed")
                                            color: rowHost.row.enabled === true
                                                   ? Theme.muted : Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    CompareKey {
                                        objectName: "filterCompareKey"
                                        checked: root.compareOn
                                        side: root.compareSide
                                        onToggled: root.setCompare(!root.compareOn)
                                        onFlipped: root.flipCompareSide()
                                    }

                                    FerrousButton {
                                        text: qsTr("Reset")
                                        compact: true
                                        onClicked: {
                                            const params = rowHost.row.params
                                            for (let i = 0; i < params.length; ++i) {
                                                if (params[i].set === true
                                                        && params[i].default !== undefined)
                                                    filtersBridge.setParam(rowHost.index,
                                                                           String(params[i].id),
                                                                           params[i].default)
                                            }
                                        }

                                        FerrousToolTip {
                                            text: qsTr("Reset every parameter of this filter")
                                            shown: parent.hovered
                                        }
                                    }

                                    FerrousButton {
                                        iconName: "close"
                                        iconOnly: true
                                        compact: true
                                        implicitWidth: Theme.controlSm
                                        implicitHeight: Theme.controlSm
                                        Accessible.name: qsTr("Remove filter")
                                        onClicked: {
                                            const index = rowHost.index
                                            root.selectedIndex = -1
                                            filtersBridge.remove(index)
                                        }

                                        FerrousToolTip {
                                            text: qsTr("Remove this filter from the chain")
                                            shown: parent.hovered
                                        }
                                    }
                                }

                                // ---- A/B: the compared picture (FILTERS-AB §5 step 6).
                                // The picture is the engine's `preview` ring, drawn by a C++
                                // QQuickItem created here (QML cannot declare a type that has no
                                // module registration): one lease per painted frame, letterboxed
                                // into this frame. The caption names the side; the status line is
                                // the bridge's (live / not composed yet / the engine's reason).
                                Rectangle {
                                    id: abFrame
                                    Layout.fillWidth: true
                                    implicitHeight: Math.round(width * 9 / 16)
                                    radius: Theme.radiusSm
                                    color: Theme.bg
                                    border.width: Theme.borderWidth
                                    border.color: Theme.lineSoft
                                    clip: true

                                    property Item previewItem: null

                                    Component.onCompleted: {
                                        if (engineBridge === null)
                                            return
                                        const created = engineBridge.createFilterPreviewItem(abFrame)
                                        if (!created)
                                            return
                                        abFrame.previewItem = created
                                        created.objectName = "filterAbPicture"
                                        // Live only while the comparison is on and the pane is on
                                        // screen (the dock/block visibility is the item's own
                                        // `visible`): off = no tick, no owner bit, no compose.
                                        created.visible = Qt.binding(function () {
                                            return root.compareOn
                                                   && filtersBridge.filterPreviewRequested
                                        })
                                        // The bridge's ring generation: a rebuild, resize or
                                        // device loss clears the old picture instead of stretching
                                        // it into the new generation.
                                        created.expectedGeneration = Qt.binding(function () {
                                            return filtersBridge.filterPreviewRingGeneration
                                        })
                                    }

                                    // One caption, never two: the side the engine composed.
                                    Text {
                                        anchors.left: parent.left
                                        anchors.top: parent.top
                                        anchors.margins: Theme.space2
                                        z: 1
                                        visible: filtersBridge.filterPreviewRequested
                                        text: filtersBridge.filterPreviewCaption
                                        color: Theme.text
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 0.4
                                        elide: Text.ElideRight
                                        width: parent.width - 2 * Theme.space2
                                    }

                                    Text {
                                        anchors.centerIn: parent
                                        z: 1
                                        width: parent.width - 2 * Theme.space4
                                        // A refused request says why (the bridge's last error);
                                        // otherwise the engine's own status line.
                                        text: filtersBridge.filterPreviewLastCode < 0
                                              ? filtersBridge.lastError
                                              : filtersBridge.filterPreviewStateText
                                        color: filtersBridge.filterPreviewStale
                                               || filtersBridge.filterPreviewLastCode < 0
                                               ? Theme.warn : Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontMeta
                                        horizontalAlignment: Text.AlignHCenter
                                        wrapMode: Text.WordWrap
                                        lineHeight: Theme.leadingMeta
                                        lineHeightMode: Text.FixedHeight
                                    }

                                    // The honesty note §6.6 asks for: the comparison is the item
                                    // alone on black, not the item in its scene.
                                    HoverHandler {
                                        id: frameHover
                                    }

                                    FerrousToolTip {
                                        text: qsTr("The compared item is drawn alone, scaled to "
                                                   + "fit the canvas from its top-left corner on "
                                                   + "black - not in its place in the scene.")
                                        shown: frameHover.hovered
                                    }
                                }

                                // ---- parameters, generated from the schema.
                                Repeater {
                                    model: rowHost.row.params

                                    FilterParamRow {
                                        required property var modelData

                                        Layout.fillWidth: true
                                        filterIndex: rowHost.index
                                        param: modelData
                                        visible: root.showParam(rowHost.row, modelData)
                                        onEdited: function (paramId, value) {
                                            filtersBridge.setParam(rowHost.index, paramId, value)
                                        }
                                    }
                                }

                                FerrousButton {
                                    Layout.fillWidth: true
                                    visible: rowHost.row.hasAdvanced === true
                                    text: rowHost.row.advancedOpen ? qsTr("Fewer settings")
                                                                   : qsTr("More settings")
                                    compact: true
                                    onClicked: filtersBridge.setAdvanced(rowHost.index,
                                                                         !rowHost.row.advancedOpen)
                                }

                                Text {
                                    Layout.fillWidth: true
                                    visible: String(rowHost.row.error) !== ""
                                    text: String(rowHost.row.error)
                                    color: Theme.warn
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    Layout.fillWidth: true
                                    visible: String(rowHost.row.error) === ""
                                             && rowHost.row.incomplete === true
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

                // The mockup's dashed add row, inside the chain where the next
                // filter would land.
                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 26
                    visible: filtersBridge.filterCount > 0
                             && filtersBridge.filterCount < filtersBridge.maxChain
                    radius: Theme.radius6
                    color: addRowHover.hovered
                           ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.06)
                           : "transparent"
                    border.width: 1
                    border.color: addRowHover.hovered ? Theme.accentDim : Theme.border

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("+  Add filter")
                        color: addRowHover.hovered ? Theme.text : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }

                    HoverHandler {
                        id: addRowHover
                        cursorShape: Qt.PointingHandCursor
                    }

                    TapHandler { onTapped: addMenu.open() }
                }
            }
        }

        // ------------------------------------------------------ chain footer
        // Cost line + validation + the staged write. Presets stay below this
        // rule so the commit keys are never displaced.
        ColumnLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.space4
            Layout.rightMargin: Theme.space3
            Layout.topMargin: Theme.space2
            Layout.bottomMargin: Theme.space3
            visible: filtersBridge.available && filtersBridge.hasSource
            spacing: Theme.space2

            Rule {}

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                Text {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: root.costText()
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }

                FerrousButton {
                    text: qsTr("Revert")
                    compact: true
                    enabled: filtersBridge.dirty
                    onClicked: {
                        root.selectedIndex = -1
                        filtersBridge.revert()
                    }

                    FerrousToolTip {
                        text: qsTr("Discard local edits and reload the scene item's chain")
                        shown: parent.hovered
                    }
                }

                FerrousButton {
                    text: qsTr("Apply")
                    compact: true
                    accent: true
                    enabled: filtersBridge.canApply
                    onClicked: filtersBridge.apply()

                    FerrousToolTip {
                        text: filtersBridge.valid
                                      ? qsTr("Validate and write both chains in one update")
                                      : qsTr("Fix the validation errors first")
                        shown: parent.hovered
                    }
                }
            }

            Repeater {
                model: filtersBridge.errors

                Text {
                    Layout.fillWidth: true
                    text: "\u2022 " + (modelData.path !== "" ? modelData.path + " \u2014 " : "")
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
                    text: "\u2022 " + (modelData.path !== "" ? modelData.path + " \u2014 " : "")
                          + modelData.message
                    color: Theme.muted
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    wrapMode: Text.WordWrap
                }
            }

            Text {
                Layout.fillWidth: true
                text: filtersBridge.lastError !== "" ? filtersBridge.lastError
                                                     : filtersBridge.status
                visible: text !== ""
                color: filtersBridge.lastError !== "" ? Theme.warn : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
                maximumLineCount: 3
                elide: Text.ElideRight
            }

            // ---------------------------------------------------- presets
            // One row high when closed; the chain keeps the height.
            Rule {}

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space2

                FerrousButton {
                    text: root.presetsOpen ? qsTr("Presets \u25BE") : qsTr("Presets \u25B8")
                    compact: true
                    selected: root.presetsOpen
                    Accessible.name: qsTr("Presets")
                    Accessible.description: root.presetsOpen
                                            ? qsTr("Hide the preset controls")
                                            : qsTr("Show the preset controls")
                    onClicked: root.presetsOpen = !root.presetsOpen
                }

                FerrousCombo {
                    id: presetCombo
                    objectName: "filtersPresetCombo"
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    compact: true
                    // Empty state: nothing to pick, so the combo is disabled and
                    // its hint is drawn as a placeholder (faint), not as a value.
                    enabled: filtersBridge.presetCount > 0
                    placeholder: filtersBridge.presetCount === 0
                    model: filtersBridge.presets
                    textRole: "label"
                    Accessible.name: qsTr("Filter preset")
                    Accessible.description: filtersBridge.presetCount > 0
                                            ? qsTr("Presets saved for this media type.")
                                            : qsTr("Unavailable: no presets exist for this media type.")
                    displayText: filtersBridge.presetCount === 0
                                 ? "no presets for this media"
                                 : (currentIndex >= 0 && currentIndex < filtersBridge.presetCount
                                    ? filtersBridge.presets[currentIndex].label : "")

                    FerrousToolTip {
                        text: root.selectedPreset() !== ""
                                      ? "Load '" + root.selectedPreset() + "' into the local chain"
                                      : ""
                        shown: parent.hovered && filtersBridge.presetCount > 0
                    }
                }

                FerrousButton {
                    text: qsTr("Load")
                    compact: true
                    enabled: root.selectedPreset() !== ""
                    onClicked: {
                        const name = root.selectedPreset()
                        if (name !== "")
                            filtersBridge.loadPreset(name)
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true
                visible: root.presetsOpen
                spacing: Theme.space2

                FerrousField {
                    id: presetNameField
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    compact: true
                    placeholderText: "Preset name"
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
                visible: root.presetsOpen
                spacing: Theme.space2

                FerrousButton {
                    text: "Import\u2026"
                    compact: true
                    onClicked: importDialog.open()
                }

                FerrousButton {
                    text: "Export\u2026"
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

                Item { Layout.fillWidth: true }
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
