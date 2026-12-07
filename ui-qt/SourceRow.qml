import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Shapes

// One row in the Sources list, on the dock's single column grid
// (docs/mockups/ui-studio-v4.html and ui-vertical-studio.html):
//
//   indent 12 | glyph / group chevron 12 | name (fill, elided)
//   | meta 46 tabular, right | lock slot 12 | eye 12
//
// 30 px rows with no gap between them, one 12 px step of indent per group level
// (the row, not the panel, owns the leading inset). The eye calls
// ferrous_source_set_visible, the lock calls ferrous_source_set_locked, and a
// drag on the row body reorders it with ferrous_source_move; a locked row does
// not reorder but stays selectable, so it can be unlocked, and its filters and
// Properties still open. Clicking selects, double-click renames, Ctrl+click
// builds the multi-selection Group selected acts on, right-click asks the panel
// for the row menu.
//
// The eye is the MDL2 eye in muted/faint, never the accent: in Broadcast six
// saturated red eyes drowned the tally light (docs/UI-REFRESH.md §3.9), and the
// icon sheet says icons never carry a colour of their own (ui-chrome.html §05).
// The lock is the sheet's stroked key, not an MDL2 character, and it shares the
// 24 viewBox / 1.7 stroke / round caps of every other glyph in that set.
//
// A row that is hidden - itself, or through a group - fades as a block, the
// mockup's `.row.dim > *`; the selection fill behind it keeps its strength so
// the selected row can still be found.
Item {
    id: row

    property real sourceId: -1
    property string label: ""
    property string kindLabel: ""
    property bool sourceVisible: true
    property bool locked: false
    property bool selected: false
    // Keyboard focus ring flag (current item + list active focus).
    property bool keyboardCurrent: false
    property int rowIndex: 0
    property int rowCount: 0
    property real dragOffset: 0
    property int rowHeight: Theme.rowDock
    // Row state fact: "" (nothing), "TEST" for a synthetic kind, "opening", or the engine error.
    // The row paints it in the 46 px meta column (see metaText/metaColor).
    property string stateText: ""
    property string stateTone: ""
    property string stateDetail: ""
    // Group tree (EngineBridge row fields).
    property int depth: 0
    property bool isGroup: false
    property int childCount: 0
    property bool collapsed: false
    // false when the item or any ancestor is hidden; `sourceVisible` stays the item's own flag.
    property bool effectiveVisible: true
    // Drag feedback from the panel: "into" rings a group row, "above"/"below" draw the insertion
    // line on a plain row, "" nothing.
    property string dropHint: ""
    // Part of a multi-selection (Ctrl+click) without being the current row.
    property bool multiSelected: false

    // --------------------------------------------------------------- the grid
    // The mockup's row grid (ui-studio-v4.html:71-79): 15 px icon column, name,
    // meta, eye; 6 px gaps, 6 px side padding, 26 px rows. Each group level
    // indents 15 px (`.row.child{padding-left:21px}` minus the row's own 6).
    readonly property real indent: row.depth * 15
    // Width of everything left of the name: the row's 6 px inset, the indent,
    // the 15 px icon column and the 6 px gap.
    readonly property real leadWidth: 6 + row.indent + 15 + 6
    // Width of the lock slot and the eye, with their 6 px gaps; the click target stops before the lock.
    readonly property real tailWidth: Theme.iconDense + 6 + Theme.iconDense + 6
    // Where the row body (name + meta) starts. A group's leading slot is the chevron and is its
    // own target; a member's is a decorative glyph, so a click on it selects the row.
    readonly property real bodyInset: row.isGroup ? row.leadWidth : (6 + row.indent)
    // The fixed meta column: 46 px, the mockup's tabular column.
    readonly property int metaWidth: 46
    readonly property bool dimmed: row.sourceVisible && !row.effectiveVisible
    readonly property bool faded: !row.sourceVisible || row.dimmed

    // Kind mark for the leading slot (MDL2, the shell's one icon face). Capture kinds share the
    // monitor, a camera the camera, audio the microphone, a browser the globe, Ferrous Link the
    // link; anything else gets the generic source glyph the panel's empty state also uses. The
    // full kind label stays in the accessible name and in the meta column.
    function kindGlyphFor(kind) {
        const text = String(kind).toLowerCase()
        if (text.indexOf("video") >= 0 || text.indexOf("camera") >= 0)
            return "\uE722"                 // MDL2: Camera
        if (text.indexOf("audio") >= 0 || text.indexOf("microphone") >= 0)
            return "\uE720"                 // MDL2: Microphone
        if (text.indexOf("browser") >= 0)
            return "\uE774"                 // MDL2: Globe
        if (text.indexOf("link") >= 0)
            return "\uE71B"                 // MDL2: Link
        if (text.indexOf("display") >= 0 || text.indexOf("window") >= 0
                || text.indexOf("game") >= 0 || text.indexOf("scene") >= 0
                || text.indexOf("clone") >= 0 || text.indexOf("capture") >= 0)
            return "\uE7F4"                 // MDL2: TVMonitor
        return "\uE8B7"                     // the generic source glyph
    }
    readonly property string kindGlyph: row.kindGlyphFor(row.kindLabel)

    // Owner readability pass: one hue per source kind so the tree scans by
    // colour, instead of every 12 px glyph dissolving into the text at the same
    // weight. Tokens only — no invented palette.
    readonly property color kindColor: {
        const text = String(row.kindLabel).toLowerCase()
        if (text.indexOf("audio") >= 0 || text.indexOf("microphone") >= 0)
            return Theme.mockGood
        if (text.indexOf("video") >= 0 || text.indexOf("camera") >= 0)
            return Theme.mockWarn
        if (text.indexOf("browser") >= 0)
            return Theme.accent
        if (text.indexOf("link") >= 0)
            return Theme.accent2
        if (text.indexOf("display") >= 0 || text.indexOf("window") >= 0
                || text.indexOf("game") >= 0 || text.indexOf("scene") >= 0
                || text.indexOf("clone") >= 0 || text.indexOf("capture") >= 0)
            return Theme.accent2
        return Theme.muted
    }
    // The 46 px column holds one short fact, so a kind is its first word
    // ("Display Capture" -> "Display", "Video Capture Device" -> "Video").
    readonly property string kindShort: {
        const text = String(row.kindLabel)
        return text === "" ? "" : text.split(" ")[0]
    }

    // The meta column: the engine's own state wins, then the row's own visibility (the mockup's
    // "hidden"), then a group's member count (the mockup's "3"). A kind is shown only when the
    // name does not already say it — "Display · Display" was noise, not information.
    readonly property string metaText: {
        if (row.stateText !== "")
            return row.stateText
        if (!row.sourceVisible)
            return qsTr("hidden")
        if (row.isGroup)
            return row.childCount > 0 ? String(row.childCount) : qsTr("group")
        return row.kindShort !== ""
               && row.label.toLowerCase().indexOf(row.kindShort.toLowerCase()) < 0
               ? row.kindShort : ""
    }
    // The state tone paints the meta (the same rule the old chip used); a plain fact stays the
    // mockup's faint `.meta` (:76).
    readonly property color metaColor: {
        if (row.stateText === "")
            return Theme.faint
        if (row.stateTone === "synthetic")
            return Theme.accent
        if (row.stateTone === "error")
            return Theme.warn
        return Theme.muted
    }

    implicitHeight: Theme.scaled(26)
    z: dragOffset !== 0 ? 100 : 0

    Accessible.role: Accessible.ListItem
    Accessible.name: row.label + (row.kindLabel !== "" ? ", " + row.kindLabel : "")
    Accessible.description: (row.sourceVisible ? qsTr("visible") : qsTr("hidden"))
                            + (row.dimmed ? qsTr(", hidden by its group") : "")
                            + (row.locked ? qsTr(", locked") : "")
                            + (row.isGroup
                               ? (row.collapsed ? qsTr(", group, collapsed") : qsTr(", group, expanded"))
                                 + qsTr(", %n item(s)", "", row.childCount)
                               : "")
                            + (row.depth > 0 ? qsTr(", level %1").arg(row.depth + 1) : "")
    Accessible.selected: row.selected

    signal clicked()
    signal doubleClicked()
    signal visibilityToggled()
    signal lockToggled()
    signal dragCommitted(int from, int to)
    // The row under the dragged one changed (to === from: nothing to drop on).
    signal dragPreview(int from, int to)
    signal collapseToggled()
    signal contextRequested(real x, real y)
    // Ctrl+click: add/remove this row from the multi-selection.
    signal toggleSelected()

    HoverHandler { id: hover }

    transform: Translate { y: row.dragOffset }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radius6
        color: row.selected ? Theme.accentSoft
                            : (row.multiSelected ? Theme.hover
                                                 : (hover.hovered ? Theme.hover : "transparent"))
        // Focus ring (current row) and the drop-into ring share the border; a drop target is never
        // the dragged row, so they cannot collide.
        border.width: (row.keyboardCurrent || row.dropHint === "into") ? Theme.focusWidth : 0
        border.color: row.dropHint === "into" ? Theme.accent : Theme.text
        opacity: row.dragOffset !== 0 ? 0.85 : 1
        Behavior on color { ColorAnimation { duration: Theme.animMs } }

        Rectangle {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: Theme.focusWidth
            radius: 1
            visible: row.selected
            color: Theme.accent
        }

        // Insertion line for a drop between rows.
        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: row.dropHint === "above" ? parent.top : undefined
            anchors.bottom: row.dropHint === "below" ? parent.bottom : undefined
            height: Theme.focusWidth
            visible: row.dropHint === "above" || row.dropHint === "below"
            color: Theme.accent
        }
    }

    RowLayout {
        id: content
        anchors.fill: parent
        anchors.leftMargin: row.leadWidth
        anchors.rightMargin: 6                     // .row padding: 0 6px
        spacing: 6                                 // .row gap: 6px
        // The mockup's `.row.dim > *`: one fade for the whole content block, not a colour per
        // part. Background, focus ring and insertion line are outside this item, so a faded row
        // still shows its selection and its drop target.
        opacity: row.faded ? Theme.disabledOpacity : 1

        // Leading slot: the group chevron (its own click target) or the kind glyph.
        Item {
            id: glyphSlot
            Layout.preferredWidth: Theme.iconDense
            Layout.minimumWidth: Theme.iconDense
            Layout.maximumWidth: Theme.iconDense
            Layout.fillHeight: true

            Text {
                anchors.centerIn: parent
                visible: row.isGroup
                // E76C ChevronRight / E70D ChevronDown from Segoe MDL2 Assets.
                text: row.collapsed ? "\uE76C" : "\uE70D"
                color: Theme.muted
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconDense
                Accessible.ignored: true
            }

            Text {
                anchors.centerIn: parent
                visible: !row.isGroup
                text: row.kindGlyph
                color: row.kindColor
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconDense
                Accessible.ignored: true
            }

            MouseArea {
                anchors.fill: parent
                enabled: row.isGroup
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.ignored: !row.isGroup
                Accessible.name: row.collapsed ? qsTr("Expand %1").arg(row.label)
                                               : qsTr("Collapse %1").arg(row.label)
                onClicked: row.collapseToggled()
            }
        }

        Text {
            id: nameLabel
            Layout.fillWidth: true
            text: row.label
            elide: Text.ElideRight
            // `.row` inherits the body ink (no per-state colour in the mockup);
            // selection is the wash + the 2 px accent edge.
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            font.weight: Font.Normal
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        // The fixed meta column. Monospace is the mockup's tabular figure: digits cannot move.
        // An empty meta collapses the whole column (a hidden item is skipped by
        // RowLayout), so a name is never elided to reserve space for nothing.
        Text {
            id: stateLabel
            visible: row.metaText !== ""
            Layout.preferredWidth: row.metaWidth
            Layout.minimumWidth: row.metaWidth
            Layout.maximumWidth: row.metaWidth
            Layout.alignment: Qt.AlignVCenter
            horizontalAlignment: Text.AlignRight
            text: row.metaText
            elide: Text.ElideRight
            color: row.metaColor
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            // The engine's own refusal/error text, when there is one.
            ToolTip.visible: stateHover.hovered && row.stateDetail !== ""
            ToolTip.text: row.stateDetail
            HoverHandler { id: stateHover }
        }

        // Lock slot: the kit's key, drawn as a stroke (ui-chrome.html §05: 24 viewBox, 1.7,
        // round cap and join, fill none) so it matches the rest of the icon vocabulary instead of
        // being an MDL2 character. The slot is always there; the key itself is only painted when
        // the row is locked, or while the pointer is over the slot, so a free row keeps the
        // mockup's empty 12 px column.
        Item {
            id: lockKey
            Layout.preferredWidth: Theme.iconDense
            Layout.minimumWidth: Theme.iconDense
            Layout.maximumWidth: Theme.iconDense
            Layout.fillHeight: true

            Shape {
                anchors.centerIn: parent
                // The sheet's 24 x 24 viewBox, drawn at 12 px. The path keeps the sheet's 1.7
                // stroke, so the key lands on a 0.85 px stroke (the sheet: the stroke does not get
                // thicker at 12 px to fake weight).
                width: 24
                height: 24
                // Drawn at iconDense (14 px at 100 %): the sheet's 24-unit geometry
                // while following the text-size slider.
                scale: Theme.iconDense / 24
                opacity: row.locked || lockHover.hovered ? 1 : 0

                ShapePath {
                    fillColor: "transparent"
                    // .row .lock{color:#5d6779}, .lock.on{color:#9db4ff} (:80-81).
                    strokeColor: row.locked ? Theme.lockOn : Theme.lockOff
                    strokeWidth: 1.7
                    capStyle: ShapePath.RoundCap
                    joinStyle: ShapePath.RoundJoin
                    PathSvg {
                        // Shackle + body of the sheet's `lock`, in its own coordinates.
                        path: "M8.5 10.5V8a3.5 3.5 0 017 0v2.5 "
                              + "M7 10.5h10a2 2 0 012 2v5.5a2 2 0 01-2 2H7a2 2 0 01-2-2v-5.5a2 2 0 012-2z"
                    }
                }
            }

            HoverHandler { id: lockHover }

            ToolTip.visible: lockHover.hovered
            ToolTip.delay: 400
            ToolTip.text: row.locked ? qsTr("Unlock %1").arg(row.label)
                                     : qsTr("Lock %1").arg(row.label)

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: row.locked ? qsTr("Unlock %1").arg(row.label)
                                            : qsTr("Lock %1").arg(row.label)
                onClicked: row.lockToggled()
            }
        }

        // Eye / visibility toggle, in its own click target. MDL2 View/Hide at the same 12 px as
        // the lock slot. Owner pass: 14 px (it was a 12 px glyph that dissolved),
        // a hover lift to the row ink, and a visible 16 px hit target.
        Item {
            id: eyeSlot
            Layout.preferredWidth: Theme.iconDense
            Layout.minimumWidth: Theme.iconDense
            Layout.maximumWidth: Theme.iconDense
            Layout.fillHeight: true

            HoverHandler { id: eyeHover }

            Text {
                anchors.centerIn: parent
                // E7B3 "View" / E7B4 "Hide" from Segoe MDL2 Assets.
                text: row.sourceVisible ? "\uE7B3" : "\uE7B4"
                // Visible = the mockup's accent2; hidden = its #3f4859 slash-eye;
                // hovering either says "this is the control".
                color: eyeHover.hovered ? Theme.text
                       : row.sourceVisible ? Theme.accent2 : Theme.mockTrOff
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconDense
                // Decorative: the name lives on the click target below.
                Accessible.ignored: true
            }

            MouseArea {
                anchors.fill: parent
                anchors.margins: -Theme.space1
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: row.sourceVisible ? qsTr("Hide %1").arg(row.label)
                                                   : qsTr("Show %1").arg(row.label)
                onClicked: row.visibilityToggled()
            }
        }
    }

    // Click target: the name and meta columns. The group chevron and the lock/eye slots are their
    // own targets, so a click there never fights the row's select. `bodyInset` and `tailWidth` are
    // the grid's own numbers, so the target cannot drift from the layout.
    MouseArea {
        id: body
        anchors.fill: parent
        anchors.leftMargin: row.bodyInset
        anchors.rightMargin: row.tailWidth
        cursorShape: Qt.PointingHandCursor
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        onClicked: function (mouse) {
            if (mouse.button === Qt.RightButton)
                row.contextRequested(mouse.x + row.bodyInset, mouse.y)
            else if (mouse.modifiers & Qt.ControlModifier)
                row.toggleSelected()
            else
                row.clicked()
        }
        onDoubleClicked: function (mouse) {
            if (mouse.button === Qt.LeftButton)
                row.doubleClicked()
        }
    }

    // Drag: the row body is the handle (the mockup has no grip column). The handler stays on the
    // row so it also spans the name and the meta; it takes the exclusive grab from the click
    // MouseArea once the pointer passes the drag threshold, and the MouseArea's click is then
    // cancelled rather than fired. `target` is a throwaway anchor: without it the handler would
    // also move the delegate, which the list owns.
    DragHandler {
        id: drag
        // A locked source does not reorder (ferrous_source_set_locked). The row stays selectable
        // so it can be unlocked, and so its filters and Properties still open.
        enabled: !row.locked
        target: dragAnchor
        acceptedButtons: Qt.LeftButton
        xAxis.enabled: false
        yAxis.enabled: true
        onTranslationChanged: {
            if (active) {
                row.dragOffset = translation.y
                const delta = Math.round(row.dragOffset / row.rowHeight)
                row.dragPreview(row.rowIndex,
                                Math.max(0, Math.min(row.rowCount - 1, row.rowIndex + delta)))
            }
        }
        onActiveChanged: {
            if (active) {
                row.dragOffset = 0
                return
            }
            const delta = Math.round(row.dragOffset / row.rowHeight)
            row.dragOffset = 0
            row.dragPreview(row.rowIndex, row.rowIndex)
            if (delta === 0)
                return
            const to = Math.max(0, Math.min(row.rowCount - 1, row.rowIndex + delta))
            if (to !== row.rowIndex)
                row.dragCommitted(row.rowIndex, to)
        }
    }

    Item {
        id: dragAnchor
        visible: false
        width: 0
        height: 0
    }
}
