import QtQuick
import QtQuick.Controls
import QtQuick.Shapes

Window {
    id: window

    width: spikeWidth
    height: spikeHeight
    visible: spikeVisible
    color: Theme.bg
    title: "Ferrous Studio — Theme Parity Spike · " + Theme.themeName
    x: 120
    y: 80

    Component.onCompleted: {
        Theme.setStyleByName(spikeTheme)
        Theme.glassLevel = spikeGlassLevel
    }

    // Runtime switching: 1/2/3 pick the shell, as the settings UI will.
    Shortcut { sequence: "1"; onActivated: Theme.style = Theme.Style.Graphite }
    Shortcut { sequence: "2"; onActivated: Theme.style = Theme.Style.Glass }
    Shortcut { sequence: "3"; onActivated: Theme.style = Theme.Style.Broadcast }

    Rectangle {
        anchors.fill: parent
        color: Theme.bg
    }

    GlassBackdrop {
        anchors.fill: parent
    }

    Column {
        anchors.fill: parent

        // ------------------------------------------------------------ toolbar
        Item {
            id: toolbar
            width: parent.width
            height: 52

            Rectangle {
                anchors.fill: parent
                color: Theme.chrome
            }
            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 1
                color: Theme.lineSoft
            }

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 14
                anchors.verticalCenter: parent.verticalCenter
                spacing: 10

                Rectangle {
                    width: 28
                    height: 28
                    radius: Theme.radiusSm
                    gradient: Gradient {
                        GradientStop { position: 0.0; color: Theme.accent }
                        GradientStop { position: 1.0; color: Theme.accent2 }
                    }
                    Text {
                        anchors.centerIn: parent
                        text: "F"
                        color: Theme.onAccentInk
                        font.family: Theme.displayFont
                        font.pixelSize: Math.round(17)
                        font.weight: Font.Black
                    }
                }

                Column {
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: -1
                    Text {
                        text: "FERROUS"
                        color: Theme.text
                        font.family: Theme.displayFont
                        font.pixelSize: Math.round(Theme.fontHeading)
                        font.weight: Font.DemiBold
                        font.letterSpacing: 0.4
                    }
                    Text {
                        text: "STUDIO"
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Math.round(9)
                        font.letterSpacing: 2.4
                    }
                }

                Rectangle {
                    width: 1
                    height: 24
                    color: Theme.lineSoft
                }

                Row {
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 18
                    Repeater {
                        model: ["Layout", "View", "Docks", "Help"]
                        delegate: Text {
                            required property string modelData
                            text: modelData
                            color: navMouse.containsMouse ? Theme.text : Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Math.round(Theme.fontBody)
                            MouseArea {
                                id: navMouse
                                anchors.fill: parent
                                anchors.margins: -6
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                            }
                        }
                    }
                }
            }

            Row {
                anchors.right: parent.right
                anchors.rightMargin: 14
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                // Tally-ish status pills.
                Repeater {
                    model: [
                        { label: "● LIVE", color: Theme.live },
                        { label: "● REC", color: Theme.rec },
                        { label: "STUDIO MODE", color: Theme.warn }
                    ]
                    delegate: Rectangle {
                        required property var modelData
                        height: 24
                        width: pillText.implicitWidth + 18
                        radius: 12
                        color: Qt.rgba(modelData.color.r, modelData.color.g, modelData.color.b, 0.12)
                        border.width: 1
                        border.color: Qt.rgba(modelData.color.r, modelData.color.g, modelData.color.b, 0.38)
                        Text {
                            id: pillText
                            anchors.centerIn: parent
                            text: modelData.label
                            color: modelData.color
                            font.family: Theme.uiFont
                            font.pixelSize: Math.round(9.5)
                            font.weight: Font.DemiBold
                        }
                    }
                }

                Rectangle {
                    width: 1
                    height: 24
                    color: Theme.lineSoft
                }

                // Theme selector (the runtime switch).
                Rectangle {
                    height: 28
                    width: themeTabs.width + 4
                    radius: Theme.radiusSm
                    color: Theme.surface
                    border.width: 1
                    border.color: Theme.lineSoft

                    Row {
                        id: themeTabs
                        anchors.centerIn: parent
                        spacing: 2
                        Repeater {
                            model: [
                                { name: "Graphite", key: "graphite", style: Theme.Style.Graphite },
                                { name: "Studio Glass", key: "glass", style: Theme.Style.Glass },
                                { name: "Broadcast", key: "broadcast", style: Theme.Style.Broadcast }
                            ]
                            delegate: Item {
                                id: themeTab
                                required property var modelData
                                readonly property bool selected: Theme.style === modelData.style
                                width: themeTabText.implicitWidth + 18
                                height: 24

                                Rectangle {
                                    anchors.fill: parent
                                    radius: Theme.radiusSm - 1
                                    color: themeTab.selected
                                           ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.20)
                                           : (themeTabMouse.containsMouse ? Theme.hoverSurface : "transparent")
                                }
                                Rectangle {
                                    visible: themeTab.selected
                                    anchors.left: parent.left
                                    anchors.right: parent.right
                                    anchors.bottom: parent.bottom
                                    anchors.leftMargin: 4
                                    anchors.rightMargin: 4
                                    height: 2
                                    radius: 1
                                    color: Theme.accent
                                }
                                Text {
                                    id: themeTabText
                                    anchors.centerIn: parent
                                    text: themeTab.modelData.name
                                    color: themeTab.selected ? Theme.text : Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Math.round(Theme.fontSmall)
                                    font.weight: themeTab.selected ? Font.DemiBold : Font.Normal
                                }
                                MouseArea {
                                    id: themeTabMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: Theme.style = themeTab.modelData.style
                                }
                            }
                        }
                    }
                }

                // Glass level 0/1/2, only meaningful on Studio Glass.
                Row {
                    visible: Theme.style === Theme.Style.Glass
                    spacing: 4
                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: "GLASS"
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Math.round(8.5)
                        font.weight: Font.DemiBold
                        font.letterSpacing: 1
                    }
                    Repeater {
                        model: [
                            { label: "S", level: 0, tip: "solid (0)" },
                            { label: "L", level: 1, tip: "light (1)" },
                            { label: "F", level: 2, tip: "full (2)" }
                        ]
                        delegate: Rectangle {
                            required property var modelData
                            width: 20
                            height: 20
                            radius: Theme.radiusSm - 2
                            color: Theme.glassLevel === modelData.level
                                   ? Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.24)
                                   : (levelMouse.containsMouse ? Theme.hoverSurface : "transparent")
                            border.width: 1
                            border.color: Theme.glassLevel === modelData.level ? Theme.accent : Theme.lineSoft
                            Text {
                                anchors.centerIn: parent
                                text: modelData.label
                                color: Theme.glassLevel === modelData.level ? Theme.text : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Math.round(9)
                                font.weight: Font.DemiBold
                            }
                            MouseArea {
                                id: levelMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: Theme.glassLevel = modelData.level
                            }
                            ToolTip.visible: levelMouse.containsMouse
                            ToolTip.text: "Glass level " + modelData.tip
                        }
                    }
                }
            }
        }

        // ---------------------------------------------------------- workspace
        Item {
            id: workspace
            width: parent.width
            height: parent.height - toolbar.height - status.height

            Row {
                id: workRow
                anchors.fill: parent
                anchors.margins: Theme.pad
                spacing: Theme.gap

                Column {
                    id: leftCol
                    width: 300
                    height: workRow.height
                    spacing: Theme.gap

                    // ----------------------------------------------- Scenes
                    DockFrame {
                        id: scenesDock
                        width: parent.width
                        height: (leftCol.height - leftCol.spacing) * 0.52
                        tabs: ["Scenes"]
                        activeTab: 0

                        Column {
                            anchors.fill: parent
                            spacing: 4

                            Repeater {
                                model: [
                                    { name: "Main Camera", tag: "LIVE", active: true },
                                    { name: "Game Capture", tag: "LIVE", active: false },
                                    { name: "Starting Soon", tag: "", active: false },
                                    { name: "BRB", tag: "", active: false },
                                    { name: "Ending", tag: "", active: false }
                                ]
                                delegate: Rectangle {
                                    id: sceneRow
                                    required property var modelData
                                    required property int index
                                    width: parent.width
                                    height: 30
                                    radius: Theme.radiusSm
                                    color: modelData.active
                                           ? Theme.selectionFill
                                           : (sceneMouse.containsMouse ? Theme.hoverSurface : "transparent")
                                    border.width: modelData.active ? 1 : 0
                                    border.color: modelData.active ? Theme.accentDim : "transparent"

                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 9
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: (index + 1).toString().padStart(2, "0")
                                        color: modelData.active ? Theme.accent : Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Math.round(Theme.fontSmall)
                                    }
                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 40
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: modelData.name
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Math.round(Theme.fontBody)
                                    }
                                    Rectangle {
                                        visible: modelData.tag !== ""
                                        anchors.right: parent.right
                                        anchors.rightMargin: 8
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: tagText.implicitWidth + 10
                                        height: 16
                                        radius: 8
                                        color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.16)
                                        Text {
                                            id: tagText
                                            anchors.centerIn: parent
                                            text: sceneRow.modelData.tag
                                            color: Theme.live
                                            font.family: Theme.uiFont
                                            font.pixelSize: Math.round(8)
                                            font.weight: Font.Bold
                                        }
                                    }
                                    MouseArea {
                                        id: sceneMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        cursorShape: Qt.PointingHandCursor
                                    }
                                }
                            }

                            Item { width: 1; height: 4 }

                            Row {
                                spacing: 6
                                SpikeButton { text: "+ Scene"; implicitHeight: 26 }
                                SpikeButton { text: "Duplicate"; implicitHeight: 26 }
                                SpikeButton { text: "⋯"; implicitHeight: 26; implicitWidth: 32 }
                            }
                        }
                    }

                    // ---------------------------------------------- Sources
                    DockFrame {
                        id: sourcesDock
                        width: parent.width
                        height: leftCol.height - scenesDock.height - leftCol.spacing
                        tabs: ["Sources"]
                        activeTab: 0

                        Column {
                            anchors.fill: parent
                            spacing: 2

                            Repeater {
                                model: [
                                    { name: "Main Camera", kind: "VIDEO", tint: Theme.ok, hidden: false, locked: false },
                                    { name: "Game Capture", kind: "GAME", tint: Theme.accent, hidden: false, locked: false },
                                    { name: "Desktop Audio", kind: "AUDIO", tint: Theme.warn, hidden: false, locked: true },
                                    { name: "Mic / Aux", kind: "AUDIO", tint: Theme.warn, hidden: false, locked: false },
                                    { name: "Alerts", kind: "BROWSER", tint: Theme.accent2, hidden: true, locked: false }
                                ]
                                delegate: Rectangle {
                                    id: sourceRow
                                    required property var modelData
                                    width: parent.width
                                    height: 28
                                    radius: Theme.radiusSm
                                    color: sourceMouse.containsMouse ? Theme.hoverSurface : "transparent"
                                    opacity: modelData.hidden ? 0.45 : 1.0

                                    Rectangle {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 8
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: 3
                                        height: 14
                                        radius: 1.5
                                        color: modelData.tint
                                    }
                                    Text {
                                        anchors.left: parent.left
                                        anchors.leftMargin: 18
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: modelData.name
                                        color: Theme.text
                                        font.family: Theme.uiFont
                                        font.pixelSize: Math.round(Theme.fontBody)
                                    }
                                    Text {
                                        anchors.right: parent.right
                                        anchors.rightMargin: 8
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: (modelData.hidden ? "◌  " : "◉  ") + (modelData.locked ? "🔒" : "  ")
                                        color: Theme.faint
                                        font.family: Theme.uiFont
                                        font.pixelSize: Math.round(10)
                                    }
                                    Text {
                                        anchors.right: parent.right
                                        anchors.rightMargin: 42
                                        anchors.verticalCenter: parent.verticalCenter
                                        text: modelData.kind
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Math.round(8)
                                    }
                                    MouseArea {
                                        id: sourceMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        cursorShape: Qt.PointingHandCursor
                                    }
                                }
                            }
                        }
                    }
                }

                // ---------------------------------------------- centre column
                Column {
                    id: centerCol
                    width: workRow.width - leftCol.width - mixerDock.width - workRow.spacing * 2
                    height: workRow.height
                    spacing: Theme.gap

                    // --------------------------------------------- Preview
                    DockFrame {
                        id: previewDock
                        width: parent.width
                        height: centerCol.height - controlsDock.height - centerCol.spacing
                        tabs: ["Preview", "Vertical"]
                        activeTab: 0

                        Item {
                            anchors.fill: parent

                            Rectangle {
                                id: canvasBox
                                anchors.centerIn: parent
                                width: Math.min(parent.width, parent.height * 16 / 9)
                                height: width * 9 / 16
                                radius: Theme.radiusSm
                                border.width: 1
                                border.color: Theme.lineSoft
                                clip: true
                                gradient: Gradient {
                                    GradientStop { position: 0.0; color: Theme.surface }
                                    GradientStop { position: 0.55; color: Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.55) }
                                    GradientStop { position: 1.0; color: Theme.bg }
                                }

                                // A soft faux scene wash, so the canvas reads as content.
                                Rectangle {
                                    anchors.fill: parent
                                    opacity: 0.55
                                    gradient: Gradient {
                                        GradientStop { position: 0.0; color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.26) }
                                        GradientStop { position: 0.5; color: Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.08) }
                                        GradientStop { position: 1.0; color: "transparent" }
                                    }
                                }

                                Rectangle {
                                    anchors.fill: parent
                                    anchors.margins: parent.width * 0.05
                                    color: "transparent"
                                    border.width: 1
                                    border.color: Qt.rgba(1, 1, 1, 0.10)
                                }

                                Rectangle {
                                    anchors.left: parent.left
                                    anchors.top: parent.top
                                    anchors.margins: 10
                                    width: programText.implicitWidth + 14
                                    height: 20
                                    radius: 4
                                    color: Qt.rgba(Theme.bg.r, Theme.bg.g, Theme.bg.b, 0.62)
                                    border.width: 1
                                    border.color: Qt.rgba(Theme.live.r, Theme.live.g, Theme.live.b, 0.65)
                                    Text {
                                        id: programText
                                        anchors.centerIn: parent
                                        text: "PROGRAM"
                                        color: Theme.live
                                        font.family: Theme.uiFont
                                        font.pixelSize: Math.round(8.5)
                                        font.weight: Font.Bold
                                        font.letterSpacing: 1.2
                                    }
                                }

                                Column {
                                    anchors.centerIn: parent
                                    spacing: 3
                                    Text {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        text: "Ferrous Studio"
                                        color: Theme.text
                                        font.family: Theme.displayFont
                                        font.pixelSize: Math.round(Theme.fontDisplay)
                                        font.weight: Font.DemiBold
                                    }
                                    Text {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        text: "1920 × 1080  ·  59.94 fps  ·  NVENC H.264"
                                        color: Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Math.round(Theme.fontSmall)
                                    }
                                }

                                Text {
                                    anchors.right: parent.right
                                    anchors.bottom: parent.bottom
                                    anchors.margins: 10
                                    text: "−12.4 dB   ·   8.2 ms"
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Math.round(9)
                                }
                            }

                            Text {
                                anchors.right: parent.right
                                anchors.top: parent.top
                                text: Theme.themeKey + " · " + Theme.themeName
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Math.round(9)
                            }
                        }
                    }

                    // -------------------------------------------- Controls
                    DockFrame {
                        id: controlsDock
                        width: parent.width
                        height: 244
                        tabs: ["Controls"]
                        activeTab: 0

                        Column {
                            anchors.fill: parent
                            spacing: 10

                            Row {
                                width: parent.width
                                spacing: 8

                                Text {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: "STREAM CONTROLS"
                                    color: Theme.uppercaseHeaders ? Theme.text : Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Math.round(9)
                                    font.weight: Font.DemiBold
                                    font.letterSpacing: 1
                                }
                                Item { width: parent.width - 330; height: 1 }
                                Text {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: "PROFILE  MAIN · 1080p60"
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Math.round(9)
                                }
                            }

                            Row {
                                spacing: 8
                                SpikeButton { text: "Start Streaming"; primary: true; implicitWidth: 138 }
                                SpikeButton { text: "Start Recording"; danger: true; implicitWidth: 122 }
                                SpikeButton { text: "Replay"; implicitWidth: 74 }
                                SpikeButton { text: "Virtual Cam"; implicitWidth: 96 }
                                SpikeButton { text: "Studio Mode"; implicitWidth: 118 }
                            }

                            Rectangle {
                                width: parent.width
                                height: 1
                                color: Theme.lineSoft
                            }

                            Row {
                                width: parent.width
                                spacing: 28

                                Column {
                                    width: 210
                                    spacing: 4
                                    Row {
                                        width: parent.width
                                        Text {
                                            text: "MIC GAIN"
                                            color: Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Math.round(9)
                                            font.weight: Font.DemiBold
                                            font.letterSpacing: 0.8
                                        }
                                        Item { width: parent.width - 100; height: 1 }
                                        Text {
                                            text: "+4.5 dB"
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Math.round(9)
                                        }
                                    }
                                    SpikeSlider { width: parent.width; from: -24; to: 12; value: 4.5 }
                                }

                                Column {
                                    width: 210
                                    spacing: 4
                                    Row {
                                        width: parent.width
                                        Text {
                                            text: "MASTER"
                                            color: Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Math.round(9)
                                            font.weight: Font.DemiBold
                                            font.letterSpacing: 0.8
                                        }
                                        Item { width: parent.width - 100; height: 1 }
                                        Text {
                                            text: "-1.0 dB"
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Math.round(9)
                                        }
                                    }
                                    SpikeSlider { width: parent.width; from: -60; to: 6; value: -1 }
                                }

                                Column {
                                    width: 210
                                    spacing: 4
                                    Row {
                                        width: parent.width
                                        Text {
                                            text: "MONITOR"
                                            color: Theme.faint
                                            font.family: Theme.uiFont
                                            font.pixelSize: Math.round(9)
                                            font.weight: Font.DemiBold
                                            font.letterSpacing: 0.8
                                        }
                                        Item { width: parent.width - 100; height: 1 }
                                        Text {
                                            text: "-8.0 dB"
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Math.round(9)
                                        }
                                    }
                                    SpikeSlider { width: parent.width; from: -60; to: 0; value: -8 }
                                }
                            }

                            Row {
                                spacing: 6
                                Rectangle {
                                    width: 8; height: 8; radius: 4
                                    anchors.verticalCenter: parent.verticalCenter
                                    color: Theme.ok
                                }
                                Text {
                                    text: "Encoder ready · 2 outputs · VST3 audio chain loaded"
                                    color: Theme.faint
                                    font.family: Theme.uiFont
                                    font.pixelSize: Math.round(Theme.fontCaption)
                                }
                            }
                        }
                    }
                }

                // --------------------------------------------------- Mixer
                DockFrame {
                    id: mixerDock
                    width: 336
                    height: workRow.height
                    tabs: ["Mixer"]
                    activeTab: 0

                    Column {
                        anchors.fill: parent
                        spacing: 8

                        Row {
                            width: parent.width
                            spacing: 6

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: "4 CHANNELS"
                                color: Theme.uppercaseHeaders ? Theme.text : Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Math.round(9)
                                font.weight: Font.DemiBold
                                font.letterSpacing: 1
                            }
                            Item { width: parent.width - 175; height: 1 }
                            SpikeButton { text: "Meters"; implicitHeight: 22; implicitWidth: 72 }
                            SpikeButton { text: "⋯"; implicitHeight: 22; implicitWidth: 28 }
                        }

                        Row {
                            width: parent.width
                            height: parent.height - 34
                            spacing: 8

                            ChannelStrip {
                                width: (parent.width - parent.spacing * 3) / 4
                                height: parent.height
                                label: "Mic"
                                value: 0.72
                                meterLevel: 0.66
                            }
                            ChannelStrip {
                                width: (parent.width - parent.spacing * 3) / 4
                                height: parent.height
                                label: "Game"
                                value: 0.55
                                meterLevel: 0.48
                            }
                            ChannelStrip {
                                width: (parent.width - parent.spacing * 3) / 4
                                height: parent.height
                                label: "Music"
                                value: 0.38
                                meterLevel: 0.30
                                muted: true
                            }
                            ChannelStrip {
                                width: (parent.width - parent.spacing * 3) / 4
                                height: parent.height
                                label: "Aux"
                                value: 0.86
                                meterLevel: 0.82
                            }
                        }
                    }
                }
            }
        }

        StatusBar {
            id: status
            width: parent.width
            height: 30
        }
    }
}
