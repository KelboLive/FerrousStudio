import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Command palette (docs/mockups/ui-chrome.html "Command palette"): 640 px, 48 px search row,
// 30 px result rows under 24 px group headers, 34 px footer with the key hints and the count.
//
// The palette owns no actions. Main.qml hands it `entries` when it opens (so the scene and
// source lists are the live ones) and acts on `chosen(entry)`:
//
//   { kind: "command" | "scene" | "source",
//     key:  stable id, used for Recent,
//     label, detail (right-hand quiet text), glyph (Segoe MDL2),
//     shortcut (display only), enabled, reason (why it is disabled) }
//
// Rules from the kit: a disabled row says why (its `reason` replaces the detail), a number is
// never invented (the footer count is the filtered length), and nothing animates on its own.
// Keyboard: type to filter, Up/Down move (headers are skipped), Return runs, Escape closes,
// Home/End jump. Recent is session-only: it is not persisted, so nothing is written to disk.
Popup {
    id: pal

    property var entries: []
    property var recent: []          // keys, newest first, max 4
    readonly property int maxRecent: 4
    property string query: ""
    // Flat rows: { header: true, label, count } or { header: false, entry }.
    property var rows: []
    property int selected: -1        // index into rows; always a non-header row or -1
    readonly property int resultCount: {
        let n = 0
        for (let i = 0; i < rows.length; ++i)
            if (!rows[i].header)
                n += 1
        return n
    }

    signal chosen(var entry)

    function openPalette() {
        pal.query = ""
        field.text = ""
        pal.rebuild()
        pal.open()
    }

    // --- filtering -------------------------------------------------------------------------
    function score(label, q) {
        const l = label.toLowerCase()
        if (q === "")
            return 1
        const at = l.indexOf(q)
        if (at === 0)
            return 4
        if (at > 0 && (l[at - 1] === " " || l[at - 1] === "-" || l[at - 1] === "/"))
            return 3
        if (at > 0)
            return 2
        // Subsequence: every letter of q in order ("ssd" -> "Save diagnostics").
        let from = 0
        for (let i = 0; i < q.length; ++i) {
            from = l.indexOf(q[i], from)
            if (from < 0)
                return 0
            from += 1
        }
        return 1
    }

    function rebuild() {
        const q = pal.query.trim().toLowerCase()
        const groups = [
            { kind: "command", label: qsTr("COMMANDS") },
            { kind: "scene", label: qsTr("SCENES") },
            { kind: "source", label: qsTr("SOURCES") }
        ]
        const out = []
        if (q === "" && pal.recent.length > 0) {
            const recents = []
            for (let r = 0; r < pal.recent.length; ++r) {
                for (let e = 0; e < pal.entries.length; ++e) {
                    if (pal.entries[e].key === pal.recent[r]) {
                        recents.push(pal.entries[e])
                        break
                    }
                }
            }
            if (recents.length > 0) {
                out.push({ header: true, label: qsTr("RECENT"), count: recents.length })
                for (let i = 0; i < recents.length; ++i)
                    out.push({ header: false, entry: recents[i] })
            }
        }
        for (let g = 0; g < groups.length; ++g) {
            const hits = []
            for (let e = 0; e < pal.entries.length; ++e) {
                const entry = pal.entries[e]
                if (entry.kind !== groups[g].kind)
                    continue
                const s = pal.score(entry.label, q)
                if (s > 0)
                    hits.push({ s: s, entry: entry, order: e })
            }
            if (hits.length === 0)
                continue
            hits.sort(function (a, b) { return b.s - a.s || a.order - b.order })
            out.push({ header: true, label: groups[g].label, count: hits.length })
            for (let i = 0; i < hits.length; ++i)
                out.push({ header: false, entry: hits[i].entry })
        }
        pal.rows = out
        pal.selected = pal.step(-1, 1)
    }

    // Next selectable row from `from` in direction `dir`, wrapping; -1 when there is none.
    function step(from, dir) {
        const n = pal.rows.length
        if (n === 0)
            return -1
        let i = from
        for (let k = 0; k < n; ++k) {
            i = (i + dir + n) % n
            if (!pal.rows[i].header)
                return i
        }
        return -1
    }

    function runSelected() {
        if (pal.selected < 0 || pal.selected >= pal.rows.length)
            return
        const entry = pal.rows[pal.selected].entry
        if (entry.enabled === false)
            return
        const next = [entry.key]
        for (let i = 0; i < pal.recent.length && next.length < pal.maxRecent; ++i)
            if (pal.recent[i] !== entry.key)
                next.push(pal.recent[i])
        pal.recent = next
        pal.close()
        pal.chosen(entry)
    }

    // StyledText with the typed letters in the accent. Escaped first: labels carry user names.
    function highlight(label, q) {
        const esc = function (t) {
            return t.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
        }
        const needle = q.trim().toLowerCase()
        if (needle === "")
            return esc(label)
        const at = label.toLowerCase().indexOf(needle)
        if (at < 0)
            return esc(label)
        return esc(label.substring(0, at))
                + "<b><font color=\"" + Theme.accent + "\">"
                + esc(label.substring(at, at + needle.length)) + "</font></b>"
                + esc(label.substring(at + needle.length))
    }

    onQueryChanged: rebuild()
    onEntriesChanged: rebuild()

    parent: Overlay.overlay
    x: parent ? Math.round((parent.width - width) / 2) : 0
    y: parent ? Math.round(parent.height * 0.12) : 0
    width: Math.min(Theme.scaled(640), parent ? parent.width - 48 : Theme.scaled(640))
    padding: 0
    modal: true
    dim: false
    focus: true
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

    Overlay.modal: Rectangle { color: Theme.scrim }

    background: Rectangle {
        color: Theme.modalFill
        radius: Theme.radiusPanel
        border.width: Theme.borderWidth
        border.color: Theme.border
    }

    onOpened: field.forceActiveFocus(Qt.PopupFocusReason)

    contentItem: FocusScope {
        implicitHeight: searchRow.height + 1 + body.height + 1 + footer.height

        Accessible.role: Accessible.Dialog
        Accessible.name: qsTr("Command palette")
        Accessible.description: qsTr("Type to search commands, scenes and sources. Up and Down choose, Return runs, Escape closes.")

        // ---------------------------------------------------------------- search row
        Item {
            id: searchRow
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: Theme.scaled(48)

            Text {
                id: lens
                anchors.left: parent.left
                anchors.leftMargin: Theme.space5 - Theme.space1
                anchors.verticalCenter: parent.verticalCenter
                text: ""
                color: Theme.faint
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconMd
                Accessible.ignored: true
            }

            FerrousField {
                id: field
                anchors.left: lens.right
                anchors.leftMargin: Theme.space3
                anchors.right: escHint.left
                anchors.rightMargin: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                bare: true
                placeholderText: qsTr("Search commands, scenes, sources")
                font.pixelSize: Theme.fontHeading
                onTextChanged: pal.query = text

                Keys.onPressed: function (event) {
                    if (event.key === Qt.Key_Down) {
                        pal.selected = pal.step(pal.selected, 1)
                        event.accepted = true
                    } else if (event.key === Qt.Key_Up) {
                        pal.selected = pal.step(pal.selected, -1)
                        event.accepted = true
                    } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                        pal.runSelected()
                        event.accepted = true
                    }
                }
            }

            Rectangle {
                id: escHint
                anchors.right: parent.right
                anchors.rightMargin: Theme.space4
                anchors.verticalCenter: parent.verticalCenter
                width: escText.implicitWidth + Theme.space3
                height: Theme.scaled(18)
                radius: Theme.radiusBadge
                color: "transparent"
                border.width: Theme.borderWidth
                border.color: Theme.border

                Text {
                    id: escText
                    anchors.centerIn: parent
                    text: "Esc"
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                }
                Accessible.ignored: true
            }
        }

        Rectangle {
            id: ruleTop
            anchors.top: searchRow.bottom
            anchors.left: parent.left
            anchors.right: parent.right
            height: 1
            color: Theme.lineSoft
        }

        // ------------------------------------------------------------------- results
        Item {
            id: body
            anchors.top: ruleTop.bottom
            anchors.left: parent.left
            anchors.right: parent.right
            height: Math.min(Theme.scaled(360), Math.max(Theme.scaled(120), list.contentHeight
                                                          + Theme.space3))

            ListView {
                id: list
                anchors.fill: parent
                anchors.margins: Theme.space3 - Theme.space1
                visible: pal.resultCount > 0
                clip: true
                model: pal.rows
                currentIndex: pal.selected
                boundsBehavior: Flickable.StopAtBounds
                interactive: contentHeight > height
                // Keep the highlighted row in view without animating it.
                onCurrentIndexChanged: if (currentIndex >= 0)
                    positionViewAtIndex(currentIndex, ListView.Contain)

                delegate: Item {
                    id: row
                    required property int index
                    required property var modelData
                    readonly property bool isHeader: modelData.header === true
                    readonly property var entry: isHeader ? null : modelData.entry
                    readonly property bool usable: isHeader || entry.enabled !== false
                    readonly property bool current: !isHeader && index === pal.selected

                    width: ListView.view.width
                    height: isHeader ? Theme.scaled(24) : Theme.rowDock

                    Accessible.role: isHeader ? Accessible.StaticText : Accessible.ListItem
                    Accessible.name: isHeader ? modelData.label
                                              : entry.label + (usable ? ""
                                                                      : ", " + entry.reason)
                    Accessible.selected: current

                    // ----- group header
                    Text {
                        visible: row.isHeader
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space3
                        anchors.verticalCenter: parent.verticalCenter
                        text: row.isHeader ? modelData.label : ""
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 1.2
                    }
                    Text {
                        visible: row.isHeader
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space3
                        anchors.verticalCenter: parent.verticalCenter
                        text: row.isHeader ? String(modelData.count) : ""
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    // ----- result row
                    Rectangle {
                        visible: !row.isHeader
                        anchors.fill: parent
                        radius: Theme.radius6
                        color: row.current ? Theme.accentSoft
                                           : rowHover.hovered && row.usable ? Theme.hover
                                                                            : "transparent"
                        opacity: row.usable ? 1 : Theme.disabledOpacity

                        Rectangle {
                            visible: row.current
                            anchors.left: parent.left
                            anchors.top: parent.top
                            anchors.bottom: parent.bottom
                            anchors.topMargin: Theme.space2
                            anchors.bottomMargin: Theme.space2
                            width: 2
                            radius: 1
                            color: Theme.accent
                        }

                        Text {
                            id: glyphText
                            anchors.left: parent.left
                            anchors.leftMargin: Theme.space3
                            anchors.verticalCenter: parent.verticalCenter
                            width: Theme.scaled(20)
                            horizontalAlignment: Text.AlignHCenter
                            text: row.entry ? row.entry.glyph : ""
                            color: row.current ? Theme.accent : Theme.faint
                            font.family: Theme.iconFont
                            font.pixelSize: Theme.iconMd
                        }

                        Text {
                            anchors.left: glyphText.right
                            anchors.leftMargin: Theme.space3
                            anchors.right: detailText.left
                            anchors.rightMargin: Theme.space3
                            anchors.verticalCenter: parent.verticalCenter
                            textFormat: Text.StyledText
                            text: row.entry ? pal.highlight(row.entry.label, pal.query) : ""
                            color: row.current ? Theme.text : Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontBody
                            elide: Text.ElideRight
                        }

                        Text {
                            id: detailText
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space3
                            anchors.verticalCenter: parent.verticalCenter
                            // A disabled row says why; otherwise the shortcut, else the detail.
                            text: !row.entry ? ""
                                  : !row.usable ? row.entry.reason
                                  : row.entry.shortcut !== "" ? row.entry.shortcut
                                                              : row.entry.detail
                            color: row.usable ? Theme.faint : Theme.warn
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                            elide: Text.ElideRight
                            width: Math.min(implicitWidth, Theme.scaled(220))
                        }

                        HoverHandler { id: rowHover }
                        TapHandler {
                            enabled: row.usable
                            onTapped: {
                                pal.selected = row.index
                                pal.runSelected()
                            }
                        }
                    }
                }
            }

            // Nothing matched: say so and say what to try (kit "no results").
            Column {
                visible: pal.resultCount === 0
                anchors.centerIn: parent
                spacing: Theme.space2
                width: parent.width - Theme.space7

                Text {
                    width: parent.width
                    horizontalAlignment: Text.AlignHCenter
                    text: pal.query.trim() === "" ? qsTr("Nothing to run yet")
                                                  : qsTr("No results for “%1”").arg(pal.query.trim())
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTitle
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                }
                Text {
                    width: parent.width
                    horizontalAlignment: Text.AlignHCenter
                    text: qsTr("Commands, scene names and source names are searched. Try fewer letters.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    wrapMode: Text.WordWrap
                    lineHeight: Theme.leadingTable
                    lineHeightMode: Text.FixedHeight
                }
            }
        }

        Rectangle {
            id: ruleBottom
            anchors.top: body.bottom
            anchors.left: parent.left
            anchors.right: parent.right
            height: 1
            color: Theme.lineSoft
        }

        // -------------------------------------------------------------------- footer
        Item {
            id: footer
            anchors.top: ruleBottom.bottom
            anchors.left: parent.left
            anchors.right: parent.right
            height: Theme.scaled(34)

            Row {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space4
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space4

                Repeater {
                    model: [
                        { k: "↑↓", t: qsTr("move") },
                        { k: "↵", t: qsTr("run") },
                        { k: "Esc", t: qsTr("close") }
                    ]
                    delegate: Row {
                        required property var modelData
                        spacing: Theme.space2
                        Text {
                            text: modelData.k
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                        }
                        Text {
                            text: modelData.t
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }
                    }
                }
            }

            Text {
                anchors.right: parent.right
                anchors.rightMargin: Theme.space4
                anchors.verticalCenter: parent.verticalCenter
                text: pal.resultCount === 1 ? qsTr("1 result")
                                            : qsTr("%1 results").arg(pal.resultCount)
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }
        }
    }
}
