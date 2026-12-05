import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// App bar — docs/mockups/ui-studio-v4.html, at 40 px.
//
// Left: the wordmark, then the two context chips (the current scene and the
// engine state) and the appearance switch. Right: the command field (Ctrl+K),
// the compositor fps chip, the dropped-frames chip, the two output tally keys
// and one overflow menu that holds View + Layout.
//
// Rules this file encodes (docs/mockups/README.md, ui-switches.html):
//   * an output is armed with a tally key, never a switch: 34 x 30, it fills
//     with its own colour (red = on air) and has no knob. Record and Stream are
//     the two outputs a streamer starts from here;
//   * keyboard focus is a 2 px accent ring on the command field and a 2 px
//     text/accentInk ring on the keys (FerrousButton draws the rest);
//   * hover is +8 % surface / hoverBorder, press is pressedSurface and a
//     darker fill — no geometry moves, nothing loops;
//   * a disabled key sits at 40 % and its tooltip says why.
//
// Height: 40 px. docs/UI-REFRESH.md §5 said "do not change the 54 px toolbar";
// that line predates the mockups and the wave-2 brief that sets the app bar to
// 40 px with a 12.5 px wordmark and 9.5 px chips. Both sizes are rounded onto
// the integer type ramp (wordmark Theme.fontTitle = 13, chips Theme.fontMeta =
// 10) because Qt 6.8.3 drops a fractional font.pixelSize silently.
//
// The chip breakpoints are measured, not decorative: the wordmark hides below
// 1020 px (the 150 % capture is 911 px wide), and the fps and dropped chips
// below 1220 px, because otherwise the keys would slide under the overflow
// button (docs/UI-REFRESH.md §6.1: nothing clips at 1440 or 1100).
Rectangle {
    id: root

    // ------------------------------------------------------------ public API
    // Unchanged: Main.qml binds every one of these (Main.qml:1068-1083).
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
    // KDDW keyboard route (Ctrl+W / Ctrl+Shift+W in Main.qml). The menu items
    // make the shortcut discoverable; the title-bar X stays mouse-only in 2.5.1.
    signal closeDockRequested()
    signal floatDockRequested()

    // New in this wave: the app bar's command field. The palette overlay is its
    // own component (wave 2); until Main.qml connects this signal the field
    // emits and nothing opens — see docs/wip/w2/NOTES.md.
    signal commandsRequested()

    // The bar's own height, so the host can place anything that hangs under it
    // (the toast currently uses a hard-coded 66 = 54 + 12 in Main.qml:701).
    readonly property int appBarHeight: 40

    // The dropped chip reads the running output's own counter, never a guess.
    readonly property int skippedFrames: controlsBridge.stream.state === "running"
                                         ? controlsBridge.stream.framesSkipped
                                         : (controlsBridge.record.state === "running"
                                            ? controlsBridge.record.framesSkipped : 0)

    function openViewMenu() {
        viewMenu.open()
    }

    function closeViewMenu() {
        viewMenu.close()
    }

    // Park keyboard focus on a visible toolbar control (used after a dock is
    // closed from the keyboard). The overflow button is the one control that is
    // always on screen, at every width.
    function focusViewButton() {
        viewButton.forceActiveFocus(Qt.TabFocusReason)
        return viewButton.visualFocus
    }

    // --verify a11y cases: focus a theme segment through the keyboard reason
    // and report the 2 px focus ring. `index`: 0 Graphite, 1 Studio Glass,
    // 2 Broadcast. The segments are FerrousButtons inside FerrousSegmented, so
    // .visualFocus and .background.border.width still answer.
    function themeButtons() {
        return [themeSwitch.buttonAt(0), themeSwitch.buttonAt(1), themeSwitch.buttonAt(2)]
    }

    function focusThemeButton(index) {
        const buttons = themeButtons()
        const button = buttons[Math.max(0, Math.min(buttons.length - 1, index))]
        button.forceActiveFocus(Qt.TabFocusReason)
        return button.visualFocus
    }

    function themeButtonRingWidth(index) {
        const buttons = themeButtons()
        const button = buttons[Math.max(0, Math.min(buttons.length - 1, index))]
        // The focus ring moved off the background border onto its own overlay (focus lane), so read the
        // control's ring width rather than a border that is now 0. Verify cases 340-342 depend on this.
        return button.focusRingWidth !== undefined ? button.focusRingWidth
                                                   : button.background.border.width
    }

    // ------------------------------------------------------------ components
    // One 24 px pill. Mono text at 10 px (the mockup's 9.5 dp chip rounded onto
    // the ramp); a dot only when the value has a state colour.
    component Chip: Rectangle {
        id: chip

        property string text: ""
        property color ink: Theme.muted
        property color dotColor: "transparent"
        property string tooltip: ""

        implicitWidth: chipRow.implicitWidth + Theme.space4
        implicitHeight: Theme.controlSm
        radius: Theme.pill(height)
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.border

        HoverHandler { id: chipHover }

        Row {
            id: chipRow
            anchors.centerIn: parent
            spacing: Theme.space2

            Rectangle {
                visible: chip.dotColor.a > 0
                width: 6
                height: 6
                radius: 3
                color: chip.dotColor
                anchors.verticalCenter: parent.verticalCenter
            }

            Text {
                text: chip.text
                color: chip.ink
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
                anchors.verticalCenter: parent.verticalCenter
            }
        }

        Accessible.role: Accessible.StaticText
        Accessible.name: chip.text

        ToolTip.visible: chip.tooltip !== "" && chipHover.hovered
        ToolTip.text: chip.tooltip
        ToolTip.delay: 500
    }

    // A context chip: quiet label + a value in the reading size. It is a
    // readout, not a button — the dock that owns the value is the control.
    component ContextChip: Rectangle {
        id: ctx

        property string label: ""
        property string value: ""
        property color dotColor: "transparent"
        property string tooltip: ""
        // Elide budget for the value, so a long scene name cannot push the bar.
        property real valueWidth: 120

        implicitWidth: ctxRow.implicitWidth + Theme.space4
        implicitHeight: Theme.controlSm
        radius: Theme.pill(height)
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.border

        HoverHandler { id: ctxHover }

        Row {
            id: ctxRow
            anchors.centerIn: parent
            spacing: Theme.space2

            Rectangle {
                visible: ctx.dotColor.a > 0
                width: 6
                height: 6
                radius: 3
                color: ctx.dotColor
                anchors.verticalCenter: parent.verticalCenter
            }

            Text {
                text: ctx.label
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                anchors.verticalCenter: parent.verticalCenter
            }

            Text {
                visible: ctx.value !== ""
                text: ctx.value
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.weight: Font.DemiBold
                elide: Text.ElideRight
                width: Math.min(implicitWidth, ctx.valueWidth)
                anchors.verticalCenter: parent.verticalCenter
            }
        }

        Accessible.role: Accessible.StaticText
        Accessible.name: ctx.label + " " + ctx.value

        ToolTip.visible: ctx.tooltip !== "" && ctxHover.hovered
        ToolTip.text: ctx.tooltip
        ToolTip.delay: 500
    }

    // The Ctrl+K cap. 9 px mono is the floor: it is a key hint, not a value.
    component Kbd: Rectangle {
        id: kbd

        property string label: ""

        implicitWidth: kbdText.implicitWidth + Theme.space2 * 2
        implicitHeight: 18
        radius: Theme.radiusXs
        color: "transparent"
        border.width: Theme.borderWidth
        border.color: Theme.border

        Text {
            id: kbdText
            anchors.centerIn: parent
            text: kbd.label
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }
    }

    // 34 x 30 tally key (ui-switches.html A, ui-kit.html tally). Armed fills
    // with the output's colour; pending is a 1 px warn edge, disabled is 40 %.
    // Dark ink on the red: white on Theme.rec is 3.9:1, accentInk is 5.2:1.
    component TallyKey: Button {
        id: key

        property bool armed: false
        property bool pending: false

        hoverEnabled: true
        padding: 0
        implicitWidth: 34
        implicitHeight: 30
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMeta
        font.weight: Font.DemiBold
        font.letterSpacing: 0.5
        opacity: enabled ? 1.0 : Theme.disabledOpacity

        HoverHandler { id: keyHover; enabled: key.enabled }

        contentItem: Text {
            text: key.text
            font: key.font
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
            // Room for the 2 px key-cap rule that sits on the bottom edge.
            bottomPadding: 2
            color: {
                if (!key.enabled)
                    return Theme.disabledText
                if (key.armed)
                    return Theme.accentInk
                if (key.visualFocus)
                    return Theme.text
                return (keyHover.hovered || key.down) ? Theme.text : Theme.muted
            }
            Behavior on color { ColorAnimation { duration: Theme.animMs } }
        }

        background: Rectangle {
            radius: Theme.radiusSm
            color: {
                if (!key.enabled)
                    return Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.40)
                if (key.armed) {
                    if (key.down)
                        return Qt.darker(Theme.rec, 1.18)
                    if (keyHover.hovered)
                        return Qt.lighter(Theme.rec, 1.10)
                    return Theme.rec
                }
                if (key.down)
                    return Theme.pressed
                if (keyHover.hovered)
                    return Theme.hover
                return Theme.surface
            }
            border.width: key.visualFocus ? Theme.focusWidth : Theme.borderWidth
            border.color: {
                if (!key.enabled)
                    return key.pending
                            ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.40)
                            : Qt.rgba(Theme.border.r, Theme.border.g, Theme.border.b, 0.40)
                if (key.visualFocus)
                    return key.armed ? Theme.accentInk : Theme.text
                if (key.armed)
                    return "transparent"
                if (key.pending)
                    return Theme.warn
                return keyHover.hovered ? Theme.hoverBorder : Theme.border
            }
            Behavior on color { ColorAnimation { duration: Theme.animMs } }

            // The key-cap rule: 2 px, inset 6 px, 4 px up (kit `tally::after`).
            Rectangle {
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 4
                width: parent.width - 12
                height: 2
                radius: 1
                color: !key.enabled ? "transparent"
                     : key.armed ? Qt.rgba(0, 0, 0, 0.30) : Theme.lineSoft
            }
        }
    }

    // Menus share one frame and one type size; the host palette (Main.qml:54)
    // supplies the row ink.
    component MenuFrame: Rectangle {
        color: Theme.popupFill
        radius: Theme.radiusControl
        border.width: Theme.borderWidth
        border.color: Theme.border
    }

    // ------------------------------------------------------------ geometry
    implicitHeight: appBarHeight
    color: Theme.chrome

    // The bar is one landmark: a screen reader entering it hears where it is
    // before it hears the first chip. The children keep their own names.
    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("App bar")

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 1
        color: Theme.border
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space4
        spacing: Theme.space3

        // ---- wordmark -----------------------------------------------------
        // 12.5 px on the mockup, Theme.fontTitle (13) here: integer only, and
        // that token is documented as "toolbar product name". Hidden below
        // 1020 px (the 150 % capture is 911 px wide): the brand is the first
        // thing to give, the two context chips and the keys are not.
        Text {
            id: wordmark
            visible: root.width >= 1020
            text: qsTr("FERROUS")
            color: Theme.muted
            font.family: Theme.displayFont
            font.pixelSize: Theme.fontTitle
            font.weight: Font.DemiBold
            font.letterSpacing: 2
            Layout.alignment: Qt.AlignVCenter
            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("Ferrous Studio")
        }

        // ---- context: the current scene --------------------------------
        ContextChip {
            id: sceneChip
            label: qsTr("Scene")
            value: root.sceneName
            tooltip: qsTr("Current scene. The Scenes dock changes it.")
        }

        // ---- context: engine state ------------------------------------
        // The binding (and the three-fact tooltip) the old status chip had.
        // The value is the renderer kind, using the same rule as
        // enginebridge.cpp:4762-4769 — never a second, invented vocabulary.
        ContextChip {
            id: engineChip
            label: engineBridge.ready ? qsTr("Ready")
                   : engineBridge.loaded ? qsTr("Starting")
                                         : qsTr("No engine")
            value: !engineBridge.ready ? ""
                   : engineBridge.renderer.indexOf("GPU") === 0 ? "GPU"
                   : engineBridge.renderer.indexOf("CPU") === 0 ? "CPU" : ""
            dotColor: engineBridge.ready ? Theme.ok
                      : engineBridge.loaded ? Theme.warn
                                            : Theme.faint
            valueWidth: 44
            tooltip: engineBridge.status
                     + (engineBridge.detail !== "" ? "\n" + engineBridge.detail : "")
                     + (engineBridge.ready
                        ? "\n" + engineBridge.sceneCount
                          + (engineBridge.sceneCount === 1 ? qsTr(" scene") : qsTr(" scenes"))
                        : "")
        }

        // ---- appearance ------------------------------------------------
        // Kept in the bar, not moved into the overflow: the --verify a11y cases
        // focus each segment and read its ring (Main.qml:4866-4912, 6236).
        FerrousSegmented {
            id: themeSwitch
            // The segments keep their measured widths: a 2 px focus ring on a
            // compressed "Broadcast" would clip its own label.
            Layout.minimumWidth: implicitWidth
            segmentHeight: Theme.controlSm
            model: [
                { label: qsTr("Graphite"), width: 72,
                  accessibleName: qsTr("Graphite theme") },
                { label: qsTr("Studio Glass"), width: 92,
                  accessibleName: qsTr("Studio Glass theme") },
                { label: qsTr("Broadcast"), width: 78,
                  accessibleName: qsTr("Broadcast theme") }
            ]
            currentIndex: Theme.style === Theme.Style.Glass ? 1
                          : Theme.style === Theme.Style.Broadcast ? 2 : 0
            onActivated: function (index) {
                Theme.style = index === 0 ? Theme.Style.Graphite
                            : index === 1 ? Theme.Style.Glass
                                          : Theme.Style.Broadcast
            }
        }

        // Glass level (S/L/F): a second segmented control, Studio Glass only
        // and only when there is room for it.
        FerrousSegmented {
            visible: Theme.style === Theme.Style.Glass && root.width >= 1240
            Layout.minimumWidth: implicitWidth
            segmentHeight: Theme.controlSm
            model: [
                { label: "S", width: 24, accessibleName: qsTr("Glass: solid panels") },
                { label: "L", width: 24, accessibleName: qsTr("Glass: light") },
                { label: "F", width: 24, accessibleName: qsTr("Glass: full") }
            ]
            currentIndex: Theme.glassLevel
            onActivated: function (index) { Theme.glassLevel = index }
        }

        Item { Layout.fillWidth: true }

        // ---- command field --------------------------------------------
        // A field-shaped button, not a live TextField: the query belongs to the
        // palette overlay. It emits and waits for the host (NOTES.md).
        Button {
            id: commandButton

            implicitWidth: 250
            implicitHeight: Theme.controlMd
            Layout.minimumWidth: 170
            Layout.preferredWidth: 250
            leftPadding: Theme.space3
            rightPadding: Theme.space3
            topPadding: 0
            bottomPadding: 0
            hoverEnabled: true
            activeFocusOnTab: true
            text: ""

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("Commands")
            Accessible.description: qsTr("Search commands, scenes and sources. Ctrl+K.")

            onClicked: root.commandsRequested()

            HoverHandler { id: commandHover }

            contentItem: RowLayout {
                spacing: Theme.space3

                Text {
                    text: "\uE721"
                    color: Theme.faint
                    font.family: Theme.iconFont
                    font.pixelSize: Theme.iconSm
                    Layout.alignment: Qt.AlignVCenter
                }

                Text {
                    Layout.fillWidth: true
                    text: qsTr("Commands, scenes, sources")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    elide: Text.ElideRight
                    verticalAlignment: Text.AlignVCenter
                }

                Kbd {
                    label: qsTr("Ctrl+K")
                    Layout.alignment: Qt.AlignVCenter
                }
            }

            // 2 px accent ring, keyboard only (Button.visualFocus is false when
            // the field was clicked). The ring is the background's own border,
            // so focus never moves the layout.
            background: Rectangle {
                color: commandHover.hovered ? Theme.hover : Theme.surface
                radius: Theme.radiusControl
                border.width: commandButton.visualFocus ? Theme.focusWidth : Theme.borderWidth
                border.color: commandButton.visualFocus ? Theme.accent
                              : commandHover.hovered ? Theme.hoverBorder : Theme.border
                Behavior on color { ColorAnimation { duration: Theme.animMs } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
            }
        }

        // ---- compositor readout ---------------------------------------
        Chip {
            id: fpsChip
            visible: root.width >= 1220
            text: root.measuredFps > 0 ? root.measuredFps.toFixed(1) + " fps"
                                       : qsTr("idle")
            tooltip: qsTr("Compositor frames per second. The shell is event driven, so this reads idle when nothing repaints.")
        }

        // ---- dropped frames -------------------------------------------
        // Always visible while there is room: a chip that appears the instant
        // an output starts would shift the keys under the pointer.
        Chip {
            id: droppedChip
            visible: root.width >= 1220
            text: qsTr("%1 dropped").arg(root.skippedFrames)
            ink: root.skippedFrames > 0 ? Theme.warn : Theme.muted
            dotColor: root.skippedFrames > 0 ? Theme.warn : "transparent"
            tooltip: qsTr("Frames the running output skipped. Zero is a real zero: the counter is the encoder's own.")
        }

        // ---- outputs ---------------------------------------------------
        TallyKey {
            id: recordKey
            Layout.minimumWidth: 34
            text: controlsBridge.record.pending ? "\u2026" : qsTr("REC")
            armed: controlsBridge.record.state === "running"
            pending: controlsBridge.record.pending
            enabled: controlsBridge.available && !controlsBridge.record.pending
            Accessible.name: controlsBridge.record.state === "running"
                             ? qsTr("Stop recording") : qsTr("Start recording")
            Accessible.description: controlsBridge.record.summary !== ""
                                    ? controlsBridge.record.summary : qsTr("record idle")
            onClicked: controlsBridge.record.state === "running"
                       ? controlsBridge.stopRecord()
                       : controlsBridge.startRecord()

            ToolTip.visible: recordHover.hovered
            ToolTip.text: (controlsBridge.record.pending ? qsTr("Starting…")
                           : controlsBridge.record.summary !== ""
                             ? controlsBridge.record.summary
                             : (controlsBridge.available ? qsTr("record idle")
                                                         : qsTr("No engine: recording is disabled")))
                          + (controlsBridge.record.path !== ""
                             ? "\n" + controlsBridge.record.path : "")
            ToolTip.delay: 400
            HoverHandler { id: recordHover }
        }

        // The tally's clock, next to the key: 34 px cannot hold both. Fixed
        // width so a ticking clock never re-lays out the bar.
        Chip {
            id: recordElapsed
            implicitWidth: 66
            visible: controlsBridge.record.state === "running"
                     && controlsBridge.record.elapsedText !== ""
            text: controlsBridge.record.elapsedText
            ink: Theme.text
            tooltip: qsTr("Recording time, from the output's own event stream.")
        }

        TallyKey {
            id: streamKey
            Layout.minimumWidth: 34
            text: controlsBridge.stream.pending ? "\u2026" : qsTr("LIVE")
            armed: controlsBridge.stream.state === "running"
            pending: controlsBridge.stream.pending
            enabled: controlsBridge.available && !controlsBridge.stream.pending
            Accessible.name: controlsBridge.stream.state === "running"
                             ? qsTr("End stream") : qsTr("Start stream")
            Accessible.description: controlsBridge.stream.summary
            onClicked: controlsBridge.stream.state === "running"
                       ? controlsBridge.stopStream()
                       : controlsBridge.startStream("{}")

            ToolTip.visible: streamHover.hovered
            ToolTip.text: (controlsBridge.stream.pending ? qsTr("Starting…")
                                                          : controlsBridge.stream.summary)
                          + "\nSaved stream settings ({}) unless the Controls "
                          + "panel's session editor has custom credentials."
            ToolTip.delay: 400
            HoverHandler { id: streamHover }
        }

        // ---- overflow: View + Layout in one menu ------------------------
        FerrousButton {
            id: viewButton
            iconOnly: true
            glyph: "\uE712"
            Layout.minimumWidth: implicitWidth
            Accessible.name: qsTr("View and layout")
            Accessible.description: qsTr("Docks, diagnostics, settings and layout")
            ToolTip.visible: viewHover.hovered
            ToolTip.text: qsTr("View, layout and settings")
            ToolTip.delay: 400
            onClicked: viewMenu.open()

            HoverHandler { id: viewHover }
        }
    }

    // The overflow menu sits outside the RowLayout: a Menu is a Popup, not an
    // Item, and positioning it from inside a layout trips the Qt layout lint
    // ("x/y/width on an item managed by a layout"). Its parent is the button,
    // so the x/y/width below are relative to the button.
    Menu {
        id: viewMenu
        parent: viewButton
        // Right-aligned under the ⋯ so a 240 px menu never runs off the edge.
        x: viewButton.width - width
        y: viewButton.height + Theme.space1
        width: 240
        // No `font` here: Menu is a Popup, not a Control, and has none. Rows
        // inherit QGuiApplication::setFont(12 px Segoe UI) from main.cpp:177-183,
        // which is Theme.fontBody.

        background: MenuFrame { }

        MenuItem {
            text: qsTr("Settings…")
            onTriggered: root.settingsRequested()
        }

        MenuItem {
            text: qsTr("Setup & Benchmark…")
            onTriggered: root.setupRequested()
        }

        MenuItem {
            text: qsTr("Pre-flight checks…")
            onTriggered: root.preflightRequested()
        }

        MenuItem {
            text: qsTr("Import from OBS…")
            onTriggered: root.obsImportRequested()
        }

        MenuSeparator { }

        MenuItem {
            text: qsTr("Save diagnostics…")
            onTriggered: root.diagnosticsRequested()
        }

        MenuItem {
            text: qsTr("Diagnostics overlay")
            checkable: true
            checked: root.diagnosticsMode
            onTriggered: root.diagnosticsModeToggled(checked)
        }

        MenuItem {
            text: qsTr("Native child preview (fallback)")
            checkable: true
            checked: root.nativeFallback
            onTriggered: root.nativeFallbackToggled(checked)
        }

        MenuSeparator { }

        // A submenu, not a 22-row list: the whole menu stays on screen at the
        // 480 px minimum window height.
        Menu {
            id: dockMenu
            title: qsTr("Docks")

            background: MenuFrame { }

            MenuItem {
                text: qsTr("Browser")
                checkable: true
                checked: root.browserOpen
                onTriggered: root.browserToggleRequested()
            }

            MenuItem {
                text: qsTr("Soundboard")
                checkable: true
                checked: root.soundboardOpen
                onTriggered: root.soundboardToggleRequested()
            }

            MenuItem {
                text: qsTr("TikTok LIVE")
                checkable: true
                checked: root.tiktokOpen
                onTriggered: root.tiktokToggleRequested()
            }

            MenuItem {
                text: qsTr("TikTok LIVE Chat")
                checkable: true
                checked: root.tiktokChatOpen
                onTriggered: root.tiktokChatToggleRequested()
            }

            MenuItem {
                text: qsTr("VST3 plugin")
                checkable: true
                checked: root.vst3Open
                onTriggered: root.vst3ToggleRequested()
            }

            MenuItem {
                text: qsTr("Filters")
                checkable: true
                checked: root.filtersOpen
                onTriggered: root.filtersToggleRequested()
            }

            MenuItem {
                text: qsTr("Multiview / projectors")
                checkable: true
                checked: root.multiviewOpen
                onTriggered: root.multiviewToggleRequested()
            }

            MenuItem {
                text: qsTr("Vertical canvas")
                checkable: true
                checked: root.verticalOpen
                onTriggered: root.verticalToggleRequested()
            }

            MenuItem {
                text: qsTr("Ferrous Link")
                checkable: true
                checked: root.linkOpen
                onTriggered: root.linkToggleRequested()
            }
        }

        Menu {
            id: layoutMenu
            title: qsTr("Layout")

            background: MenuFrame { }

            MenuItem {
                text: qsTr("Save layout")
                onTriggered: root.saveLayoutRequested()
            }

            MenuItem {
                text: qsTr("Restore layout")
                onTriggered: root.restoreLayoutRequested()
            }

            MenuItem {
                text: qsTr("Reset to default")
                onTriggered: root.resetLayoutRequested()
            }
        }

        MenuSeparator { }

        // KDDW 2.5.1 title-bar buttons are Rectangle+MouseArea (no Tab stop),
        // so the dock commands live here and on the shortcuts.
        MenuItem {
            text: qsTr("Close focused dock (Ctrl+W)")
            onTriggered: root.closeDockRequested()
        }

        MenuItem {
            text: qsTr("Float focused dock (Ctrl+Shift+W)")
            onTriggered: root.floatDockRequested()
        }

        onOpened: root.menuOpenChanged(true)
        onClosed: root.menuOpenChanged(false)
    }
}
