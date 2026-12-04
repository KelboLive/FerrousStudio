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
    // The flattened, visible property tree: [{node, depth, group}]. `reply` stays lossless.
    property var rows: []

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
            out.push({ node: node, depth: depth, group: isGroup })
            if (isGroup)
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
                    ? "Retry requested — the engine starts the host on its own thread."
                    : "Retry refused (code " + code + ")."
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
            localNote = "The engine refused the write: " + engineBridge.collectionStatus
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
                             ? "The button changed nothing on screen."
                             : ""
            try {
                root.reply = JSON.parse(json)
            } catch (error) {
                root.reply = ({ state: "error", error: "the property reply is not JSON",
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
        spacing: 6

        Text {
            text: "OBS PLUGIN"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 9
            font.bold: true
            font.letterSpacing: 1.0
        }

        Text {
            Layout.fillWidth: true
            text: root.typeId !== "" ? root.typeId : ""
            color: Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: 9
            elide: Text.ElideRight
        }

        Text {
            visible: root.running && root.hostPid > 0
            text: "host " + root.hostPid
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 8
        }

        FerrousButton {
            text: "Refresh"
            compact: true
            onClicked: root.request()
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
            anchors.margins: 8
            spacing: 3

            Text {
                Layout.fillWidth: true
                text: root.notRunning ? "The OBS plugin host is not running for this source."
                                      : "The plugin host answered with an error."
                color: root.errored ? Theme.warn : Theme.text
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                wrapMode: Text.WordWrap
            }

            // The host's own text, verbatim. A silent host says so rather than showing a slate.
            Text {
                Layout.fillWidth: true
                visible: text !== ""
                text: root.errored ? root.errorText : root.rowStatus
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: 9
                wrapMode: Text.WordWrap
            }

            Text {
                Layout.fillWidth: true
                visible: root.timedOut
                text: "The host did not answer within 10 s. Press Retry to ask again."
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 9
                wrapMode: Text.WordWrap
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                FerrousButton {
                    text: "Retry"
                    compact: true
                    accent: true
                    onClicked: root.retry()

                    ToolTip.visible: hovered
                    ToolTip.text: "Starts the OBS plugin host again (ferrous_source_retry). "
                                  + "The attempt counter is in the source's own status."
                }

                FerrousButton {
                    text: "Refresh"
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
                font.pixelSize: 9
                wrapMode: Text.WordWrap
            }
        }
    }

    // ---- empty / loading ---------------------------------------------------------------------
    Text {
        Layout.fillWidth: true
        visible: root.busy && root.state === ""
        text: "Asking the plugin for its properties…"
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: 10
        wrapMode: Text.WordWrap
    }

    Text {
        Layout.fillWidth: true
        visible: root.running && root.rows.length === 0
        text: "This source has no settings."
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: 10
        wrapMode: Text.WordWrap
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
            spacing: 6

            Repeater {
                model: root.rows
                delegate: ColumnLayout {
                    id: row

                    required property var modelData

                    readonly property var node: modelData.node
                    readonly property string kind: node.kind !== undefined ? String(node.kind)
                                                                           : "other"
                    readonly property bool group: modelData.group === true
                    readonly property real depth: Number(modelData.depth)
                    readonly property bool disabled: node.enabled === false
                    readonly property bool readOnly: node.readonly === true || disabled
                    readonly property string description: node.description !== undefined
                                                          ? String(node.description) : ""
                    readonly property string fieldName: node.name !== undefined
                                                        ? String(node.name) : ""
                    readonly property var fieldValue: root.valueOf(fieldName)

                    Layout.fillWidth: true
                    Layout.leftMargin: depth * 10
                    spacing: 3

                    // A group is a section, not a widget.
                    ColumnLayout {
                        visible: row.group
                        Layout.fillWidth: true
                        spacing: 2

                        Text {
                            Layout.fillWidth: true
                            text: row.fieldName
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: 10
                            font.bold: true
                            elide: Text.ElideRight
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            height: Theme.dividerWidth
                            color: Theme.lineSoft
                        }
                    }

                    // Label (skipped for a group header and a button, which carries its own).
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind !== "button"
                        text: row.fieldName
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        elide: Text.ElideRight
                    }

                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.description !== ""
                        text: row.description
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                        wrapMode: Text.WordWrap
                    }

                    // -- bool -----------------------------------------------------------------
                    CheckBox {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "bool"
                        checked: row.fieldValue === true
                        enabled: !row.readOnly
                        text: row.fieldValue === true ? "On" : "Off"
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        palette.text: Theme.text
                        palette.windowText: Theme.text
                        indicator: Rectangle {
                            implicitWidth: 14
                            implicitHeight: 14
                            radius: 3
                            color: parent.checked ? Theme.accent : Theme.panelFill
                            border.width: 1
                            border.color: parent.checked ? Theme.accent : Theme.border

                            Text {
                                anchors.centerIn: parent
                                text: "✓"
                                visible: parent.parent.checked
                                color: Theme.accentInk
                                font.pixelSize: 9
                            }
                        }
                        onToggled: root.write(row.fieldName, checked)
                    }

                    // -- int / float with a range: the shared number row ----------------------
                    TransformRow {
                        Layout.fillWidth: true
                        visible: !row.group && (row.kind === "int" || row.kind === "float")
                                 && root.hasRange(row.node)
                        label: ""
                        from: root.rangeMin(row.node)
                        to: root.rangeMax(row.node)
                        step: root.rangeStep(row.node)
                        decimals: row.kind === "int" ? 0 : 2
                        suffix: row.node.suffix !== undefined ? String(row.node.suffix) : ""
                        value: Number(row.fieldValue)
                        enabled: !row.readOnly
                        onCommitted: root.write(row.fieldName,
                                                row.kind === "int" ? Math.round(value) : value)
                    }

                    // -- int / float without a range: plain entry -----------------------------
                    TextField {
                        Layout.fillWidth: true
                        visible: !row.group && (row.kind === "int" || row.kind === "float")
                                 && !root.hasRange(row.node)
                        text: row.fieldValue === undefined || row.fieldValue === null
                              ? "" : String(row.fieldValue)
                        readOnly: row.readOnly
                        color: Theme.text
                        font.family: Theme.monoFont
                        font.pixelSize: 10
                        validator: DoubleValidator {
                            bottom: root.rangeMin(row.node)
                            top: root.rangeMax(row.node)
                        }
                        background: Rectangle {
                            color: Theme.panelFill
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: parent.activeFocus ? Theme.accentDim : Theme.border
                        }
                        onEditingFinished: {
                            const parsed = Number(text)
                            if (isNaN(parsed))
                                return
                            const next = row.kind === "int" ? Math.round(parsed) : parsed
                            if (Number(row.fieldValue) === next)
                                return
                            root.write(row.fieldName, next)
                        }
                    }

                    // -- text (single line, multiline, password, info) ------------------------
                    TextField {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "text" && row.node.multiline !== true
                                 && row.node.info !== true
                        text: row.fieldValue === undefined || row.fieldValue === null
                              ? "" : String(row.fieldValue)
                        readOnly: row.readOnly
                        echoMode: row.node.password === true ? TextInput.Password
                                                             : TextInput.Normal
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        background: Rectangle {
                            color: Theme.panelFill
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: parent.activeFocus ? Theme.accentDim : Theme.border
                        }
                        onEditingFinished: {
                            const current = row.fieldValue === undefined || row.fieldValue === null
                                            ? "" : String(row.fieldValue)
                            if (text !== current)
                                root.write(row.fieldName, text)
                        }
                    }

                    TextArea {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "text" && row.node.multiline === true
                                 && row.node.info !== true
                        text: row.fieldValue === undefined || row.fieldValue === null
                              ? "" : String(row.fieldValue)
                        readOnly: row.readOnly
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        wrapMode: TextEdit.Wrap
                        implicitHeight: 64
                        background: Rectangle {
                            color: Theme.panelFill
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: parent.activeFocus ? Theme.accentDim : Theme.border
                        }
                        onActiveFocusChanged: {
                            if (activeFocus)
                                return
                            const current = row.fieldValue === undefined || row.fieldValue === null
                                            ? "" : String(row.fieldValue)
                            if (text !== current)
                                root.write(row.fieldName, text)
                        }
                    }

                    // An info property is a label the plugin wants shown, never an input.
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "text" && row.node.info === true
                        text: row.fieldValue === undefined || row.fieldValue === null
                              ? "" : String(row.fieldValue)
                        color: Theme.muted
                        font.family: Theme.monoFont
                        font.pixelSize: 9
                        wrapMode: Text.WordWrap
                    }

                    // -- path ------------------------------------------------------------------
                    RowLayout {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "path"
                        spacing: 4

                        TextField {
                            Layout.fillWidth: true
                            text: row.fieldValue === undefined || row.fieldValue === null
                                  ? "" : String(row.fieldValue)
                            readOnly: row.readOnly
                            color: Theme.text
                            font.family: Theme.monoFont
                            font.pixelSize: 9
                            background: Rectangle {
                                color: Theme.panelFill
                                radius: Theme.radiusSm
                                border.width: 1
                                border.color: parent.activeFocus ? Theme.accentDim : Theme.border
                            }
                            onEditingFinished: {
                                const current = row.fieldValue === undefined
                                                || row.fieldValue === null
                                                ? "" : String(row.fieldValue)
                                if (text !== current)
                                    root.write(row.fieldName, text)
                            }
                        }

                        FerrousButton {
                            text: "Browse…"
                            compact: true
                            enabled: !row.readOnly
                            onClicked: {
                                pathDialog.fieldName = row.fieldName
                                pathDialog.filter = row.node.filter !== undefined
                                                    ? String(row.node.filter) : ""
                                pathDialog.directory = row.node.directory === true
                                pathDialog.save = row.node.save === true
                                pathDialog.open()
                            }
                        }
                    }

                    // -- list ------------------------------------------------------------------
                    ComboBox {
                        id: listBox
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "list"
                        enabled: !row.readOnly
                        model: row.node.items !== undefined ? row.node.items : []
                        textRole: "name"
                        currentIndex: root.comboIndex(row.node)
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                        contentItem: Text {
                            leftPadding: 8
                            text: listBox.currentIndex >= 0
                                  && listBox.currentIndex < listBox.model.length
                                  ? String(listBox.model[listBox.currentIndex].name) : "—"
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: 10
                            elide: Text.ElideRight
                            verticalAlignment: Text.AlignVCenter
                        }
                        background: Rectangle {
                            color: Theme.panelFill
                            radius: Theme.radiusSm
                            border.width: 1
                            border.color: listBox.activeFocus ? Theme.accentDim : Theme.border
                        }
                        delegate: ItemDelegate {
                            width: listBox.width
                            contentItem: Text {
                                text: modelData.name !== undefined ? String(modelData.name) : ""
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                                elide: Text.ElideRight
                            }
                            background: Rectangle {
                                color: hovered ? Theme.hover : "transparent"
                                radius: Theme.radiusSm
                            }
                        }
                        onActivated: function (index) {
                            if (index < 0 || index >= listBox.model.length)
                                return
                            root.write(row.fieldName, listBox.model[index].value)
                        }
                    }

                    // -- color (libobs packs 0xAABBGGRR; the dialog is ARGB) -------------------
                    RowLayout {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "color"
                        spacing: 6

                        Rectangle {
                            implicitWidth: 44
                            height: 22
                            radius: Theme.radiusSm
                            color: root.obsColorToQt(row.fieldValue)
                            border.width: 1
                            border.color: Theme.border
                            MouseArea {
                                anchors.fill: parent
                                enabled: !row.readOnly
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    colourDialog.current = root.fieldName
                                    colourDialog.selectedColor = root.obsColorToQt(row.fieldValue)
                                    colourDialog.open()
                                }
                            }
                        }

                        Text {
                            Layout.fillWidth: true
                            text: row.fieldValue === undefined || row.fieldValue === null
                                  ? "" : "0x" + Number(row.fieldValue >>> 0).toString(16).toUpperCase()
                            color: Theme.faint
                            font.family: Theme.monoFont
                            font.pixelSize: 9
                        }

                        FerrousButton {
                            text: "Choose…"
                            compact: true
                            enabled: !row.readOnly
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
                        onClicked: {
                            root.localNote = ""
                            engineBridge.clickObsProperty(Number(root.sourceId), row.fieldName)
                        }
                    }

                    // -- font: the ABI reports no family/size/style, only the setting -----------
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "font"
                        text: "font: " + (row.fieldValue === undefined || row.fieldValue === null
                                          ? "—" : JSON.stringify(row.fieldValue))
                              + " · the font picker is not exposed by the ABI"
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: 9
                        wrapMode: Text.WordWrap
                    }

                    // -- anything the ABI does not describe: shown, never invented ------------
                    Text {
                        Layout.fillWidth: true
                        visible: !row.group && row.kind === "other"
                        text: "OBS type " + (row.node.obs_type !== undefined
                                             ? String(row.node.obs_type) : "?")
                              + " · value: "
                              + (row.fieldValue === undefined ? "—" : JSON.stringify(row.fieldValue))
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: 9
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
        font.pixelSize: 9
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
