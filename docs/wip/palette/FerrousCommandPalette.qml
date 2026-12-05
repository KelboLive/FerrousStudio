import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// The command palette (docs/mockups/ui-chrome.html §01, Ctrl+K).
//
//   640 px overlay on the dialog scrim: a 48 px search row, grouped result
//   rows (Scenes, Sources, Actions, Settings — in the caller's order), an
//   optional Recent group, a 34 px key rail, and a no-results block that
//   always offers a way out.
//
// A row states what Return will do before it is pressed: do · take · open ·
// arm. `arm` is the only two-step row (Return once arms in place, Return again
// runs it, Escape disarms) because it starts an output.
//
// The palette has no engine knowledge. The caller feeds it a flat description
// of what exists right now (setModel) and handles the one signal it gets back
// (activated). Nothing in this file imports or reads engineBridge.
//
// Usage (declare once, next to the window content; it draws nothing itself):
//   FerrousCommandPalette {
//       id: palette
//       onActivated: function (id) { root.runCommand(id) }
//       onArmRequested: function (id) { armTimer.restart() }   // optional
//   }
//   palette.setModel([
//       { title: "Recent", recent: true, items: [ { id, label, hint, shortcut, kind } ] },
//       { title: "Scenes", items: [...] },
//       { title: "Actions", items: [...] }
//   ])
//   palette.open()
//
// Geometry is the mockup's (640 wide, 48 search, 30 rows, 24 group headers,
// 34 footer); colours, type and radii are Theme tokens. Integer pixel sizes
// only (Qt 6.8.3 drops a fractional font.pixelSize).
Popup {
    id: root

    // ------------------------------------------------------------- caller API

    // The caller runs one command id. Emitted after Return/click on a `do`,
    // `take` or `open` row, and on the second Return of an `arm` row.
    signal activated(string id)
    // The first Return on an `arm` row. Optional: a caller that owns the
    // 5 s disarm timeout and the detail line listens here; one that does not
    // still gets a safe two-step (the palette disarms on Escape or on moving
    // off the row).
    signal armRequested(string id)

    // The model, exactly as handed to setModel(). Read-only for the UI; the
    // caller replaces it wholesale with setModel().
    property var groups: []
    // Optional placeholder; the mockup's text is the default.
    property string placeholderText: qsTr("Search scenes, sources, actions, settings…")

    // Resolved view state (read-only for the caller).
    readonly property string query: field.text
    property string selectedId: ""
    property string armedId: ""
    property var rows: []
    property int resultCount: 0
    property int groupCount: 0

    objectName: "commandPalette"

    // Replace the whole model. `groups` is an array of
    //   { title: string, recent?: bool, items: [ { id, label, hint, shortcut, kind } ] }
    // `kind` is one of "do" | "take" | "open" | "arm" (anything else is "do");
    // `hint` is searchable extra words and is never drawn; `shortcut` is drawn
    // as a keycap when non-empty.
    function setModel(nextGroups) {
        root.groups = Array.isArray(nextGroups) ? nextGroups : []
        root.rebuild()
    }

    // These *replace* the inherited Popup methods (a QML function declaration
    // shadows a C++ method of the same name), so they set `visible` rather than
    // calling open() — calling it here would re-enter this function.
    function open() {
        root.disarm()
        field.text = ""
        root.selectedId = ""
        root.rebuild()
        root.selectedId = root.firstSelectableId()
        root.visible = true
    }

    function close() {
        root.visible = false
    }

    function clearQuery() {
        field.text = ""
        field.forceActiveFocus()
    }

    function disarm() {
        root.armedId = ""
    }

    // --------------------------------------------------------------- filtering

    // Word-prefix matches score first, then substrings of the label, then the
    // hint (the dock a command belongs to). No fuzzy matching, no "did you
    // mean": a miss is a miss and gets the no-results block.
    function scoreMatch(label, hint, q) {
        if (q === "")
            return 0
        const l = label.toLowerCase()
        const at = l.indexOf(q)
        if (at === 0)
            return 0
        if (at > 0 && root.isWordStart(l, at))
            return 1
        if (at > 0)
            return 2
        if (hint.toLowerCase().indexOf(q) >= 0)
            return 3
        return -1
    }

    function isWordStart(text, at) {
        const prev = text.charAt(at - 1)
        return prev === " " || prev === "·" || prev === "-" || prev === "_"
               || prev === "/" || prev === "." || prev === "(" || prev === ":"
    }

    function rebuild() {
        const q = ("" + field.text).trim().toLowerCase()
        const out = []
        let shownGroups = 0
        let shownRows = 0

        for (let g = 0; g < root.groups.length; ++g) {
            const group = root.groups[g]
            if (!group || !group.items || group.items.length === 0)
                continue
            const isRecent = group.recent === true
            // Recents are the starting point, not a second copy of the results.
            if (isRecent && q !== "")
                continue

            const hits = []
            for (let i = 0; i < group.items.length; ++i) {
                const item = group.items[i]
                if (!item || item.id === undefined || item.id === null)
                    continue
                const label = item.label === undefined || item.label === null ? "" : "" + item.label
                const hint = item.hint === undefined || item.hint === null ? "" : "" + item.hint
                const score = root.scoreMatch(label, hint, q)
                if (score < 0)
                    continue
                hits.push({ item: item, label: label, score: score, order: i })
            }
            if (hits.length === 0)
                continue

            hits.sort(function (a, b) { return a.score - b.score || a.order - b.order })

            const title = group.title !== undefined && group.title !== null
                          && ("" + group.title) !== ""
                          ? "" + group.title
                          : (isRecent ? qsTr("Recent") : qsTr("Results"))
            out.push({ header: true, title: title, count: hits.length, recent: isRecent })
            shownGroups++

            for (let h = 0; h < hits.length; ++h) {
                const item = hits[h].item
                out.push({
                    header: false,
                    id: "" + item.id,
                    label: hits[h].label,
                    kind: root.normalizeKind(item.kind),
                    shortcut: item.shortcut ? "" + item.shortcut : "",
                    group: title
                })
                shownRows++
            }
        }

        root.rows = out
        root.resultCount = shownRows
        root.groupCount = shownGroups

        // A row that vanished (or moved group) cannot stay selected or armed.
        if (root.armedId !== "" && root.rowById(root.armedId) === null)
            root.disarm()
        if (root.rowById(root.selectedId) === null)
            root.selectedId = root.firstSelectableId()
    }

    // ---------------------------------------------------------------- keyboard

    function handleKey(event) {
        if (event.key === Qt.Key_Down) {
            root.move(1)
            event.accepted = true
        } else if (event.key === Qt.Key_Up) {
            root.move(-1)
            event.accepted = true
        } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            root.activateSelected()
            event.accepted = true
        } else if (event.key === Qt.Key_Escape) {
            // Escape unwinds one step: disarm first, close second.
            if (root.armedId !== "")
                root.disarm()
            else
                root.close()
            event.accepted = true
        } else if (event.key === Qt.Key_Tab) {
            // Tab/Backtab move between group headers, as the rail documents.
            // With no results there is no group to jump to, so Tab is left
            // alone and the no-results buttons take the focus.
            if (root.rows.length > 0) {
                root.jumpGroup(1)
                event.accepted = true
            }
        } else if (event.key === Qt.Key_Backtab) {
            if (root.rows.length > 0) {
                root.jumpGroup(-1)
                event.accepted = true
            }
        }
    }

    function move(delta) {
        const ids = root.selectableIds()
        if (ids.length === 0)
            return
        const at = ids.indexOf(root.selectedId)
        const next = at < 0 ? (delta > 0 ? 0 : ids.length - 1)
                            : (at + delta + ids.length) % ids.length
        root.select(ids[next])
    }

    // Tab stops on the first row of the next/previous non-empty group, so the
    // order the caller passed is the order Tab promises.
    function jumpGroup(delta) {
        const from = root.groupIndexOf(root.selectedId)
        if (from < 0) {
            root.select(root.firstSelectableId())
            return
        }
        const count = root.groupCount
        for (let step = 1; step <= count; ++step) {
            const g = ((from + delta * step) % count + count) % count
            const id = root.firstIdInGroup(g)
            if (id !== "") {
                root.select(id)
                return
            }
        }
    }

    function select(id) {
        if (id === "")
            return
        if (root.armedId !== "" && root.armedId !== id)
            root.disarm()
        if (root.selectedId === id)
            return
        root.selectedId = id
        // Keep the keyboard where it types: a row click or a screen-reader
        // jump must not leave focus on a button.
        if (!field.activeFocus)
            field.forceActiveFocus()
        root.ensureVisible()
    }

    function activateSelected() {
        const row = root.rowById(root.selectedId)
        if (row === null) {
            // No-results way out from the keyboard: Enter clears the miss
            // instead of doing nothing (Escape still closes).
            if (field.text !== "")
                root.clearQuery()
            return
        }
        root.activate(row)
    }

    function activate(row) {
        if (row.kind === "arm") {
            if (root.armedId === row.id) {
                root.disarm()
                root.activated(row.id)
                root.close()
            } else {
                root.armedId = row.id
                root.select(row.id)
                root.armRequested(row.id)
            }
            return
        }
        root.activated(row.id)
        root.close()
    }

    function chooseRow(entry) {
        if (!entry || entry.header)
            return
        field.forceActiveFocus()
        root.select(entry.id)
        const row = root.rowById(entry.id)
        if (row !== null)
            root.activate(row)
    }

    // ---------------------------------------------------------------- row lookups

    function selectableIds() {
        const ids = []
        for (let i = 0; i < root.rows.length; ++i) {
            if (!root.rows[i].header)
                ids.push(root.rows[i].id)
        }
        return ids
    }

    function rowById(id) {
        if (id === "")
            return null
        for (let i = 0; i < root.rows.length; ++i) {
            if (!root.rows[i].header && root.rows[i].id === id)
                return root.rows[i]
        }
        return null
    }

    function displayIndexOf(id) {
        for (let i = 0; i < root.rows.length; ++i) {
            if (!root.rows[i].header && root.rows[i].id === id)
                return i
        }
        return -1
    }

    function firstSelectableId() {
        for (let i = 0; i < root.rows.length; ++i) {
            if (!root.rows[i].header)
                return root.rows[i].id
        }
        return ""
    }

    function groupIndexOf(id) {
        const at = root.displayIndexOf(id)
        if (at < 0)
            return -1
        let g = -1
        for (let i = 0; i <= at; ++i) {
            if (root.rows[i].header)
                g++
        }
        return g
    }

    function firstIdInGroup(g) {
        let seen = -1
        for (let i = 0; i < root.rows.length; ++i) {
            if (root.rows[i].header) {
                seen++
                continue
            }
            if (seen === g)
                return root.rows[i].id
        }
        return ""
    }

    function ensureVisible() {
        const at = root.displayIndexOf(root.selectedId)
        if (at >= 0 && list.height > 0)
            list.positionViewAtIndex(at, ListView.Contain)
    }

    // --------------------------------------------------------------------- kind

    function normalizeKind(kind) {
        const k = kind === undefined || kind === null ? "" : ("" + kind).toLowerCase()
        return k === "arm" || k === "take" || k === "open" ? k : "do"
    }

    function kindWord(kind) {
        if (kind === "arm")
            return qsTr("arm")
        if (kind === "open")
            return qsTr("open")
        if (kind === "take")
            return qsTr("take")
        return qsTr("do")
    }

    // The model carries no per-command icon, so the 20 px icon column reports
    // the kind: the same verb the badge shows. An `icon` field would replace
    // this without touching the row.
    function kindGlyph(kind) {
        if (kind === "arm")
            return "\uE7BA"        // Segoe MDL2 Warning — arming asks a question
        if (kind === "open")
            return "\uE8B7"        // Segoe MDL2 Folder — navigation
        if (kind === "take")
            return "\uE8A5"        // the scene glyph ScenesPanel already uses
        return "\uE768"            // Segoe MDL2 Play — an immediate action
    }

    function kindColor(kind, selected) {
        if (kind === "arm")
            return selected ? Theme.lerp(Theme.warn, Theme.text, 0.55) : Theme.warn
        if (kind === "open")
            return selected ? Theme.muted : Theme.faint
        return selected ? Theme.lerp(Theme.accent, Theme.text, 0.45) : Theme.accent
    }

    // --------------------------------------------------------------- match mark

    // A solid hex for the rich-text wash: the accent at the mockup's 20 %
    // over the panel, flattened once so the mark never depends on what is
    // behind the popup.
    readonly property string markFill: {
        const c = Theme.composite(Theme.accentSoft, Theme.panelFill)
        return "#" + root.hex2(c.r) + root.hex2(c.g) + root.hex2(c.b)
    }

    function hex2(v) {
        const n = Math.round(Math.max(0, Math.min(1, v)) * 255)
        const s = n.toString(16)
        return s.length < 2 ? "0" + s : s
    }

    function escapeHtml(s) {
        return ("" + s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    }

    function highlighted(label) {
        const plain = root.escapeHtml(label)
        const q = field.text.trim()
        if (q === "")
            return plain
        const at = label.toLowerCase().indexOf(q.toLowerCase())
        if (at < 0)
            return plain
        return root.escapeHtml(label.substring(0, at))
                + '<span style="background-color:' + root.markFill + '"><b>'
                + root.escapeHtml(label.substring(at, at + q.length))
                + '</b></span>'
                + root.escapeHtml(label.substring(at + q.length))
    }

    function rowAccessibleName(row) {
        let name = row.label + ", " + root.kindWord(row.kind)
        if (row.shortcut !== "")
            name += ", " + row.shortcut
        return name
    }

    // ------------------------------------------------------------------ geometry

    // The mockup's sizes. Heights have no Theme token (space is the scale, not
    // a control height), so they are named here once.
    readonly property int searchHeight: 48
    readonly property int footerHeight: 34
    readonly property int groupHeight: 24
    readonly property int bodyPad: Theme.space2
    readonly property int minBodyHeight: 96
    readonly property int maxBodyHeight: 420
    readonly property int emptyBodyHeight: 236
    readonly property int armLineHeight: 34

    // Row ink washes from the chrome page: selection accent 13 %, hover white
    // 4 %. Selection is the bar plus the wash, never the bar alone.
    readonly property color selectedFill: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.13)
    readonly property color hoverFill: Qt.rgba(1, 1, 1, 0.04)

    // Height of the list content, headers included; the armed row grows in
    // place (the mockup's armline sits under the row it belongs to).
    readonly property int bodyContentHeight: {
        let h = 0
        for (let i = 0; i < root.rows.length; ++i) {
            if (root.rows[i].header) {
                h += root.groupHeight
            } else {
                h += Theme.rowDock
                if (root.rows[i].id === root.armedId)
                    h += root.armLineHeight
            }
        }
        return h
    }

    readonly property string countText: {
        const r = root.resultCount
        const g = root.groupCount
        const rowsPart = r === 1 ? qsTr("1 row") : qsTr("%1 rows").arg(r)
        const groupsPart = g === 1 ? qsTr("1 group") : qsTr("%1 groups").arg(g)
        return rowsPart + " · " + groupsPart
    }

    readonly property var footerHints: root.armedId !== ""
        ? [{ keys: ["Enter"], text: qsTr("start") },
           { keys: ["Esc"], text: qsTr("cancel") }]
        : [{ keys: ["↑", "↓"], text: qsTr("move") },
           { keys: ["Tab"], text: qsTr("group") },
           { keys: ["Enter"], text: qsTr("run") },
           { keys: ["Esc"], text: qsTr("close") }]

    // ---------------------------------------------------------------- popup shell

    parent: Overlay.overlay
    x: parent ? Math.round((parent.width - width) / 2) : 0
    // Near the top, not centred: the eye lands where the window title is, and
    // the list grows downward into space it already has.
    y: parent ? Math.max(Theme.space5, Math.round(parent.height * 0.11)) : 0
    width: parent ? Math.min(640, parent.width - Theme.space6) : 640
    implicitWidth: 640
    implicitHeight: root.searchHeight
                    + (root.rows.length === 0
                       ? root.emptyBodyHeight
                       : Math.max(root.minBodyHeight,
                                  Math.min(root.maxBodyHeight,
                                           root.bodyContentHeight + root.bodyPad * 2)))
                    + root.footerHeight
    height: Math.min(root.implicitHeight,
                     parent ? Math.max(240, parent.height - root.y - Theme.space5)
                            : root.implicitHeight)
    modal: true
    dim: false
    focus: true
    padding: 0
    // Escape is handled by handleKey so it can disarm before it closes; the
    // scrim click still dismisses the palette.
    closePolicy: Popup.CloseOnPressOutside

    onOpened: {
        field.forceActiveFocus()
        root.ensureVisible()
    }

    onClosed: {
        root.disarm()
        field.text = ""
        root.selectedId = ""
    }

    Overlay.modal: Rectangle { color: Theme.scrim }

    background: Item {
        // One static shadow quad (Theme.shadowPopup). No blur pass, no stacked
        // pile: elevation level 1 is a single soft rectangle in the mockup.
        Rectangle {
            x: -Theme.space2
            y: Theme.shadowPopupY
            width: parent.width + Theme.space4
            height: parent.height + Theme.space4
            radius: surface.radius + Theme.space2
            color: Theme.shadowPopup
            opacity: 0.5
            z: -1
        }

        Rectangle {
            id: surface
            anchors.fill: parent
            color: Theme.panelFill
            radius: Theme.radiusPanel
            border.width: Theme.borderWidth
            border.color: Theme.border
        }
    }

    // ------------------------------------------------------------------ content

    contentItem: FocusScope {
        id: content

        Accessible.role: Accessible.Dialog
        Accessible.name: qsTr("Command palette")
        Accessible.description: qsTr("Type to search. Arrow keys move, Return runs, Escape closes.")

        focus: true
        // Fallback for when focus is on the no-results buttons: the field
        // handles its own keys, everything else bubbles here.
        Keys.onPressed: function (event) { root.handleKey(event) }

        Column {
            anchors.fill: parent
            spacing: 0

            // ------------------------------------------------------ search row
            Item {
                id: searchRow

                width: parent.width
                height: root.searchHeight

                Text {
                    id: searchGlyph

                    anchors.left: parent.left
                    anchors.leftMargin: Theme.space4
                    anchors.verticalCenter: parent.verticalCenter
                    text: "\uE721"                      // Segoe MDL2 Search
                    color: field.activeFocus ? Theme.muted : Theme.faint
                    font.family: Theme.iconFont
                    font.pixelSize: Theme.iconLg
                    Accessible.ignored: true
                }

                TextField {
                    id: field

                    objectName: "commandPaletteField"

                    anchors.left: searchGlyph.right
                    anchors.leftMargin: Theme.space3
                    anchors.right: keyHints.left
                    anchors.rightMargin: Theme.space3
                    anchors.verticalCenter: parent.verticalCenter
                    height: parent.height

                    placeholderText: root.placeholderText
                    placeholderTextColor: Theme.faint
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontHeading
                    verticalAlignment: TextInput.AlignVCenter
                    selectionColor: Theme.accentSoft
                    selectedTextColor: Theme.text
                    selectByMouse: true
                    leftPadding: 0
                    rightPadding: 0
                    topPadding: 0
                    bottomPadding: 0

                    // The palette is a launcher, not a form: the field is the
                    // only thing announced, and it says what it searches.
                    Accessible.name: qsTr("Command search")
                    Accessible.description: qsTr("Type to filter scenes, sources, actions and settings.")

                    background: Rectangle { color: "transparent" }

                    Keys.onPressed: function (event) { root.handleKey(event) }

                    onTextChanged: {
                        // A new query starts at the top of its matches and
                        // disarms whatever the old query had armed.
                        root.disarm()
                        root.selectedId = ""
                        root.rebuild()
                    }
                }

                Row {
                    id: keyHints

                    anchors.right: parent.right
                    anchors.rightMargin: Theme.space4
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1 + 1

                    Repeater {
                        // Idle: how the palette was opened. Typing: how to leave.
                        model: field.text.length === 0 ? ["Ctrl", "K"] : ["Esc"]

                        delegate: Rectangle {
                            width: keyLabel.implicitWidth + Theme.space2 * 2
                            height: 18
                            radius: 3
                            color: Theme.bg
                            border.width: Theme.borderWidth
                            border.color: Theme.lineSoft

                            Text {
                                id: keyLabel

                                anchors.centerIn: parent
                                text: modelData
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }
            }

            // ------------------------------------------------------------ body
            Item {
                id: bodyArea

                width: parent.width
                height: Math.max(0, root.height - root.searchHeight - root.footerHeight)

                ListView {
                    id: list

                    objectName: "commandPaletteList"

                    anchors.fill: parent
                    anchors.margins: root.bodyPad
                    visible: root.rows.length > 0
                    clip: true
                    model: root.rows
                    boundsBehavior: Flickable.StopAtBounds
                    // The field keeps the keyboard; the list is a pointer and
                    // wheel target plus the accessibility list.
                    activeFocusOnTab: false
                    Accessible.role: Accessible.List
                    Accessible.name: qsTr("Commands")

                    delegate: Item {
                        id: rowItem

                        required property var modelData

                        readonly property bool isHeader: modelData.header === true
                        readonly property bool isSelected: !isHeader && modelData.id === root.selectedId
                        readonly property bool isArmed: !isHeader && modelData.id === root.armedId
                        readonly property string rowKind: isHeader ? "" : modelData.kind
                        readonly property string rowLabel: isHeader ? modelData.title : modelData.label
                        readonly property string rowShortcut: isHeader ? "" : modelData.shortcut

                        width: list.width
                        height: isHeader ? root.groupHeight
                                         : Theme.rowDock + (isArmed ? root.armLineHeight : 0)
                        Accessible.role: isHeader ? Accessible.StaticText : Accessible.ListItem
                        Accessible.name: isHeader
                                         ? qsTr("%1, %2 commands").arg(rowLabel).arg(modelData.count)
                                         : root.rowAccessibleName(modelData)
                        // Rows are not Tab stops (the field keeps the keyboard,
                        // as the rail's model says), but a screen reader can
                        // still walk them.
                        Accessible.description: isArmed
                                                ? qsTr("Armed. Return starts it, Escape cancels.")
                                                : ""

                        // -------------------------------------------- header
                        Item {
                            width: parent.width
                            height: root.groupHeight
                            visible: rowItem.isHeader

                            Text {
                                anchors.left: parent.left
                                anchors.leftMargin: Theme.space3
                                anchors.verticalCenter: parent.verticalCenter
                                text: rowItem.isHeader ? rowItem.rowLabel.toUpperCase() : ""
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.letterSpacing: 1
                            }

                            Text {
                                anchors.right: parent.right
                                anchors.rightMargin: Theme.space3
                                anchors.verticalCenter: parent.verticalCenter
                                text: rowItem.isHeader ? String(modelData.count) : ""
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        // ----------------------------------------------- row
                        Rectangle {
                            id: rowFill

                            width: parent.width
                            height: Theme.rowDock
                            radius: Theme.radiusControl
                            visible: !rowItem.isHeader
                            color: rowItem.isSelected ? root.selectedFill
                                   : (rowHover.hovered ? root.hoverFill : "transparent")
                        }

                        // 2 px accent bar, inset 5 px top and bottom (the kit's
                        // selection rule: bar plus wash, not a filled row).
                        Rectangle {
                            x: 0
                            y: 5
                            width: 2
                            height: rowFill.height - 10
                            radius: 2
                            visible: rowItem.isSelected
                            color: Theme.accent
                        }

                        HoverHandler { id: rowHover }

                        RowLayout {
                            anchors.fill: rowFill
                            anchors.leftMargin: Theme.space3
                            anchors.rightMargin: Theme.space3
                            spacing: Theme.space3
                            visible: !rowItem.isHeader

                            // 20 px icon column, as in the mockup.
                            Item {
                                Layout.preferredWidth: 20
                                Layout.preferredHeight: Theme.iconMd
                                Layout.alignment: Qt.AlignVCenter

                                Text {
                                    anchors.centerIn: parent
                                    text: rowItem.isHeader ? "" : root.kindGlyph(rowItem.rowKind)
                                    color: rowItem.isSelected ? Theme.accent : Theme.faint
                                    font.family: Theme.iconFont
                                    font.pixelSize: Theme.iconMd
                                    Accessible.ignored: true
                                }
                            }

                            Text {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignVCenter
                                textFormat: Text.StyledText
                                text: rowItem.isHeader ? "" : root.highlighted(rowItem.rowLabel)
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontBody
                                elide: Text.ElideRight
                                wrapMode: Text.NoWrap
                            }

                            Text {
                                Layout.alignment: Qt.AlignVCenter
                                visible: !rowItem.isHeader
                                text: rowItem.isHeader ? "" : root.kindWord(rowItem.rowKind)
                                color: root.kindColor(rowItem.rowKind, rowItem.isSelected)
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMeta
                            }

                            Rectangle {
                                Layout.alignment: Qt.AlignVCenter
                                visible: rowItem.rowShortcut !== ""
                                width: shortcutLabel.implicitWidth + Theme.space2 * 2
                                height: 18
                                radius: 3
                                color: Theme.bg
                                border.width: Theme.borderWidth
                                border.color: Theme.lineSoft

                                Text {
                                    id: shortcutLabel

                                    anchors.centerIn: parent
                                    text: rowItem.rowShortcut
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                }
                            }
                        }

                        MouseArea {
                            anchors.fill: parent
                            enabled: !rowItem.isHeader
                            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                            onClicked: root.chooseRow(rowItem.modelData)
                        }

                        // --------------------------------------- armed confirm
                        // In place, under the row it belongs to, never a modal:
                        // the second Return is the whole confirmation. The line
                        // states only what the palette knows; the caller's
                        // output detail (path, codec, cost) would need a model
                        // field it does not have yet — see NOTES.md.
                        Item {
                            x: Theme.space3
                            y: Theme.rowDock
                            width: parent.width - Theme.space3 * 2
                            height: root.armLineHeight - Theme.space1
                            visible: rowItem.isArmed

                            Rectangle {
                                anchors.fill: parent
                                radius: Theme.radiusControl
                                color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.07)
                                border.width: Theme.borderWidth
                                border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.38)
                            }

                            Row {
                                anchors.left: parent.left
                                anchors.leftMargin: Theme.space3
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: Theme.space3

                                Rectangle {
                                    width: 6
                                    height: 6
                                    radius: 3
                                    anchors.verticalCenter: parent.verticalCenter
                                    color: Theme.live
                                }

                                Text {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: qsTr("Enter again to start") + " · " + qsTr("Esc to cancel")
                                    color: Theme.lerp(Theme.warn, Theme.text, 0.55)
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                }
                            }
                        }
                    }

                    // Passive scroll thumb: 3 px, no stock scroll bar, no
                    // interaction — the wheel, the arrows and Tab do the work.
                    Rectangle {
                        visible: list.contentHeight > list.height
                        x: list.width - width - 3
                        y: list.visibleArea.yPosition * list.height + 2
                        width: 3
                        height: Math.max(24, list.visibleArea.heightRatio * list.height - 4)
                        radius: 2
                        color: Theme.faint
                        opacity: 0.45
                    }
                }

                // ------------------------------------------------- no results
                Column {
                    id: noResults

                    visible: root.rows.length === 0
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: Math.min(400, parent.width - Theme.space6)
                    y: Math.max(Theme.space4, (parent.height - implicitHeight) * 0.18)
                    spacing: Theme.space3

                    Text {
                        anchors.horizontalCenter: parent.horizontalCenter
                        text: "\uE721"                       // Segoe MDL2 Search
                        color: Theme.faint
                        font.family: Theme.iconFont
                        font.pixelSize: Theme.iconXl
                        opacity: 0.6
                        Accessible.ignored: true
                    }

                    Text {
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        text: field.text === ""
                              ? qsTr("No commands are available")
                              : qsTr("No command matches “%1”").arg(field.text)
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTitle
                        font.weight: Font.DemiBold
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        // A miss is a normal result, never an error colour, and
                        // it says what the index can actually answer.
                        text: qsTr("Commands are matched by name and by the dock they belong to. "
                                   + "Try a scene, a source, an action or a settings page — "
                                   + "“encoder” finds Output · Encoder.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        lineHeight: 16
                        lineHeightMode: Text.FixedHeight
                        wrapMode: Text.WordWrap
                    }

                    Row {
                        anchors.horizontalCenter: parent.horizontalCenter
                        spacing: Theme.space2

                        FerrousButton {
                            visible: field.text !== ""
                            text: qsTr("Clear search")
                            accent: true
                            compact: true
                            activeFocusOnTab: true
                            Accessible.name: qsTr("Clear search")
                            onClicked: root.clearQuery()
                        }

                        FerrousButton {
                            text: qsTr("Close")
                            compact: true
                            activeFocusOnTab: true
                            Accessible.name: qsTr("Close the command palette")
                            onClicked: root.close()
                        }
                    }
                }
            }

            // ---------------------------------------------------------- footer
            Item {
                id: footer

                width: parent.width
                height: root.footerHeight

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: Theme.space4
                    anchors.rightMargin: Theme.space4
                    spacing: Theme.space4

                    Repeater {
                        model: root.footerHints

                        delegate: Row {
                            property var hint: modelData

                            Layout.alignment: Qt.AlignVCenter
                            spacing: Theme.space1 + 1

                            Repeater {
                                model: hint.keys

                                delegate: Rectangle {
                                    width: hintKey.implicitWidth + Theme.space2 * 2
                                    height: 18
                                    radius: 3
                                    color: Theme.bg
                                    border.width: Theme.borderWidth
                                    border.color: Theme.lineSoft

                                    Text {
                                        id: hintKey

                                        anchors.centerIn: parent
                                        text: modelData
                                        color: Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                    }
                                }
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: hint.text
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                            }
                        }
                    }

                    Item { Layout.fillWidth: true }

                    Text {
                        Layout.alignment: Qt.AlignVCenter
                        text: root.countText
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }
                }
            }
        }
    }
}
