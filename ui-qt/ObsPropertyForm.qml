import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// The settings form of an OBS plugin source (docs/PLAN-OBS-PLUGIN-HOST.md §2.6).
//
// It renders the plugin's own property tree from ferrous_obs_properties_json, so it is not part
// of the catalog-driven SourceEditor: the tree comes from libobs, not from `SourceConfig`. Every
// node of the lossless tree is drawn — bool, int, float, text, path, list, color, button, font,
// group, other — and `visible`/`enabled`/`readonly`/`description`/`range` are honoured. `group`
// is a section header with its children indented; `other` and `font` are shown as the ABI
// describes them (a value and its OBS type) because the ABI exposes no editor for either.
//
// Writes go through the existing source update: one changed key as a `settings` patch, which the
// OBS source merges onto the settings it already holds, so hidden keys keep their values. The
// form then re-renders from the host's answer (`obsPropertiesLoaded`), never from a guess.
//
// Honesty rules this file keeps:
//   * `visible:false` is dropped before the list is built, so the row is absent, never disabled;
//   * `enabled:false` disables and dims the row, and the line under it says the ABI sends no
//     reason (the plugin owns that decision);
//   * `font` and `other` have no editor in the ABI: they are read-only rows that say so;
//   * a number the field cannot accept is reported inline and the stored value is kept;
//   * while the host is down the tree is absent by definition, and the panel says why instead of
//     reading as a bug.
//
// Integer font.pixelSize only (Qt 6.8.3 qml.exe).
ColumnLayout {
    id: root

    property real sourceId: -1
    property string typeId: ""
    // The last ABI reply, unchanged: {ok, state, properties, settings, error, timed_out, host_pid}.
    property var reply: ({})
    property bool busy: false
    // The engine's own text for this row (the M1 status / error), shown with a not_running banner.
    property string rowStatus: ""
    property string localNote: ""
    // The flattened, visible property tree: [{node, depth, group, children}]. `reply` stays lossless.
    property var rows: []
    // Group headers the person closed. Per form, not stored: a new request keeps it, a reply does not
    // reset it (the group is still the same group).
    property var collapsedGroups: ({})

    // "Filters…"-style call sites can observe the state word; --verify reads it too.
    readonly property string state: reply.state !== undefined ? String(reply.state) : ""
    readonly property bool running: state === "running"
    readonly property bool notRunning: state === "not_running"
    readonly property bool errored: state === "error"
    readonly property string errorText: reply.error !== undefined && reply.error !== null
                                        ? String(reply.error) : ""
    readonly property bool timedOut: reply.timed_out === true
    readonly property var settings: reply.settings !== undefined && reply.settings !== null
                                    ? reply.settings : ({})
    readonly property var nodes: reply.properties !== undefined ? reply.properties : []
    readonly property int hostPid: reply.host_pid !== undefined && reply.host_pid !== null
                                   ? Number(reply.host_pid) : 0

    // The one sentence under a row the plugin disabled. The ABI carries no reason.
    readonly property string disabledNote:
        qsTr("disabled by the plugin · the ABI sends enabled:false, not a reason")

    function isCollapsed(name) {
        return root.collapsedGroups[name] === true
    }

    function toggleGroup(name) {
        const next = ({})
        for (const key in root.collapsedGroups) {
            if (key !== name && root.collapsedGroups[key] === true)
                next[key] = true
        }
        if (!root.isCollapsed(name))
            next[name] = true
        root.collapsedGroups = next
        // Rebuilding replaces the very delegate that called this; defer it to the next tick so the
        // header is not destroyed inside its own handler.
        Qt.callLater(root.rebuildRows)
    }

    // Visible descendants of a group, for the header's count. A collapsed
    // subgroup's children are still counted: they exist, they are just closed.
    function visibleChildren(node) {
        let n = 0
        const list = node.properties !== undefined ? node.properties : []
        for (let i = 0; i < list.length; ++i) {
            const child = list[i]
            if (child === undefined || child === null || child.visible === false)
                continue
            n += 1
            if (String(child.kind) === "group")
                n += root.visibleChildren(child)
        }
        return n
    }

    function flatten(list, depth, out) {
        if (list === undefined || list === null)
            return out
        for (let i = 0; i < list.length; ++i) {
            const node = list[i]
            if (node === undefined || node === null)
                continue
            // `visible:false` means the plugin does not want the control shown at all.
            if (node.visible === false)
                continue
            const isGroup = String(node.kind) === "group"
            out.push({ node: node, depth: depth, group: isGroup,
                       children: isGroup ? root.visibleChildren(node) : 0 })
            if (isGroup && !root.isCollapsed(String(node.name)))
                root.flatten(node.properties, depth + 1, out)
        }
        return out
    }

    function rebuildRows() {
        // Read the tree from `reply` here rather than through the `nodes` binding: a change
        // handler can run before a dependent binding has been re-evaluated, and a stale read
        // produced an empty form.
        const list = reply.properties !== undefined && reply.properties !== null
                     ? reply.properties : []
        rows = flatten(list, 0, [])
    }

    function valueOf(name) {
        return settings[name]
    }

    function request() {
        if (sourceId <= 0) {
            reply = ({})
            rows = []
            rowStatus = ""
            return
        }
        busy = true
        const info = JSON.parse(engineBridge.sourceInfo(Number(sourceId)))
        rowStatus = info.error !== undefined ? String(info.error) : ""
        engineBridge.requestObsProperties(Number(sourceId))
    }

    function retry() {
        const code = engineBridge.retrySource(Number(sourceId))
        localNote = code === 0
                    ? qsTr("Retry requested — the engine starts the host on its own thread.")
                    : qsTr("Retry refused (code %1).").arg(code)
        retryTimer.restart()
        request()
    }

    function write(name, value) {
        if (!running)
            return
        // Optimistic, so the widget does not snap back while the source worker applies the patch;
        // the host's answer replaces this object a moment later.
        const next = JSON.parse(JSON.stringify(reply))
        if (next.settings === undefined || next.settings === null)
            next.settings = ({})
        next.settings[name] = value
        reply = next
        if (!engineBridge.writeObsSetting(Number(sourceId), String(name), value))
            localNote = qsTr("The engine refused the write: %1").arg(engineBridge.collectionStatus)
        else
            localNote = ""
    }

    function obsColorToQt(packed) {
        const n = Number(packed) >>> 0
        const a = (n >>> 24) & 255
        const b = (n >>> 16) & 255
        const g = (n >>> 8) & 255
        const r = n & 255
        return Qt.rgba(r / 255, g / 255, b / 255, a / 255)
    }

    function qtColorToObs(colour) {
        const a = Math.round(colour.a * 255)
        const b = Math.round(colour.b * 255)
        const g = Math.round(colour.g * 255)
        const r = Math.round(colour.r * 255)
        return ((a << 24) | (b << 16) | (g << 8) | r) >>> 0
    }

    function rangeMin(node) {
        return node.range !== undefined && node.range.min !== undefined
               ? Number(node.range.min) : -1000000
    }

    function rangeMax(node) {
        return node.range !== undefined && node.range.max !== undefined
               ? Number(node.range.max) : 1000000
    }

    function rangeStep(node) {
        return node.range !== undefined && node.range.step !== undefined
               ? Number(node.range.step) : (String(node.kind) === "int" ? 1 : 0.01)
    }

    function hasRange(node) {
        return node.range !== undefined && node.range.max !== undefined
                && Number(node.range.max) > Number(node.range.min)
    }

    function comboIndex(node) {
        const items = node.items !== undefined ? node.items : []
        const value = root.valueOf(node.name)
        for (let i = 0; i < items.length; ++i) {
            if (String(items[i].value) === String(value))
                return i
        }
        return -1
    }

    function numberText(value, asInt) {
        if (value === undefined || value === null)
            return ""
        return asInt ? String(Math.round(Number(value))) : String(value)
    }

    onReplyChanged: root.rebuildRows()
    onSourceIdChanged: root.request()
    onVisibleChanged: if (visible && sourceId > 0 && reply.state === undefined) root.request()
    Component.onCompleted: if (sourceId > 0) root.request()

    Connections {
        target: engineBridge
        function onObsPropertiesLoaded(id, json, clicked) {
            if (Number(id) !== Number(root.sourceId))
                return
            root.busy = false
            root.localNote = clicked && json.indexOf('"updated":false') >= 0
                             ? qsTr("The button changed nothing on screen.") : ""
            try {
                root.reply = JSON.parse(json)
            } catch (error) {
                root.reply = ({ state: "error", error: qsTr("the property reply is not JSON"),
                                properties: [], settings: ({}) })
            }
        }
        function onCollectionChanged() {
            // A source rebuilt by the engine answers not_running until its host is back; re-ask
            // once so the banner clears by itself. `request` coalesces, so this cannot stack.
            if (root.visible && root.sourceId > 0 && !root.busy && (root.notRunning || root.errored))
                root.request()
        }
    }

    Timer {
        id: retryTimer
        interval: 1500
        repeat: false
        onTriggered: root.request()
    }

    // ---- header ------------------------------------------------------------------------------
    RowLayout {
        Layout.fillWidth: true
        spacing: Theme.space3

        Text {
            text: "OBS PLUGIN"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
            font.bold: true
            font.letterSpacing: 1.0
        }

        Text {
            Layout.fillWidth: true
            text: root.typeId !== "" ? root.typeId : ""
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            elide: Text.ElideRight
        }

        Text {
            visible: root.running && root.hostPid > 0
            text: qsTr("host %1").arg(root.hostPid)
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.scaled(8)
        }

        FerrousButton {
            text: root.busy ? qsTr("Refreshing…") : qsTr("Refresh")
            compact: true
            enabled: !root.busy
            Accessible.name: qsTr("Refresh the plugin properties")
            Accessible.description: root.busy
                                    ? qsTr("Unavailable while a refresh is already running.")
                                    : qsTr("Asks the plugin for its property tree and its current settings.")
            onClicked: root.request()

            FerrousToolTip {
                text: qsTr("Asks the plugin for its property tree and its current settings")
                shown: parent.hovered
            }
        }
    }

    // ---- state banner ------------------------------------------------------------------------
    Rectangle {
        Layout.fillWidth: true
        visible: !root.running && root.state !== ""
        implicitHeight: bannerColumn.implicitHeight + 12
        radius: Theme.radiusSm
        color: root.errored ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.12)
                            : Theme.surface
        border.width: 1
        border.color: root.errored ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.5)
                                   : Theme.border

        ColumnLayout {
            id: bannerColumn
            anchors.fill: parent
            anchors.margins: Theme.space3
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: root.notRunning ? qsTr("The OBS plugin host is not running for this source.")
                                      : qsTr("The plugin host answered with an error.")
                color: root.errored ? Theme.warn : Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                font.bold: true
                wrapMode: Text.WordWrap
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
            }

            // The host's own text, verbatim. A silent host says so rather than showing a slate.
            Text {
                Layout.fillWidth: true
                visible: text !== ""
                text: root.errored ? root.errorText : root.rowStatus
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }

            Text {
                Layout.fillWidth: true
                visible: root.timedOut
                text: qsTr("The host did not answer within 10 s. Press Retry to ask again.")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                FerrousButton {
                    text: qsTr("Retry")
                    compact: true
                    accent: true
                    onClicked: root.retry()

                    FerrousToolTip {
                        text: qsTr("Starts the OBS plugin host again (ferrous_source_retry). "
                                           + "The attempt counter is in the source's own status.")
                        shown: parent.hovered
                    }
                }

                FerrousButton {
                    text: qsTr("Refresh")
                    compact: true
                    onClicked: root.request()
                }

                Item { Layout.fillWidth: true }
            }

            Text {
                Layout.fillWidth: true
                visible: text !== ""
                text: root.localNote
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }
        }
    }

    // ---- empty / loading ---------------------------------------------------------------------
    Text {
        Layout.fillWidth: true
        visible: root.busy && root.state === ""
        text: qsTr("Asking the plugin for its properties…")
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        wrapMode: Text.WordWrap
        lineHeight: Theme.leadingMeta
        lineHeightMode: Text.FixedHeight
    }

    Text {
        Layout.fillWidth: true
        visible: root.running && root.rows.length === 0
        text: qsTr("This source has no settings.")
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        wrapMode: Text.WordWrap
        lineHeight: Theme.leadingMeta
        lineHeightMode: Text.FixedHeight
    }

    // A host that is not there has no tree to give. Say that under the banner; an empty panel
    // reads as a bug (docs/mockups/ui-source-editor.html §2, panel G).
    Rectangle {
        Layout.fillWidth: true
        visible: !root.running && root.state !== ""
        implicitHeight: noHostColumn.implicitHeight + Theme.space4 * 2
        radius: Theme.radiusSm
        color: "transparent"
        border.width: Theme.borderWidth
        border.color: Theme.border

        ColumnLayout {
            id: noHostColumn
            anchors.fill: parent
            anchors.margins: Theme.space4
            spacing: Theme.space2

            Text {
                Layout.fillWidth: true
                text: qsTr("No properties to show: the tree is the host's answer, and there "
                           + "is no host to ask. The last picture it sent is still on screen.")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
                horizontalAlignment: Text.AlignHCenter
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Settings already stored on the source are untouched while the host "
                           + "is down; Retry rebuilds the host from them.")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                lineHeight: 1.45
                lineHeightMode: Text.ProportionalHeight
                wrapMode: Text.WordWrap
                horizontalAlignment: Text.AlignHCenter
            }
        }
    }

    // With no tree there is no ScrollView to absorb the leftover height; without this spacer the
    // layout stretches the header row instead and the banner drifts down the panel.
    Item {
        Layout.fillWidth: true
        Layout.fillHeight: true
        visible: !root.running
    }

    // ---- the tree ----------------------------------------------------------------------------
    ScrollView {
        Layout.fillWidth: true
        Layout.fillHeight: true
        clip: true
        visible: root.running && root.rows.length > 0
        ScrollBar.vertical.policy: ScrollBar.AsNeeded

        ColumnLayout {
            width: parent.width - 8
            spacing: Theme.space3

            Repeater {
                model: root.rows
                delegate: ColumnLayout {
                    id: row

                    required property var modelData

                    readonly property var node: modelData.node
                    readonly property string kind: node.kind !== undefined ? String(node.kind)
                                                                           : "other"
                    readonly property bool group: modelData.group === true
                    readonly property bool collapsed: root.isCollapsed(row.fieldName)
                    readonly property real depth: Number(modelData.depth)
                    readonly property bool disabled: node.enabled === false
                    readonly property bool readOnly: node.readonly === true || disabled
                    readonly property bool rangeKind: (kind === "int" || kind === "float")
                                                      && root.hasRange(node)
                    readonly property string description: node.description !== undefined
                                                          ? String(node.description) : ""
                    readonly property string fieldName: node.name !== undefined
                                                        ? String(node.name) : ""
                    readonly property var fieldValue: root.valueOf(fieldName)
                    readonly property string fieldText: fieldValue === undefined
                                                        || fieldValue === null
                                                        ? "" : String(fieldValue)
                    readonly property bool hasItems: node.items !== undefined
                                                     && node.items.length > 0
                    // Local (never stored): the value the person typed before it was accepted.
                    property string entryError: ""
                    property bool revealed: false

                    function valueText() {
                        return row.kind === "int" ? root.numberText(row.fieldValue, true)
                                                  : row.fieldText
                    }

                    Layout.fillWidth: true
                    Layout.leftMargin: depth * 10
                    spacing: Theme.space2

                    // A group is a section, not a widget: chevron, key, hairline and a child count,
                    // and it closes the group instead of taking a value.
                    Item {
                        visible: row.group
                        Layout.fillWidth: true
                        implicitHeight: groupRow.implicitHeight
                        activeFocusOnTab: true
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("Group %1, %2 settings, %3")
                                         .arg(row.fieldName).arg(modelData.children)
                                         .arg(row.collapsed ? qsTr("collapsed") : qsTr("expanded"))
                        Keys.onSpacePressed: root.toggleGroup(row.fieldName)
                        Keys.onReturnPressed: root.toggleGroup(row.fieldName)
                        Keys.onEnterPressed: root.toggleGroup(row.fieldName)

                        RowLayout {
                            id: groupRow
                            anchors.fill: parent
                            spacing: Theme.space2

                            Icon {
                                name: row.collapsed ? "chevron-right" : "chevron-down"
                                size: Theme.iconSm
                                color: Theme.faint
                                tinted: true
                                Accessible.ignored: true
                            }

                            Text {
                                text: row.fieldName
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                font.bold: true
                                elide: Text.ElideRight
                            }

                            Text {
                                visible: modelData.children > 0
                                text: modelData.children
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }

                            Rectangle {
                                Layout.fillWidth: true
                                height: Theme.dividerWidth
                                color: Theme.lineSoft
                            }
                        }

                        HoverHandler { cursorShape: Qt.PointingHandCursor }

                        Rectangle {
                            anchors.fill: parent
                            anchors.margins: -Theme.space1
                            radius: Theme.radius3
                            color: "transparent"
                            border.width: Theme.focusWidth
                            border.color: Theme.focusRing
                            visible: parent.activeFocus
                        }

                        TapHandler {
                            onTapped: root.toggleGroup(row.fieldName)
                        }
                    }

                    // Label (skipped for a group header, for a button which carries its own, and
                    // for a range row whose slider prints it).
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind !== "button" && !row.rangeKind
                        text: row.fieldName
                        color: row.disabled ? Theme.disabledText : Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.description !== "" && !row.rangeKind
                        text: row.description
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                    }

                    // -- bool -----------------------------------------------------------------
                    FerrousCheck {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "bool"
                        checked: row.fieldValue === true
                        enabled: !row.readOnly
                        text: row.fieldValue === true ? qsTr("On") : qsTr("Off")
                        Accessible.name: row.fieldName
                        onToggled: root.write(row.fieldName, checked)
                    }

                    // -- int / float with a range: the shared number row ----------------------
                    // Its label is the row's label, so the slider has an accessible name and the
                    // key is not printed twice.
                    TransformRow {
                        Layout.fillWidth: true
                        visible: !row.group && row.rangeKind
                        label: row.fieldName
                        from: root.rangeMin(row.node)
                        to: root.rangeMax(row.node)
                        step: root.rangeStep(row.node)
                        decimals: row.kind === "int" ? 0 : 2
                        suffix: row.node.suffix !== undefined ? String(row.node.suffix) : ""
                        value: Number(row.fieldValue)
                        enabled: !row.readOnly
                        disabledReason: row.disabled ? root.disabledNote
                                        : (row.node.readonly === true
                                           ? qsTr("read-only in the plugin's schema") : "")
                        onCommitted: root.write(row.fieldName,
                                                row.kind === "int" ? Math.round(value) : value)
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.rangeKind && row.description !== ""
                        text: row.description
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                    }

                    // -- int / float without a range: plain entry with an inline range check --
                    FerrousField {
                        id: numberField
                        Layout.fillWidth: true
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMono
                        fill: Theme.mockWell
                        visible: !row.group && (row.kind === "int" || row.kind === "float")
                                 && !row.rangeKind
                        text: row.valueText()
                        readOnly: row.readOnly
                        invalid: row.entryError !== ""
                        Accessible.name: row.fieldName
                        validator: DoubleValidator {
                            bottom: root.rangeMin(row.node)
                            top: root.rangeMax(row.node)
                        }
                        onEditingFinished: {
                            const raw = text.trim()
                            if (raw === "" || isNaN(Number(raw))) {
                                row.entryError = qsTr("not a number — kept %1")
                                                 .arg(row.valueText())
                                text = row.valueText()
                                return
                            }
                            const parsed = Number(raw)
                            const min = root.rangeMin(row.node)
                            const max = root.rangeMax(row.node)
                            if (parsed < min || parsed > max) {
                                row.entryError = qsTr("out of range %1 – %2 — kept %3")
                                                 .arg(min).arg(max).arg(row.valueText())
                                text = row.valueText()
                                return
                            }
                            row.entryError = ""
                            const next = row.kind === "int" ? Math.round(parsed) : parsed
                            if (Number(row.fieldValue) !== next)
                                root.write(row.fieldName, next)
                            text = row.valueText()
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.entryError !== ""
                        text: row.entryError
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                        Accessible.role: Accessible.AlertMessage
                        Accessible.name: row.entryError
                    }

                    // -- text (single line, password with a local reveal, info) ---------------
                    RowLayout {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "text" && row.node.multiline !== true
                                 && row.node.info !== true
                        spacing: Theme.space2

                        FerrousField {
                            Layout.fillWidth: true
                            fill: Theme.mockWell
                            text: row.fieldText
                            readOnly: row.readOnly
                            echoMode: row.node.password === true && !row.revealed
                                      ? TextInput.Password : TextInput.Normal
                            Accessible.name: row.fieldName
                            onEditingFinished: {
                                if (text !== row.fieldText)
                                    root.write(row.fieldName, text)
                            }
                        }

                        // The reveal is local UI state: it never writes, so it cannot leak a
                        // secret to the host or the log.
                        FerrousButton {
                            visible: row.node.password === true
                            iconOnly: true
                            iconName: row.revealed ? "eye-off" : "eye"
                            implicitHeight: Theme.controlMd
                            implicitWidth: Theme.controlMd
                            enabled: !row.readOnly
                            Accessible.name: row.revealed ? qsTr("Hide %1").arg(row.fieldName)
                                                          : qsTr("Reveal %1").arg(row.fieldName)
                            onClicked: row.revealed = !row.revealed

                            FerrousToolTip {
                                text: row.revealed ? qsTr("Mask the value again")
                                                           : qsTr("Show the stored value")
                                shown: parent.hovered
                            }
                        }
                    }

                    FerrousArea {
                        Layout.fillWidth: true
                        fill: Theme.mockWell
                        visible: !row.group && row.kind === "text" && row.node.multiline === true
                                 && row.node.info !== true
                        text: row.fieldText
                        readOnly: row.readOnly
                        wrapMode: TextEdit.Wrap
                        implicitHeight: 64
                        Accessible.name: row.fieldName
                        onActiveFocusChanged: {
                            if (activeFocus)
                                return
                            if (text !== row.fieldText)
                                root.write(row.fieldName, text)
                        }
                    }

                    // An info property is a label the plugin wants shown, never an input.
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "text" && row.node.info === true
                        text: row.fieldText
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                        Accessible.name: qsTr("%1: %2").arg(row.fieldName).arg(row.fieldText)
                    }

                    // -- path ------------------------------------------------------------------
                    RowLayout {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "path"
                        spacing: Theme.space2

                        FerrousField {
                            Layout.fillWidth: true
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMono
                            fill: Theme.mockWell
                            text: row.fieldText
                            readOnly: row.readOnly
                            Accessible.name: row.fieldName
                            onEditingFinished: {
                                if (text !== row.fieldText)
                                    root.write(row.fieldName, text)
                            }
                        }

                        FerrousButton {
                            text: qsTr("Browse…")
                            compact: true
                            enabled: !row.readOnly
                            Accessible.name: qsTr("Browse for %1").arg(row.fieldName)
                            Accessible.description: row.readOnly
                                                    ? qsTr("Unavailable: this row is read-only in the plugin's schema.")
                                                    : qsTr("Opens a file picker for this path.")
                            onClicked: {
                                pathDialog.fieldName = row.fieldName
                                pathDialog.filter = row.node.filter !== undefined
                                                    ? String(row.node.filter) : ""
                                pathDialog.directory = row.node.directory === true
                                pathDialog.save = row.node.save === true
                                pathDialog.open()
                            }

                            FerrousToolTip {
                                text: row.node.directory === true
                                              ? qsTr("Chooses a folder for this setting")
                                              : row.node.save === true
                                                ? qsTr("Chooses where this setting writes")
                                                : qsTr("Chooses a file for this setting")
                                shown: parent.hovered
                            }
                        }
                    }

                    // -- list ------------------------------------------------------------------
                    FerrousCombo {
                        id: listBox
                        Layout.fillWidth: true
                        fill: Theme.mockWell
                        visible: !row.group && row.kind === "list" && row.hasItems
                        enabled: !row.readOnly
                        displayText: listBox.currentIndex >= 0
                                     && listBox.currentIndex < listBox.model.length
                                     ? String(listBox.model[listBox.currentIndex].name) : "—"
                        placeholder: listBox.currentIndex < 0
                        model: row.node.items !== undefined ? row.node.items : []
                        textRole: "name"
                        currentIndex: root.comboIndex(row.node)
                        Accessible.name: row.fieldName
                        onActivated: function (index) {
                            if (index < 0 || index >= listBox.model.length)
                                return
                            root.write(row.fieldName, listBox.model[index].value)
                        }
                    }

                    // A stored value the plugin's own item list does not contain is kept; the
                    // combo cannot show it, so the line says so instead of looking empty.
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "list" && row.hasItems
                                 && listBox.currentIndex < 0 && row.fieldText !== ""
                        text: qsTr("the stored value %1 is not one of the plugin's items — kept")
                              .arg(row.fieldText)
                        color: Theme.warn
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                    }

                    // A list with no items is not a broken combo: the plugin offered no choices.
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "list" && !row.hasItems
                        text: qsTr("The plugin offers no choices for this list; the stored value "
                                   + "%1 is kept.").arg(row.fieldText)
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                    }

                    // -- color (libobs packs 0xAABBGGRR; the dialog is ARGB) -------------------
                    RowLayout {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "color"
                        spacing: Theme.space3

                        Rectangle {
                            implicitWidth: 44
                            implicitHeight: 22
                            radius: Theme.radiusSm
                            color: root.obsColorToQt(row.fieldValue)
                            border.width: 1
                            border.color: Theme.border
                            opacity: row.readOnly ? Theme.disabledOpacity : 1

                            MouseArea {
                                anchors.fill: parent
                                enabled: !row.readOnly
                                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("Choose %1").arg(row.fieldName)
                                onClicked: {
                                    colourDialog.current = row.fieldName
                                    colourDialog.selectedColor = root.obsColorToQt(row.fieldValue)
                                    colourDialog.open()
                                }
                            }
                        }

                        Text {
                            Layout.fillWidth: true
                            text: row.fieldValue === undefined || row.fieldValue === null
                                  ? "" : "0x" + Number(row.fieldValue >>> 0).toString(16)
                                    .toUpperCase()
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                            Accessible.name: qsTr("%1, packed BGRA").arg(row.fieldName)
                        }

                        FerrousButton {
                            text: qsTr("Choose…")
                            compact: true
                            enabled: !row.readOnly
                            Accessible.name: qsTr("Choose %1").arg(row.fieldName)
                            Accessible.description: row.readOnly
                                                    ? qsTr("Unavailable: this row is read-only in the plugin's schema.")
                                                    : qsTr("Opens the colour picker for this row.")
                            onClicked: {
                                colourDialog.current = row.fieldName
                                colourDialog.selectedColor = root.obsColorToQt(row.fieldValue)
                                colourDialog.open()
                            }
                        }
                    }

                    // -- button ----------------------------------------------------------------
                    FerrousButton {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "button"
                        text: row.fieldName
                        compact: true
                        enabled: !row.readOnly
                        Accessible.name: row.fieldName
                        onClicked: {
                            root.localNote = ""
                            engineBridge.clickObsProperty(Number(root.sourceId), row.fieldName)
                        }

                        FerrousToolTip {
                            text: qsTr("Sends this press to the plugin; it may change nothing "
                                               + "on screen")
                            shown: parent.hovered
                        }
                    }

                    // -- font: the ABI reports no family/size/style, only the setting -----------
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "font"
                        text: "font: " + (row.fieldValue === undefined || row.fieldValue === null
                                          ? "—" : JSON.stringify(row.fieldValue))
                              + qsTr(" · the font picker is not exposed by the ABI")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                    }

                    // -- anything the ABI does not describe: shown, never invented ------------
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "other"
                        text: qsTr("OBS type %1 · value: %2 · no editor for this type in the ABI")
                              .arg(row.node.obs_type !== undefined
                                   ? String(row.node.obs_type) : "?")
                              .arg(row.fieldValue === undefined ? "—"
                                                                : JSON.stringify(row.fieldValue))
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 1.45
                        lineHeightMode: Text.ProportionalHeight
                        wrapMode: Text.WordWrap
                    }

                    // The one line under a row the plugin disabled.
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.disabled
                        text: root.disabledNote
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    // Read-only is a schema flag, not a failure: the value is shown and kept.
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.node.readonly === true && !row.disabled
                        text: qsTr("read-only in the plugin's schema")
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }
                }
            }
        }
    }

    Text {
        Layout.fillWidth: true
        visible: root.localNote !== ""
        text: root.localNote
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        wrapMode: Text.WordWrap
    }

    FileDialog {
        id: pathDialog
        property string fieldName: ""
        property string filter: ""
        property bool directory: false
        property bool save: false
        title: fieldName
        fileMode: save ? FileDialog.SaveFile : FileDialog.OpenFile
        nameFilters: filter !== "" ? [filter, "All files (*)"] : ["All files (*)"]
        onAccepted: {
            let path = String(selectedFile)
            if (path.startsWith("file:///"))
                path = path.substring(8)
            else if (path.startsWith("file://"))
                path = path.substring(7)
            root.write(pathDialog.fieldName, decodeURIComponent(path))
        }
    }

    ColorDialog {
        id: colourDialog
        property string current: ""
        title: current
        onAccepted: root.write(colourDialog.current,
                               root.qtColorToObs(colourDialog.selectedColor))
    }
}
