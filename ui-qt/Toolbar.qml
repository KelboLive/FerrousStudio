import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

// App bar (docs/mockups/ui-studio-v4.html "appbar", 44 px): the FERROUS wordmark, the
// collection and profile chips, the command-palette entry, fps and dropped-frame chips, the REC
// chip (a Record button while idle) and the single trailing "..." key, which opens the View menu
// (panels, appearance, layout, stream, About).
//
// There is no theme control here any more. Theme and glass level live in View -> Appearance
// (AppearancePopover); keys 1, 2 and 3 still switch theme from anywhere. The engine state chip
// moved to the status bar, which already carried it, and Stream start/stop moved to the
// "..." menu (the Controls dock owns the session actions).
//
// Every number is real or absent: fps and dropped frames come from the stats sample and show a
// dash until there is one (never a 0), and a collection or profile name the store has not
// reported is not drawn.
Rectangle {
    id: root

    // Kept for the Main.qml binding; the bar no longer shows the scene (the scene chip is not
    // in the approved bar). The command palette switches scenes.
    property string sceneName: "Main Scene"
    property real measuredFps: 0
    property bool nativeFallback: false
    property bool browserOpen: false
    property bool soundboardOpen: false
    property bool tiktokOpen: false
    property bool tiktokChatOpen: false
    property bool vst3Open: false
    property bool filtersOpen: false
    property bool multiviewOpen: false
    property bool verticalOpen: false
    property bool linkOpen: false
    property bool diagnosticsMode: false

    signal nativeFallbackToggled(bool value)
    signal diagnosticsModeToggled(bool value)
    signal browserToggleRequested()
    signal soundboardToggleRequested()
    signal tiktokToggleRequested()
    signal tiktokChatToggleRequested()
    signal vst3ToggleRequested()
    signal filtersToggleRequested()
    signal multiviewToggleRequested()
    signal verticalToggleRequested()
    signal linkToggleRequested()
    signal menuOpenChanged(bool open)
    signal saveLayoutRequested()
    signal restoreLayoutRequested()
    signal resetLayoutRequested()
    signal setupRequested()
    signal settingsRequested()
    signal obsImportRequested()
    signal preflightRequested()
    signal diagnosticsRequested()
    signal aboutRequested()
    // KDDW keyboard route (Ctrl+W / Ctrl+Shift+W in Main.qml). The menu items
    // make the shortcut discoverable; the title-bar X stays mouse-only in 2.5.1.
    signal closeDockRequested()
    signal floatDockRequested()
    signal paletteRequested()

    // View -> Appearance is open (Main.qml adds it to the airspace guards).
    readonly property bool appearanceOpen: appearance.opened

    function openAppearance() {
        appearance.open()
    }

    function closeAppearance() {
        appearance.close()
    }

    function openViewMenu() {
        viewMenu.open()
    }

    function closeViewMenu() {
        viewMenu.close()
    }

    // Park keyboard focus on a visible toolbar control (used after a dock is
    // closed from the keyboard).
    function focusViewButton() {
        viewButton.forceActiveFocus(Qt.TabFocusReason)
        return viewButton.visualFocus
    }

    // --verify a11y cases: focus a theme segment through the keyboard reason and report the
    // 2 px focus ring. `index`: 0 Graphite, 1 Studio Glass, 2 Broadcast. The segments are the
    // same FerrousButtons inside FerrousSegmented as before, now inside the Appearance popover,
    // so the popover must be open (openAppearance()) one tick before these are called.
    function themeButtons() {
        return appearance.themeButtons()
    }

    function focusThemeButton(index) {
        return appearance.focusTheme(index)
    }

    function themeButtonRingWidth(index) {
        return appearance.ringWidth(index)
    }

    implicitHeight: Theme.scaled(44)
    // Mockup `.appbar` (ui-studio-v4.html:40): `background:var(--shell)` — the
    // #070912 shell between bg and panel, one step darker than the panels.
    // Studio Glass keeps its 72 % chrome film (two stacked films would erase
    // the blobs); high contrast stays black.
    color: Theme.highContrast ? "#000000"
                              : (Theme.glassy ? Theme.chrome : Theme.mockShell)
    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("App bar")

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 1
        // .appbar `border-bottom:1px solid var(--line)` — the full line, not
        // the softened lineSoft hairline.
        color: Theme.border
    }

    // Context chip: "Collection  Streaming". A readout, not a button: the name is the value.
    component ContextChip: Rectangle {
        id: ctx

        property string kind: ""
        property string value: ""

        implicitWidth: Math.min(Theme.scaled(220), ctxRow.implicitWidth + Theme.scaled(18))   // .ctx padding: 4px 9px
        implicitHeight: Theme.scaled(24)
        radius: Theme.pill(height)
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.border

        Accessible.role: Accessible.StaticText
        Accessible.name: ctx.kind + " " + ctx.value

        Row {
            id: ctxRow
            anchors.centerIn: parent
            spacing: Theme.space2

            Text {
                text: ctx.kind
                // .ctx{color:var(--muted)} — the kind is the secondary half.
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                anchors.verticalCenter: parent.verticalCenter
            }

            Text {
                text: ctx.value
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
                elide: Text.ElideRight
                width: Math.min(implicitWidth, Theme.scaled(150))
                anchors.verticalCenter: parent.verticalCenter
            }
        }
    }

    // Number chip (fps, dropped): mono, 999 radius, neutral unless `warn` (needs a decision).
    component NumberChip: Rectangle {
        id: num

        property string label: ""
        property string tooltip: ""
        property bool warn: false

        implicitWidth: numText.implicitWidth + Theme.scaled(16)   // .chip padding: 3px 8px
        implicitHeight: Theme.scaled(22)
        radius: Theme.pill(height)
        color: num.warn ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.12) : "transparent"
        border.width: Theme.borderWidth
        border.color: num.warn ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.5)
                               : Theme.border

        HoverHandler { id: numHover }

        Accessible.role: Accessible.StaticText
        Accessible.name: num.label
        Accessible.description: num.tooltip

        Text {
            id: numText
            anchors.centerIn: parent
            text: num.label
            color: num.warn ? Theme.warn : Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.DemiBold
            // .chip{font:600 10px;letter-spacing:.05em}
            font.letterSpacing: 0.5
        }

        ToolTip.visible: num.tooltip !== "" && numHover.hovered
        ToolTip.text: num.tooltip
        ToolTip.delay: 500
    }

    // The command-palette entry: a field-shaped button, 250 px, "Ctrl+K" key hint on the right.
    // Not a TextField: typing happens in the palette, so the bar never holds a second editor.
    // Mockup `.cmdk` (ui-studio-v4.html:45): 250 x 29, radius 6, `#05070d` well fill, 1 px --line.
    component CommandEntry: Item {
        id: entry

        signal activated()

        implicitHeight: Theme.scaled(29)
        activeFocusOnTab: true
        Accessible.role: Accessible.Button
        Accessible.name: qsTr("Command palette")
        Accessible.description: qsTr("Search commands, scenes and sources. Shortcut Control K.")
        Accessible.onPressAction: entry.activated()
        Keys.onReturnPressed: entry.activated()
        Keys.onEnterPressed: entry.activated()
        Keys.onSpacePressed: entry.activated()

        HoverHandler { id: entryHover }
        TapHandler { onTapped: entry.activated() }

        Rectangle {
            anchors.fill: parent
            radius: Theme.radius6
            color: entryHover.hovered
                   ? Theme.lerp(Theme.mockWell, Qt.rgba(1, 1, 1, 1), 0.045)
                   : Theme.mockWell
            border.width: entry.activeFocus ? Theme.focusWidth : Theme.borderWidth
            border.color: entry.activeFocus ? Theme.focusRing : Theme.border
        }

        Text {
            id: entryLens
            anchors.left: parent.left
            anchors.leftMargin: Theme.space3
            anchors.verticalCenter: parent.verticalCenter
            text: "\uE721"
            color: Theme.faint
            font.family: Theme.iconFont
            font.pixelSize: Theme.iconSm
            Accessible.ignored: true
        }

        Text {
            anchors.left: entryLens.right
            anchors.leftMargin: Theme.space3
            anchors.right: kbd.visible ? kbd.left : parent.right
            anchors.rightMargin: Theme.space3
            anchors.verticalCenter: parent.verticalCenter
            text: qsTr("Commands, scenes, sources")
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            elide: Text.ElideRight
            Accessible.ignored: true
        }

        Rectangle {
            id: kbd
            visible: entry.width >= Theme.scaled(190)
            anchors.right: parent.right
            anchors.rightMargin: Theme.space3
            anchors.verticalCenter: parent.verticalCenter
            width: kbdText.implicitWidth + Theme.scaled(10)   // .cmdk kbd padding: 2px 5px
            height: Theme.scaled(17)
            radius: Theme.radius3
            color: "transparent"
            border.width: Theme.borderWidth
            border.color: Theme.border
            Accessible.ignored: true

            Text {
                id: kbdText
                anchors.centerIn: parent
                text: "Ctrl+K"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
            }
        }
    }

    AppearancePopover {
        id: appearance
        parent: viewButton
        x: viewButton.width - width
        y: viewButton.height + Theme.space1
        onDismissed: viewButton.forceActiveFocus(Qt.BacktabFocusReason)
    }

    // Statistics for the two number chips. -1 = no data.
    readonly property real fpsValue: statsBridge.engineFps >= 0 ? statsBridge.engineFps
                                     : (sharedPreview.active && sharedPreview.fps > 0.5
                                        ? sharedPreview.fps : -1)
    readonly property real droppedValue: statsBridge.encoderDroppedFrames

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space4
        spacing: Theme.space3

        Text {
            text: "FERROUS"
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            font.weight: Font.Bold
            font.letterSpacing: 2
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Ferrous Studio")
        }

        ContextChip {
            visible: engineBridge.collectionName !== "" && root.width >= Theme.scaled(900)
            kind: qsTr("Collection")
            value: engineBridge.collectionName
        }

        ContextChip {
            visible: engineBridge.profileName !== "" && root.width >= Theme.scaled(1080)
            kind: qsTr("Profile")
            value: engineBridge.profileName
        }

        Item { Layout.fillWidth: true }

        CommandEntry {
            Layout.preferredWidth: Theme.scaled(250)
            Layout.minimumWidth: Theme.scaled(120)
            Layout.fillWidth: false
            onActivated: root.paletteRequested()
        }

        NumberChip {
            label: root.fpsValue >= 0 ? root.fpsValue.toFixed(1) + " fps" : "— fps"
            tooltip: statsBridge.engineFps >= 0
                     ? qsTr("Engine frames per second from the latest stats sample")
                     : (root.fpsValue >= 0 ? qsTr("Preview frames per second")
                                           : qsTr("No data: the engine has not reported a sample"))
        }

        NumberChip {
            label: root.droppedValue >= 0 ? Math.round(root.droppedValue) + qsTr(" dropped")
                                          : "— dropped"
            warn: root.droppedValue > 0
            tooltip: root.droppedValue >= 0 ? qsTr("Encoder dropped frames since the engine started")
                                            : qsTr("No data: the engine has not reported a sample")
        }

        // Session pair (P1): streaming is a headline action, not a menu depth.
        // The ghost key sits beside Record; the Controls dock is titled Session,
        // so the key, the tab and the menu group finally agree. Hidden on narrow
        // windows — the palette and the Session dock still carry it.
        FerrousButton {
            id: streamButton
            readonly property bool live: controlsBridge.stream.state === "running"
            readonly property bool pending: controlsBridge.stream.pending
            visible: root.width >= Theme.scaled(980)
            implicitHeight: Theme.controlMd
            ghost: true
            enabled: controlsBridge.available && !pending
            Accessible.name: live ? qsTr("End stream")
                           : pending ? qsTr("Stream is starting")
                                     : qsTr("Start stream")
            contentItem: Row {
                spacing: Theme.space2 + Theme.space1

                Rectangle {
                    width: 5
                    height: 5
                    radius: Theme.pill(height)
                    anchors.verticalCenter: parent.verticalCenter
                    color: streamButton.live ? Theme.mockLive : Theme.accent2
                }

                Text {
                    text: streamButton.live ? qsTr("End stream")
                          : streamButton.pending ? qsTr("Starting…")
                                                 : qsTr("Start stream")
                    color: (streamButton.live || streamButton.pending) ? Theme.text
                                                                       : Theme.accent2
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    font.weight: Font.DemiBold
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
            onClicked: live ? controlsBridge.stopStream() : controlsBridge.startStream("{}")
            ToolTip.visible: hovered
            ToolTip.text: live ? qsTr("Stop the live stream")
                               : qsTr("Go live. Replay buffer and virtual camera live in the Session dock.")
            ToolTip.delay: 400
        }

        // REC: the red chip while recording (click stops it); a plain Record button otherwise.
        FerrousButton {
            id: recButton
            readonly property bool live: controlsBridge.record.state === "running"
            text: live ? "● REC " + controlsBridge.record.elapsedText
                  : controlsBridge.record.pending ? qsTr("Starting…")
                                                  : qsTr("Record")
            compact: true
            // The mockup's `.chip.live`: 10 px mono, tracked, on #ff4d6d with no
            // border (ui-studio-v4.html:28,173). Ink stays dark for AA (3.2:1
            // white); radius 999 keeps the pill through both states.
            liveChip: live
            implicitHeight: live ? Theme.controlSm : Theme.controlMd
            font.family: live ? Theme.monoFont : Theme.uiFont
            font.pixelSize: live ? Theme.fontMeta : Theme.fontTable
            font.letterSpacing: live ? 0.5 : 0
            accent: !live
            danger: live
            // Live is the mockup's red pill (radius 999); idle stays a control-radius button.
            radius: live ? Theme.pill(height) : Theme.radiusSm
            // The visible text carries a glyph and a clock; the name is the action in words.
            Accessible.name: live ? qsTr("Stop recording")
                             : controlsBridge.record.pending ? qsTr("Starting recording")
                                                             : qsTr("Record")
            Accessible.description: live ? qsTr("Recording, %1").arg(controlsBridge.record.elapsedText)
                                         : ""
            enabled: controlsBridge.available && !controlsBridge.record.pending
            onClicked: live ? controlsBridge.stopRecord() : controlsBridge.startRecord()
            ToolTip.visible: recordHover.hovered
            ToolTip.text: (controlsBridge.record.summary !== ""
                           ? controlsBridge.record.summary : qsTr("Record idle"))
                          + (controlsBridge.record.path !== ""
                             ? "\n" + controlsBridge.record.path : "")
            ToolTip.delay: 400
            HoverHandler { id: recordHover }
        }

        // The one trailing key of the approved bar ("..."): it opens the whole View menu, which
        // now also carries Layout and Stream. The id stays `viewButton` for the focus hooks.
        // Mockup `.btn.ghost` at 26 px (ui-studio-v4.html:34,174): transparent fill, 1 px line,
        // radius 6.
        FerrousButton {
            id: viewButton
            iconOnly: true
            glyph: "\uE712"
            implicitHeight: Theme.scaled(26)
            implicitWidth: Theme.scaled(26)
            radius: Theme.radius6
            ghost: true
            Accessible.name: qsTr("View and more")
            Accessible.description: qsTr("View menu: panels, layout, appearance, stream")
            ToolTip.visible: hovered && !viewMenu.opened
            ToolTip.text: qsTr("View, layout and stream")
            ToolTip.delay: 400
            onClicked: viewMenu.opened ? viewMenu.close() : viewMenu.open()
        }

        FerrousMenu {
            id: viewMenu
            parent: viewButton
            x: viewButton.width - width
            y: viewButton.height + Theme.space1
            width: Theme.scaled(260)
            // Clicking the `⋯` again must close it. KDDW/Qt would otherwise close
            // the popup on the press (outside-press policy) and the click would
            // reopen it on the release: ignore presses on the parent and toggle.
            closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutsideParent

            // Inline disclosure state (owner: no flyout submenus — a nested Menu
            // is a separate native popup on Windows and flashed white before it
            // painted; inline rows cannot).
            property bool panelsOpen: false
            property bool layoutOpen: false
            property bool sessionOpen: false

            FerrousMenuItem {
                text: qsTr("Command palette…")
                hint: "Ctrl+K"
                onTriggered: root.paletteRequested()
            }

            FerrousMenuItem {
                text: qsTr("Appearance…")
                hint: "1 2 3"
                onTriggered: appearanceOpener.start()
            }

            FerrousMenuRule { }

            // Grouped sections (owner pick): the flat 20-row wall became 8 rows.
            // Each section expands in place; every handler, signal and binding
            // below is the same as the flat menu.
            FerrousMenuItem {
                text: qsTr("Panels")
                disclosure: true
                expanded: viewMenu.panelsOpen
                onClicked: viewMenu.panelsOpen = !viewMenu.panelsOpen
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Browser")
                checkable: true
                checked: root.browserOpen
                onTriggered: root.browserToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Soundboard")
                checkable: true
                checked: root.soundboardOpen
                onTriggered: root.soundboardToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("TikTok LIVE")
                checkable: true
                checked: root.tiktokOpen
                onTriggered: root.tiktokToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("TikTok LIVE Chat")
                checkable: true
                checked: root.tiktokChatOpen
                onTriggered: root.tiktokChatToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("VST3 plugins")
                checkable: true
                checked: root.vst3Open
                onTriggered: root.vst3ToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Filters")
                checkable: true
                checked: root.filtersOpen
                onTriggered: root.filtersToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Multiview / projectors")
                checkable: true
                checked: root.multiviewOpen
                onTriggered: root.multiviewToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Vertical canvas")
                checkable: true
                checked: root.verticalOpen
                onTriggered: root.verticalToggleRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Ferrous Link")
                checkable: true
                checked: root.linkOpen
                onTriggered: root.linkToggleRequested()
            }

            // KDDW 2.5.1 title-bar buttons are Rectangle+MouseArea (no Tab
            // stop), so the dock commands live here and on the shortcuts.
            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Close focused dock")
                hint: "Ctrl+W"
                onTriggered: root.closeDockRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.panelsOpen
                leftPadding: Theme.space6
                text: qsTr("Float focused dock")
                hint: "Ctrl+Shift+W"
                onTriggered: root.floatDockRequested()
            }

            FerrousMenuItem {
                text: qsTr("Layout")
                disclosure: true
                expanded: viewMenu.layoutOpen
                onClicked: viewMenu.layoutOpen = !viewMenu.layoutOpen
            }

            FerrousMenuItem {
                visible: viewMenu.layoutOpen
                leftPadding: Theme.space6
                text: qsTr("Save layout")
                onTriggered: root.saveLayoutRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.layoutOpen
                leftPadding: Theme.space6
                text: qsTr("Restore layout")
                onTriggered: root.restoreLayoutRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.layoutOpen
                leftPadding: Theme.space6
                text: qsTr("Reset to default")
                onTriggered: root.resetLayoutRequested()
            }

            FerrousMenuItem {
                text: qsTr("Session")
                disclosure: true
                expanded: viewMenu.sessionOpen
                onClicked: viewMenu.sessionOpen = !viewMenu.sessionOpen
            }

            // The stream is armed from the Controls dock; this is the same
            // call, kept reachable from the bar. Disabled rows say why.
            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: controlsBridge.stream.state === "running" ? qsTr("End stream")
                      : controlsBridge.stream.pending ? qsTr("Stream is starting…")
                      : !controlsBridge.available ? qsTr("Start stream (engine not ready)")
                                                  : qsTr("Start stream")
                enabled: controlsBridge.available && !controlsBridge.stream.pending
                onTriggered: controlsBridge.stream.state === "running"
                             ? controlsBridge.stopStream()
                             : controlsBridge.startStream("{}")
            }

            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: qsTr("Save diagnostics…")
                onTriggered: root.diagnosticsRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: qsTr("Diagnostics overlay")
                hint: "Ctrl+Shift+D"
                checkable: true
                checked: root.diagnosticsMode
                onTriggered: root.diagnosticsModeToggled(checked)
            }

            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: qsTr("Native child preview (fallback)")
                checkable: true
                checked: root.nativeFallback
                onTriggered: root.nativeFallbackToggled(checked)
            }

            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: qsTr("Setup & Benchmark…")
                onTriggered: root.setupRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: qsTr("Pre-flight checks…")
                onTriggered: root.preflightRequested()
            }

            FerrousMenuItem {
                visible: viewMenu.sessionOpen
                leftPadding: Theme.space6
                text: qsTr("Import from OBS…")
                onTriggered: root.obsImportRequested()
            }

            FerrousMenuRule { }

            FerrousMenuItem {
                text: qsTr("Settings…")
                hint: "Ctrl+,"
                onTriggered: root.settingsRequested()
            }

            // Identity and licences. The dialog never checks for updates.
            FerrousMenuItem {
                text: qsTr("About Ferrous Studio…")
                onTriggered: root.aboutRequested()
            }

            onOpened: root.menuOpenChanged(true)
            onClosed: root.menuOpenChanged(false)
        }

        // The Menu closes on the same tick that its item fires, and a Popup opened inside that
        // tick can be dismissed by the Menu's own outside-press handling. One zero-delay
        // single shot lets the Menu finish closing first. It runs once per click, never idle.
        Timer {
            id: appearanceOpener
            interval: 0
            repeat: false
            onTriggered: appearance.open()
        }
    }
}
