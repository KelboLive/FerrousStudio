import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

// Top chrome: brand, current scene, the theme switch, View/Layout menus and the
// two output actions. 54 px stays (docs/UI-REFRESH.md §5 "Do not").
//
// Groups are separated by a 1 px rule and the old 9 px "THEME"/"VIEW"/"LAYOUT"
// eyebrows are gone: the controls say what they are. There is exactly one
// status chip (Ready / No engine). The engine version, the fps counter and the
// Child-HWND toggle moved to View → Diagnostics (C04/C15).
Rectangle {
    id: root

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
        return button.background.border.width
    }

    implicitHeight: Theme.scaled(54)
    color: Theme.chrome

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 1
        color: Theme.lineSoft
    }

    // One status chip: dot + word. Everything it used to spell out (version,
    // GPU, scene count, detail) is a tooltip and/or the diagnostics overlay.
    component StatusChip: Rectangle {
        id: chip

        property string label: ""
        property color dotColor: Theme.faint
        property string tooltip: ""

        implicitWidth: Math.min(160, chipText.implicitWidth + Theme.space4 + 14)
        implicitHeight: Theme.scaled(24)
        radius: Theme.pill(height)
        color: Theme.surface
        border.width: Theme.borderWidth
        border.color: Theme.border

        HoverHandler { id: chipHover }

        // The chip is one phrase ("Engine ready"), not a dot and a word: name it as that, and
        // carry the tooltip (mouse-only before) as the description a screen reader can reach.
        Accessible.role: Accessible.StaticText
        Accessible.name: chip.label
        Accessible.description: chip.tooltip

        Row {
            anchors.centerIn: parent
            spacing: Theme.space2

            Rectangle {
                width: 6
                height: 6
                radius: 3
                color: chip.dotColor
                anchors.verticalCenter: parent.verticalCenter
            }

            Text {
                id: chipText
                text: chip.label
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
                width: Math.min(implicitWidth, 120)
            }
        }

        ToolTip.visible: chip.tooltip !== "" && chipHover.hovered
        ToolTip.text: chip.tooltip
        ToolTip.delay: 500
    }

    // Group separator: the 1 px rule that makes the groups read as groups.
    component GroupRule: Rectangle {
        width: 1
        height: 22
        Layout.leftMargin: Theme.space3
        Layout.rightMargin: Theme.space3
        color: Theme.lineSoft
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space4
        spacing: Theme.space2

        Rectangle {
            width: Theme.scaled(28)
            height: Theme.scaled(28)
            radius: Theme.radiusControl
            color: Theme.accent

            Text {
                anchors.centerIn: parent
                text: "F"
                color: Theme.accentInk
                font.family: Theme.displayFont
                font.pixelSize: Theme.fontHeading
                font.weight: Font.DemiBold
            }
        }

        Text {
            text: qsTr("Ferrous Studio")
            color: Theme.text
            font.family: Theme.displayFont
            font.pixelSize: Theme.fontTitle
            font.weight: Font.DemiBold
        }

        GroupRule { }

        // Current scene: a readout, not a button (the audit called out its
        // missing affordance; the Scenes dock is the control).
        Rectangle {
            implicitWidth: sceneRow.implicitWidth + Theme.space4
            implicitHeight: Theme.scaled(30)
            radius: Theme.radiusControl
            color: Theme.surface
            border.width: Theme.borderWidth
            border.color: Theme.border

            Row {
                id: sceneRow
                anchors.centerIn: parent
                spacing: Theme.space2

                Text {
                    text: qsTr("Scene")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    anchors.verticalCenter: parent.verticalCenter
                }

                Text {
                    text: root.sceneName
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontBody
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                    width: Math.min(implicitWidth, 180)
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
        }

        Item { Layout.fillWidth: true }

        RowLayout {
            spacing: Theme.space2

            FerrousSegmented {
                id: themeSwitch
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

            // Glass level (S/L/F) is a second segmented control, shown only in
            // Studio Glass and only when there is room for it.
            FerrousSegmented {
                visible: Theme.style === Theme.Style.Glass && Window.width >= 1240
                segmentHeight: Theme.controlSm
                model: [
                    { label: "S", width: 24, accessibleName: qsTr("Glass: solid panels") },
                    { label: "L", width: 24, accessibleName: qsTr("Glass: light") },
                    { label: "F", width: 24, accessibleName: qsTr("Glass: full") }
                ]
                currentIndex: Theme.glassLevel
                onActivated: function (index) { Theme.glassLevel = index }
            }
        }

        GroupRule { }

        FerrousButton {
            id: viewButton
            text: qsTr("View")
            compact: true
            onClicked: viewMenu.open()
        }

        Menu {
            id: viewMenu
            parent: viewButton
            x: 0
            y: viewButton.height + Theme.space1
            width: Theme.scaled(220)

            background: Rectangle {
                color: Theme.popupFill
                radius: Theme.radiusControl
                border.width: Theme.borderWidth
                border.color: Theme.border
            }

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

            MenuItem {
                text: qsTr("Browser dock")
                checkable: true
                checked: root.browserOpen
                onTriggered: root.browserToggleRequested()
            }

            MenuItem {
                text: qsTr("Soundboard dock")
                checkable: true
                checked: root.soundboardOpen
                onTriggered: root.soundboardToggleRequested()
            }

            MenuItem {
                text: qsTr("TikTok LIVE dock")
                checkable: true
                checked: root.tiktokOpen
                onTriggered: root.tiktokToggleRequested()
            }

            MenuItem {
                text: qsTr("TikTok LIVE Chat dock")
                checkable: true
                checked: root.tiktokChatOpen
                onTriggered: root.tiktokChatToggleRequested()
            }

            MenuItem {
                text: qsTr("VST3 plugin dock")
                checkable: true
                checked: root.vst3Open
                onTriggered: root.vst3ToggleRequested()
            }

            MenuItem {
                text: qsTr("Filters dock")
                checkable: true
                checked: root.filtersOpen
                onTriggered: root.filtersToggleRequested()
            }

            MenuItem {
                text: qsTr("Multiview / projectors dock")
                checkable: true
                checked: root.multiviewOpen
                onTriggered: root.multiviewToggleRequested()
            }

            MenuItem {
                text: qsTr("Vertical canvas dock")
                checkable: true
                checked: root.verticalOpen
                onTriggered: root.verticalToggleRequested()
            }

            MenuItem {
                text: qsTr("Ferrous Link dock")
                checkable: true
                checked: root.linkOpen
                onTriggered: root.linkToggleRequested()
            }

            MenuSeparator { }

            // KDDW 2.5.1 title-bar buttons are Rectangle+MouseArea (no Tab
            // stop), so the dock commands live here and on the shortcuts.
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

        // Save/Restore/Reset collapsed into one 96 px menu button (C04).
        FerrousButton {
            id: layoutButton
            text: qsTr("Layout")
            compact: true
            implicitWidth: Theme.scaled(96)
            onClicked: layoutMenu.open()
        }

        Menu {
            id: layoutMenu
            parent: layoutButton
            x: 0
            y: layoutButton.height + Theme.space1
            width: Theme.scaled(190)

            background: Rectangle {
                color: Theme.popupFill
                radius: Theme.radiusControl
                border.width: Theme.borderWidth
                border.color: Theme.border
            }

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

        GroupRule { }

        StatusChip {
            label: engineBridge.ready ? qsTr("Ready")
                   : engineBridge.loaded ? qsTr("Starting…")
                                         : qsTr("No engine")
            dotColor: engineBridge.ready ? Theme.ok
                      : engineBridge.loaded ? Theme.warn
                                            : Theme.faint
            tooltip: engineBridge.status
                     + (engineBridge.detail !== "" ? "\n" + engineBridge.detail : "")
                     + (engineBridge.ready
                        ? "\n" + engineBridge.sceneCount
                          + (engineBridge.sceneCount === 1 ? qsTr(" scene") : qsTr(" scenes"))
                        : "")
        }

        FerrousButton {
            text: controlsBridge.record.state === "running" ? qsTr("■ Stop")
                  : controlsBridge.record.pending ? qsTr("Starting…")
                                                  : qsTr("● Record")
            compact: true
            implicitHeight: Theme.controlMd
            accent: controlsBridge.record.state !== "running"
            danger: controlsBridge.record.state === "running"
            // The visible text carries a glyph ("● Record", "■ Stop"), which a screen reader
            // spoke as "black circle Record". The name is the action in words.
            Accessible.name: controlsBridge.record.state === "running" ? qsTr("Stop recording")
                             : controlsBridge.record.pending ? qsTr("Starting recording")
                                                             : qsTr("Record")
            enabled: controlsBridge.available && !controlsBridge.record.pending
            onClicked: controlsBridge.record.state === "running"
                       ? controlsBridge.stopRecord()
                       : controlsBridge.startRecord()
            ToolTip.visible: recordHover.hovered
            ToolTip.text: (controlsBridge.record.summary !== ""
                           ? controlsBridge.record.summary : "record idle")
                          + (controlsBridge.record.path !== ""
                             ? "\n" + controlsBridge.record.path : "")
            ToolTip.delay: 400
            HoverHandler { id: recordHover }
        }

        FerrousButton {
            text: controlsBridge.stream.state === "running" ? qsTr("End stream")
                  : controlsBridge.stream.pending ? qsTr("Starting…")
                                                  : qsTr("Stream")
            compact: true
            implicitHeight: Theme.controlMd
            danger: controlsBridge.stream.state === "running"
            enabled: controlsBridge.available && !controlsBridge.stream.pending
            onClicked: controlsBridge.stream.state === "running"
                       ? controlsBridge.stopStream()
                       : controlsBridge.startStream("{}")
            ToolTip.visible: streamHover.hovered
            ToolTip.text: controlsBridge.stream.summary
                          + "\nSaved stream settings ({}) unless the Controls "
                          + "panel's session editor has custom credentials."
            ToolTip.delay: 400
            HoverHandler { id: streamHover }
        }
    }
}
