import QtQuick
import QtQuick.Controls
import FerrousShell 1.0

// The `⋯` View menu (owner pass).
//
// A plain Popup, not a Qt Quick Controls Menu, for three reasons the owner hit:
//   * a Menu's content is a list view: a row with `visible: false` still holds
//     its slot, so collapsing a section left blank bands in the plate;
//   * activating a MenuItem dismisses the Menu, so a disclosure row closed the
//     menu instead of expanding it;
//   * a nested Menu is a separate native popup on Windows and flashed white
//     before it painted.
// Here the content is a Column in the same window: hidden rows take no space,
// disclosure rows toggle in place, and the whole menu is one plate. Actions
// close the popup; disclosure rows do not.
//
// `host` is the Toolbar root: rows call its existing signals and read its
// state, so this file owns no product logic.
Popup {
    id: menu

    property var host: null

    // Inline disclosure state.
    property bool panelsOpen: false
    property bool layoutOpen: false
    property bool sessionOpen: false

    // Keyboard cursor over the visible rows (Up/Down/Home/End; Enter activates,
    // Right/Left expand/collapse a disclosure). Kept as the row object so the
    // inline disclosures can add/remove rows without renumbering anything.
    property var activeRow: null

    function navRows() {
        const rows = []
        for (let i = 0; i < keyColumn.children.length; ++i) {
            const child = keyColumn.children[i]
            if (child && child.navRow === true && child.visible)
                rows.push(child)
        }
        return rows
    }

    function navStep(delta) {
        const rows = navRows()
        if (rows.length === 0) {
            activeRow = null
            return
        }
        let at = rows.indexOf(activeRow)
        if (at < 0) {
            activeRow = delta > 0 ? rows[0] : rows[rows.length - 1]
            return
        }
        at = Math.max(0, Math.min(rows.length - 1, at + delta))
        activeRow = rows[at]
    }

    function navActivate() {
        if (activeRow && activeRow.enabledRow && !activeRow.section)
            activeRow.activated()
    }

    function navExpand(open) {
        if (!activeRow || !activeRow.disclosure || activeRow.expanded === open)
            return
        activeRow.activated()
    }

    // The appearance popover opens from a zero-delay timer in the Toolbar (a
    // popup opened inside the closing popup's own tick can be dismissed by it).
    signal appearanceRequested()

    width: Theme.scaled(260)
    padding: Theme.space2
    // Clicks on the `⋯` itself are the toggle (the parent anchors the popup);
    // anywhere else closes.
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

    onOpened: {
        activeRow = navRows().length > 0 ? navRows()[0] : null
        keyColumn.forceActiveFocus()
    }
    onClosed: activeRow = null

    background: Rectangle {
        color: Theme.popupFill
        radius: Theme.radiusControl
        border.width: Theme.borderWidth
        border.color: Theme.border
    }

    contentItem: Column {
        id: keyColumn
        spacing: 0
        focus: true

        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Down) {
                menu.navStep(1)
                event.accepted = true
            } else if (event.key === Qt.Key_Up) {
                menu.navStep(-1)
                event.accepted = true
            } else if (event.key === Qt.Key_Home) {
                const rows = menu.navRows()
                if (rows.length > 0)
                    menu.activeRow = rows[0]
                event.accepted = true
            } else if (event.key === Qt.Key_End) {
                const rows = menu.navRows()
                if (rows.length > 0)
                    menu.activeRow = rows[rows.length - 1]
                event.accepted = true
            } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                menu.navActivate()
                event.accepted = true
            } else if (event.key === Qt.Key_Right) {
                menu.navExpand(true)
                event.accepted = true
            } else if (event.key === Qt.Key_Left) {
                menu.navExpand(false)
                event.accepted = true
            }
        }

        // ---- a menu row ----------------------------------------------------
        component MenuRow: Item {
            id: row

            property bool navRow: true
            property bool active: menu.activeRow === row
            property string text: ""
            property string hint: ""
            property bool nested: false
            property bool checkable: false
            property bool checked: false
            property bool disclosure: false
            property bool expanded: false
            property bool enabledRow: true
            property bool section: false

            signal activated()

            implicitWidth: menu.width - menu.padding * 2
            implicitHeight: row.section ? Theme.scaled(22) : Theme.scaled(30)
            opacity: row.enabledRow ? 1 : Theme.disabledOpacity

            Rectangle {
                anchors.fill: parent
                radius: Theme.radius6
                color: ((rowHover.hovered || row.active) && !row.section && row.enabledRow)
                       ? Theme.accentSoft : "transparent"
            }

            Icon {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                visible: row.checkable && row.checked
                name: "check"
                size: Theme.iconSm
                color: Theme.accent
                tinted: true
            }

            Text {
                id: label
                anchors.left: parent.left
                anchors.leftMargin: row.checkable
                                    ? Theme.space3 + Math.max(Theme.space5, Theme.iconSm) + Theme.space3
                                    : (row.nested ? Theme.space6 : Theme.space3)
                anchors.right: trailing.left
                anchors.rightMargin: Theme.space2
                anchors.verticalCenter: parent.verticalCenter
                text: row.text
                color: row.section ? Theme.faint
                                   : !row.enabledRow ? Theme.faint : Theme.text
                font.family: row.section ? Theme.monoFont : Theme.uiFont
                font.pixelSize: row.section ? Theme.fontMicro : Theme.fontBody
                font.weight: row.section ? Font.DemiBold : Font.Normal
                font.capitalization: row.section ? Font.AllUppercase : Font.MixedCase
                font.letterSpacing: row.section ? 0.9 : 0
                elide: Text.ElideRight
            }

            Item {
                id: trailing
                anchors.right: parent.right
                anchors.rightMargin: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                width: Math.max(hintText.implicitWidth, chevron.width)
                height: parent.height

                Text {
                    id: hintText
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    visible: row.hint !== "" && !row.disclosure
                    text: row.hint
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                }

                Icon {
                    id: chevron
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    visible: row.disclosure
                    name: row.expanded ? "chevron-down" : "chevron-right"
                    size: Theme.iconSm
                    color: rowHover.hovered ? Theme.text : Theme.faint
                    tinted: true
                }
            }

            HoverHandler {
                id: rowHover
                onHoveredChanged: {
                    if (hovered)
                        menu.activeRow = row
                }
            }

            MouseArea {
                anchors.fill: parent
                enabled: !row.section && row.enabledRow
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                onClicked: row.activated()
            }

            Accessible.role: row.section ? Accessible.StaticText
                          : row.disclosure ? Accessible.Button
                          : row.checkable ? Accessible.CheckBox : Accessible.Button
            Accessible.name: row.text
            Accessible.checkable: row.checkable
            Accessible.checked: row.checked
            Accessible.onPressAction: if (row.enabledRow && !row.section) row.activated()
        }

        component MenuRule: Rectangle {
            implicitHeight: Theme.dividerWidth
            implicitWidth: menu.width - menu.padding * 2
            color: Theme.border
        }

        MenuRow {
            text: qsTr("Command palette…")
            hint: "Ctrl+K"
            onActivated: { menu.close(); menu.host.paletteRequested() }
        }

        MenuRow {
            text: qsTr("Appearance…")
            hint: "1 2 3"
            onActivated: { menu.close(); menu.appearanceRequested() }
        }

        MenuRow {
            text: qsTr("Paste image as source")
            onActivated: { menu.close(); ShellActions.pasteImage() }
        }

        MenuRule { }

        MenuRow {
            text: qsTr("Panels")
            disclosure: true
            expanded: menu.panelsOpen
            onActivated: menu.panelsOpen = !menu.panelsOpen
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Browser")
            checkable: true
            checked: menu.host !== null && menu.host.browserOpen
            onActivated: { menu.close(); menu.host.browserToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Soundboard")
            checkable: true
            checked: menu.host !== null && menu.host.soundboardOpen
            onActivated: { menu.close(); menu.host.soundboardToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("TikTok LIVE")
            checkable: true
            checked: menu.host !== null && menu.host.tiktokOpen
            onActivated: { menu.close(); menu.host.tiktokToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("TikTok LIVE Chat")
            checkable: true
            checked: menu.host !== null && menu.host.tiktokChatOpen
            onActivated: { menu.close(); menu.host.tiktokChatToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("VST3 plugins")
            checkable: true
            checked: menu.host !== null && menu.host.vst3Open
            onActivated: { menu.close(); menu.host.vst3ToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Filters")
            checkable: true
            checked: menu.host !== null && menu.host.filtersOpen
            onActivated: { menu.close(); menu.host.filtersToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Multiview / projectors")
            checkable: true
            checked: menu.host !== null && menu.host.multiviewOpen
            onActivated: { menu.close(); menu.host.multiviewToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Vertical canvas")
            checkable: true
            checked: menu.host !== null && menu.host.verticalOpen
            onActivated: { menu.close(); menu.host.verticalToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Ferrous Link")
            checkable: true
            checked: menu.host !== null && menu.host.linkOpen
            onActivated: { menu.close(); menu.host.linkToggleRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Close focused dock")
            hint: "Ctrl+W"
            onActivated: { menu.close(); menu.host.closeDockRequested() }
        }

        MenuRow {
            visible: menu.panelsOpen
            nested: true
            text: qsTr("Float focused dock")
            hint: "Ctrl+Shift+W"
            onActivated: { menu.close(); menu.host.floatDockRequested() }
        }

        MenuRow {
            text: qsTr("Layout")
            disclosure: true
            expanded: menu.layoutOpen
            onActivated: menu.layoutOpen = !menu.layoutOpen
        }

        MenuRow {
            visible: menu.layoutOpen
            nested: true
            text: qsTr("Save layout")
            onActivated: { menu.close(); menu.host.saveLayoutRequested() }
        }

        MenuRow {
            visible: menu.layoutOpen
            nested: true
            text: qsTr("Restore layout")
            onActivated: { menu.close(); menu.host.restoreLayoutRequested() }
        }

        MenuRow {
            visible: menu.layoutOpen
            nested: true
            text: qsTr("Reset to default")
            onActivated: { menu.close(); menu.host.resetLayoutRequested() }
        }

        MenuRow {
            text: qsTr("Session")
            disclosure: true
            expanded: menu.sessionOpen
            onActivated: menu.sessionOpen = !menu.sessionOpen
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: controlsBridge.stream.state === "running" ? qsTr("End stream")
                  : controlsBridge.stream.pending ? qsTr("Stream is starting…")
                  : !controlsBridge.available ? qsTr("Start stream (engine not ready)")
                                              : qsTr("Start stream")
            enabledRow: controlsBridge.available && !controlsBridge.stream.pending
            onActivated: {
                menu.close()
                controlsBridge.stream.state === "running" ? controlsBridge.stopStream()
                                                          : controlsBridge.startStream("{}")
            }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Save diagnostics…")
            onActivated: { menu.close(); menu.host.diagnosticsRequested() }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Report a problem…")
            onActivated: { menu.close(); ShellActions.reportProblem() }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Diagnostics overlay")
            hint: "Ctrl+Shift+D"
            checkable: true
            checked: menu.host !== null && menu.host.diagnosticsMode
            onActivated: { menu.close(); menu.host.diagnosticsModeToggled(menu.host.diagnosticsMode ? false : true) }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Native child preview (fallback)")
            checkable: true
            checked: menu.host !== null && menu.host.nativeFallback
            onActivated: { menu.close(); menu.host.nativeFallbackToggled(menu.host.nativeFallback ? false : true) }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Setup & Benchmark…")
            onActivated: { menu.close(); menu.host.setupRequested() }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Pre-flight checks…")
            onActivated: { menu.close(); menu.host.preflightRequested() }
        }

        MenuRow {
            visible: menu.sessionOpen
            nested: true
            text: qsTr("Import from OBS…")
            onActivated: { menu.close(); menu.host.obsImportRequested() }
        }

        MenuRow {
            text: qsTr("Close to tray")
            checkable: true
            checked: trayBridge.closeToTray
            enabledRow: trayBridge.available
            onActivated: {
                if (trayBridge.available)
                    trayBridge.closeToTray = !trayBridge.closeToTray
            }
        }

        MenuRule { }

        MenuRow {
            text: qsTr("Settings…")
            hint: "Ctrl+,"
            onActivated: { menu.close(); menu.host.settingsRequested() }
        }

        MenuRow {
            text: qsTr("About Ferrous Studio…")
            onActivated: { menu.close(); menu.host.aboutRequested() }
        }
    }
}
