import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

// Top chrome: brand, current scene, theme switch, live FPS/engine chips and
// the primary record action. All buttons use FerrousButton's 90 ms hover.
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

    signal nativeFallbackToggled(bool value)
    signal browserToggleRequested()
    signal soundboardToggleRequested()
    signal tiktokToggleRequested()
    signal tiktokChatToggleRequested()
    signal vst3ToggleRequested()
    signal filtersToggleRequested()
    signal multiviewToggleRequested()
    signal verticalToggleRequested()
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

    // --verify a11y cases: focus a theme button through the keyboard reason and
    // report the 2 px focus ring. `index`: 0 Graphite, 1 Studio Glass,
    // 2 Broadcast.
    function themeButtons() {
        return [graphiteThemeButton, glassThemeButton, broadcastThemeButton]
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

    implicitHeight: 54
    color: Theme.chrome

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 1
        color: Theme.lineSoft
    }

    component StatusChip: Rectangle {
        id: chip

        property string label: ""
        property color dotColor: Theme.faint
        property string tooltip: ""

        implicitWidth: Math.min(220, chipText.implicitWidth + 26)
        implicitHeight: 22
        radius: Theme.radiusSm
        color: Theme.surface
        border.width: 1
        border.color: Theme.border

        HoverHandler { id: chipHover }

        Row {
            anchors.centerIn: parent
            spacing: 6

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
                font.pixelSize: 10
                elide: Text.ElideMiddle
                width: Math.min(implicitWidth, 190)
            }
        }

        ToolTip.visible: chip.tooltip !== "" && chipHover.hovered
        ToolTip.text: chip.tooltip
        ToolTip.delay: 500
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 14
        anchors.rightMargin: 14
        spacing: 10

        Rectangle {
            width: 28
            height: 28
            radius: Theme.radiusSm
            color: Theme.accent

            Text {
                anchors.centerIn: parent
                text: "F"
                color: Theme.accentInk
                font.family: Theme.uiFont
                font.pixelSize: 17
                font.bold: true
            }
        }

        ColumnLayout {
            spacing: 0

            Text {
                text: "Ferrous Studio"
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: 14
                font.bold: true
            }

            Text {
                text: "Qt shell · connected slice"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.letterSpacing: 0.4
            }
        }

        Rectangle {
            Layout.leftMargin: 6
            Layout.rightMargin: 2
            width: 1
            height: 22
            color: Theme.lineSoft
        }

        // Current scene name, as in the Rust toolbar.
        Rectangle {
            implicitWidth: sceneRow.implicitWidth + 18
            implicitHeight: 30
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: 1
            border.color: Theme.border

            Row {
                id: sceneRow
                anchors.centerIn: parent
                spacing: 8

                Text {
                    text: "SCENE"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    font.letterSpacing: 1
                }

                Text {
                    text: root.sceneName
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: 11
                    font.bold: true
                }
            }
        }

        Item { Layout.fillWidth: true }

        RowLayout {
            spacing: 4

            Text {
                text: "THEME"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.letterSpacing: 1
                Layout.rightMargin: 2
            }

            FerrousButton {
                id: graphiteThemeButton
                text: "Graphite"
                compact: true
                selected: Theme.style === Theme.Style.Graphite
                onClicked: Theme.style = Theme.Style.Graphite
            }
            FerrousButton {
                id: glassThemeButton
                text: "Studio Glass"
                compact: true
                selected: Theme.style === Theme.Style.Glass
                onClicked: Theme.style = Theme.Style.Glass
            }
            FerrousButton {
                id: broadcastThemeButton
                text: "Broadcast"
                compact: true
                selected: Theme.style === Theme.Style.Broadcast
                onClicked: Theme.style = Theme.Style.Broadcast
            }

            RowLayout {
                visible: Theme.style === Theme.Style.Glass && Window.width >= 1240
                spacing: 2
                Layout.leftMargin: 2

                Text {
                    text: "GLASS"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    font.letterSpacing: 1
                }

                FerrousButton {
                    text: "S"
                    compact: true
                    implicitWidth: 22
                    selected: Theme.glassLevel === 0
                    Accessible.name: qsTr("Glass: solid panels")
                    onClicked: Theme.glassLevel = 0
                }
                FerrousButton {
                    text: "L"
                    compact: true
                    implicitWidth: 22
                    selected: Theme.glassLevel === 1
                    Accessible.name: qsTr("Glass: light")
                    onClicked: Theme.glassLevel = 1
                }
                FerrousButton {
                    text: "F"
                    compact: true
                    implicitWidth: 22
                    selected: Theme.glassLevel === 2
                    Accessible.name: qsTr("Glass: full")
                    onClicked: Theme.glassLevel = 2
                }
            }
        }

        RowLayout {
            spacing: 2

            Text {
                text: "VIEW"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.letterSpacing: 1
                Layout.rightMargin: 2
            }

            FerrousButton {
                id: viewButton
                text: "View"
                compact: true
                onClicked: viewMenu.open()
            }

            Menu {
                id: viewMenu
                parent: viewButton
                x: 0
                y: viewButton.height + 3
                width: 190

                background: Rectangle {
                    color: Theme.surface
                    radius: Theme.radiusSm
                    border.width: 1
                    border.color: Theme.border
                }

                MenuItem {
                    text: "Settings…"
                    onTriggered: root.settingsRequested()
                }

                MenuItem {
                    text: "Setup & Benchmark…"
                    onTriggered: root.setupRequested()
                }

                MenuItem {
                    text: "Pre-flight checks…"
                    onTriggered: root.preflightRequested()
                }

                MenuItem {
                    text: "Import from OBS…"
                    onTriggered: root.obsImportRequested()
                }

                MenuSeparator { }

                MenuItem {
                    text: "Save diagnostics…"
                    onTriggered: root.diagnosticsRequested()
                }

                MenuSeparator { }

                MenuItem {
                    text: "Browser dock"
                    checkable: true
                    checked: root.browserOpen
                    onTriggered: root.browserToggleRequested()
                }

                MenuItem {
                    text: "Soundboard dock"
                    checkable: true
                    checked: root.soundboardOpen
                    onTriggered: root.soundboardToggleRequested()
                }

                MenuItem {
                    text: "TikTok LIVE dock"
                    checkable: true
                    checked: root.tiktokOpen
                    onTriggered: root.tiktokToggleRequested()
                }

                MenuItem {
                    text: "TikTok LIVE Chat dock"
                    checkable: true
                    checked: root.tiktokChatOpen
                    onTriggered: root.tiktokChatToggleRequested()
                }

                MenuItem {
                    text: "VST3 plugin dock"
                    checkable: true
                    checked: root.vst3Open
                    onTriggered: root.vst3ToggleRequested()
                }

                MenuItem {
                    text: "Filters dock"
                    checkable: true
                    checked: root.filtersOpen
                    onTriggered: root.filtersToggleRequested()
                }

                MenuItem {
                    text: "Multiview / projectors dock"
                    checkable: true
                    checked: root.multiviewOpen
                    onTriggered: root.multiviewToggleRequested()
                }

                MenuItem {
                    text: "Vertical canvas dock"
                    checkable: true
                    checked: root.verticalOpen
                    onTriggered: root.verticalToggleRequested()
                }

                MenuSeparator { }

                // KDDW 2.5.1 title-bar buttons are Rectangle+MouseArea (no Tab
                // stop), so the dock commands live here and on the shortcuts.
                MenuItem {
                    text: "Close focused dock (Ctrl+W)"
                    onTriggered: root.closeDockRequested()
                }

                MenuItem {
                    text: "Float focused dock (Ctrl+Shift+W)"
                    onTriggered: root.floatDockRequested()
                }

                MenuSeparator { }

                MenuItem {
                    text: "Open in external browser"
                    enabled: false
                }

                onOpened: root.menuOpenChanged(true)
                onClosed: root.menuOpenChanged(false)
            }
        }

        RowLayout {
            spacing: 2

            Text {
                text: "LAYOUT"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 9
                font.letterSpacing: 1
                Layout.rightMargin: 2
            }

            FerrousButton {
                text: "Save"
                compact: true
                onClicked: root.saveLayoutRequested()
            }
            FerrousButton {
                text: "Restore"
                compact: true
                onClicked: root.restoreLayoutRequested()
            }
            FerrousButton {
                text: "Reset"
                compact: true
                onClicked: root.resetLayoutRequested()
            }
        }

        Rectangle {
            width: 1
            height: 22
            color: Theme.lineSoft
        }

        StatusChip {
            label: root.measuredFps > 0.5
                   ? root.measuredFps.toFixed(0) + " fps"
                   : "UI idle"
            dotColor: root.measuredFps >= 30 ? Theme.ok
                      : root.measuredFps > 0.5 ? Theme.warn
                                               : Theme.faint
            tooltip: "Frames presented by the Qt compositor in the last second. "
                     + "The shell is event-driven, so it reads idle when nothing moves."
        }

        StatusChip {
            label: engineBridge.status
            dotColor: engineBridge.ready ? Theme.ok
                      : engineBridge.loaded ? Theme.warn
                                            : Theme.faint
            tooltip: engineBridge.detail
        }

        FerrousButton {
            text: "Child HWND fallback"
            compact: true
            checkable: true
            checked: root.nativeFallback
            onClicked: root.nativeFallbackToggled(checked)
        }

        FerrousButton {
            text: controlsBridge.record.state === "running" ? "■ Stop record"
                  : controlsBridge.record.pending ? "Starting…"
                                                  : "● Record"
            compact: true
            accent: controlsBridge.record.state !== "running"
            danger: controlsBridge.record.state === "running"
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
            text: controlsBridge.stream.state === "running" ? "End stream"
                  : controlsBridge.stream.pending ? "Starting…"
                                                  : "Stream"
            compact: true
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
