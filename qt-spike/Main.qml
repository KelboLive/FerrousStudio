import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Static, Ferrous-like dashboard used to measure retained-mode repaint cost.
// Layout: 54 px toolbar / 240 px Scenes+Sources / centre preview / 330 px
// Controls tabs / 180 px mixer, in a 1440x860 dark window.
ApplicationWindow {
    id: root

    width: benchWidth
    height: benchHeight
    minimumWidth: 1100
    minimumHeight: 700
    visible: true
    title: "Ferrous Studio — Qt/QML hover benchmark"
    color: Theme.bg

    component SectionLabel: Text {
        font.family: Theme.uiFont
        font.pixelSize: 10
        font.letterSpacing: 1.2
        font.bold: true
        color: Theme.textDim
    }

    // Render-rate probe, only visible with FERROUS_BENCH_STRESS=1. Off in all
    // benchmark runs; used once to establish the maximum present rate.
    Rectangle {
        visible: benchStress
        width: 8
        height: 8
        radius: 4
        y: parent.height - 16
        color: Theme.accent
        NumberAnimation on x {
            running: benchStress
            loops: Animation.Infinite
            from: 0
            to: 1420
            duration: 1200
        }
    }

    component SmallChip: Rectangle {
        property string label: ""
        implicitWidth: chipText.implicitWidth + 16
        implicitHeight: 20
        radius: 4
        color: Theme.surface
        border.color: Theme.line
        Text {
            id: chipText
            anchors.centerIn: parent
            text: parent.label
            color: Theme.textDim
            font.family: Theme.uiFont
            font.pixelSize: 9
            font.letterSpacing: 0.6
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // ---------------------------------------------------------------- top
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 54
            color: Theme.panel

            Rectangle {
                anchors.bottom: parent.bottom
                width: parent.width
                height: 1
                color: Theme.line
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 14
                anchors.rightMargin: 14
                spacing: 10

                Rectangle {
                    width: 26
                    height: 26
                    radius: 7
                    color: Theme.accent
                    Text {
                        anchors.centerIn: parent
                        text: "F"
                        color: "#161006"
                        font.family: Theme.uiFont
                        font.pixelSize: 16
                        font.bold: true
                    }
                }

                Text {
                    text: "Ferrous Studio"
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: 14
                    font.bold: true
                }

                Text {
                    text: "1.1.6 · qt spike"
                    color: Theme.textDim
                    font.family: Theme.uiFont
                    font.pixelSize: 11
                }

                Rectangle {
                    Layout.leftMargin: 8
                    Layout.rightMargin: 4
                    width: 1
                    height: 20
                    color: Theme.line
                }

                FerrousButton { text: "Open Project" }
                FerrousButton { text: "Scene"; checkable: true; checked: true }
                FerrousButton { text: "Sources" }
                FerrousButton { text: "Layout" }

                Item { Layout.fillWidth: true }

                SmallChip { label: "LIVE" }

                FerrousButton {
                    text: "● Record"
                    accent: true
                }
                FerrousButton { text: "Settings" }
            }
        }

        // --------------------------------------------------------------- main
        RowLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.margins: 10
            spacing: 10

            // ------------------------------------------------------------ left
            Rectangle {
                Layout.preferredWidth: 240
                Layout.fillHeight: true
                color: Theme.panel
                radius: 8
                border.color: Theme.line

                ColumnLayout {
                    anchors.fill: parent
                    anchors.margins: 10
                    spacing: 5

                    RowLayout {
                        Layout.fillWidth: true
                        SectionLabel { text: "SCENES" }
                        Item { Layout.fillWidth: true }
                        Text {
                            text: "6"
                            color: Theme.textDim
                            font.family: Theme.uiFont
                            font.pixelSize: 10
                        }
                    }

                    ListView {
                        Layout.fillWidth: true
                        Layout.preferredHeight: 6 * 30 + 4
                        clip: true
                        interactive: false
                        model: ["Main Scene", "Interview", "Gameplay", "Tutorial", "BRB", "Ending"]
                        delegate: SidebarRow {
                            width: ListView.view.width
                            label: modelData
                            selected: index === 0
                            dot: index === 0
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        height: 1
                        color: Theme.line
                        Layout.topMargin: 4
                        Layout.bottomMargin: 4
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        SectionLabel { text: "SOURCES" }
                        Item { Layout.fillWidth: true }
                        Text {
                            text: "9"
                            color: Theme.textDim
                            font.family: Theme.uiFont
                            font.pixelSize: 10
                        }
                    }

                    ListView {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        clip: true
                        interactive: false
                        model: [
                            { name: "Display Capture", meta: "1920×1080" },
                            { name: "Game Capture", meta: "1080p60" },
                            { name: "Camera", meta: "60 fps" },
                            { name: "Mic/Aux", meta: "48 kHz" },
                            { name: "Desktop Audio", meta: "stereo" },
                            { name: "Overlay", meta: "png" },
                            { name: "Chat", meta: "browser" },
                            { name: "Alerts", meta: "browser" },
                            { name: "Ferrous Link", meta: "idle" }
                        ]
                        delegate: SidebarRow {
                            width: ListView.view.width
                            label: modelData.name
                            meta: modelData.meta
                            selected: index === 0
                            dot: index === 0
                        }
                    }

                    FerrousButton {
                        Layout.fillWidth: true
                        text: "+ Add Source"
                    }
                }
            }

            // ---------------------------------------------------------- centre
            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                color: "#0b0d11"
                radius: 8
                border.color: Theme.line

                Rectangle {
                    anchors.centerIn: parent
                    width: Math.min(parent.width - 40, (parent.height - 64) * 16 / 9)
                    height: width * 9 / 16
                    color: "#0e1218"
                    radius: 4
                    border.width: 1
                    border.color: "#222936"

                    Text {
                        anchors.centerIn: parent
                        text: "PREVIEW"
                        color: "#39424f"
                        font.family: Theme.uiFont
                        font.pixelSize: 34
                        font.bold: true
                        font.letterSpacing: 4
                    }

                    Text {
                        anchors.horizontalCenter: parent.horizontalCenter
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: 14
                        text: "Display Capture · 1920 × 1080"
                        color: "#4a5566"
                        font.family: Theme.uiFont
                        font.pixelSize: 12
                    }
                }

                RowLayout {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    anchors.margins: 12
                    spacing: 10

                    Text {
                        text: "60.0 fps"
                        color: Theme.meter
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }
                    Text {
                        text: "1920 × 1080"
                        color: Theme.textDim
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }
                    Item { Layout.fillWidth: true }
                    Text {
                        text: "12.4 ms · 0 dropped"
                        color: Theme.textDim
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }
                }
            }

            // ----------------------------------------------------------- right
            Rectangle {
                Layout.preferredWidth: 330
                Layout.fillHeight: true
                color: Theme.panel
                radius: 8
                border.color: Theme.line

                ColumnLayout {
                    anchors.fill: parent
                    anchors.margins: 10
                    spacing: 8

                    TabBar {
                        id: tabs
                        Layout.fillWidth: true
                        spacing: 2
                        background: Rectangle { color: "transparent" }

                        TabBtn { text: "Video" }
                        TabBtn { text: "Audio" }
                        TabBtn { text: "Output" }
                        TabBtn { text: "Filters" }
                    }

                    StackLayout {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        currentIndex: tabs.currentIndex

                        // Video
                        ColumnLayout {
                            spacing: 6
                            ParamRow { label: "Exposure"; from: -100; to: 100; value: 8 }
                            ParamRow { label: "Contrast"; from: 0; to: 200; value: 108 }
                            ParamRow { label: "Saturation"; from: 0; to: 200; value: 116 }
                            ParamRow { label: "Gamma"; from: 50; to: 250; value: 100 }
                            ParamRow { label: "Temperature"; from: 2000; to: 12000; value: 6500; suffix: " K" }
                            ParamRow { label: "Sharpness"; from: 0; to: 100; value: 24 }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "Auto" }
                                FerrousButton { Layout.fillWidth: true; text: "Reset" }
                            }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "HDR"; checkable: true; checked: true }
                                FerrousButton { Layout.fillWidth: true; text: "Color Correct"; checkable: true }
                            }
                            Item { Layout.fillHeight: true }
                            Text {
                                Layout.fillWidth: true
                                text: "Display Capture · NV12 · Rec.709"
                                color: Theme.textDim
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                                elide: Text.ElideRight
                            }
                        }

                        // Audio
                        ColumnLayout {
                            spacing: 6
                            ParamRow { label: "Mic Gain"; from: -60; to: 20; value: -6; suffix: " dB" }
                            ParamRow { label: "Desktop Gain"; from: -60; to: 20; value: -12; suffix: " dB" }
                            ParamRow { label: "Monitor"; from: 0; to: 100; value: 40 }
                            ParamRow { label: "Noise Gate"; from: -60; to: 0; value: -38; suffix: " dB" }
                            ParamRow { label: "Compressor"; from: 0; to: 100; value: 30 }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "Mute Mic"; checkable: true }
                                FerrousButton { Layout.fillWidth: true; text: "Monitor"; checkable: true }
                            }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "Filters" }
                                FerrousButton { Layout.fillWidth: true; text: "Advanced" }
                            }
                            Item { Layout.fillHeight: true }
                            Text {
                                Layout.fillWidth: true
                                text: "48 kHz · stereo · AAC 160 kbps"
                                color: Theme.textDim
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                            }
                        }

                        // Output
                        ColumnLayout {
                            spacing: 6
                            ParamRow { label: "Video Bitrate"; from: 1000; to: 20000; value: 8000; suffix: " kbps" }
                            ParamRow { label: "Keyframe Interval"; from: 1; to: 10; value: 2; suffix: " s" }
                            ParamRow { label: "Audio Bitrate"; from: 64; to: 320; value: 160; suffix: " kbps" }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                SmallChip { label: "ENCODER" }
                                Item { Layout.fillWidth: true }
                                Text {
                                    text: "NVENC H.264"
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: 11
                                }
                            }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "Stream"; checkable: true }
                                FerrousButton { Layout.fillWidth: true; text: "Record"; checkable: true; checked: true }
                                FerrousButton { Layout.fillWidth: true; text: "Replay" }
                            }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "1080p60" }
                                FerrousButton { Layout.fillWidth: true; text: "1440p60" }
                            }
                            Item { Layout.fillHeight: true }
                            Text {
                                Layout.fillWidth: true
                                text: "NVIDIA GeForce RTX 4070 Ti SUPER"
                                color: Theme.textDim
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                            }
                        }

                        // Filters
                        ColumnLayout {
                            spacing: 6
                            ParamRow { label: "LUT Mix"; from: 0; to: 100; value: 65 }
                            ParamRow { label: "Denoise"; from: 0; to: 100; value: 12 }
                            ParamRow { label: "Deblock"; from: 0; to: 100; value: 0 }
                            ParamRow { label: "Opacity"; from: 0; to: 100; value: 100 }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                SmallChip { label: "LUT" }
                                Item { Layout.fillWidth: true }
                                Text {
                                    text: "Ferrous · Warm.cube"
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: 11
                                }
                            }
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                FerrousButton { Layout.fillWidth: true; text: "Add Filter" }
                                FerrousButton { Layout.fillWidth: true; text: "Remove" }
                            }
                            Item { Layout.fillHeight: true }
                            Text {
                                Layout.fillWidth: true
                                text: "3 filters · GPU colour pipeline"
                                color: Theme.textDim
                                font.family: Theme.uiFont
                                font.pixelSize: 10
                            }
                        }
                    }
                }
            }
        }

        // -------------------------------------------------------------- mixer
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 180
            Layout.leftMargin: 10
            Layout.rightMargin: 10
            Layout.bottomMargin: 10
            color: Theme.panel
            radius: 8
            border.color: Theme.line

            RowLayout {
                anchors.fill: parent
                anchors.margins: 10
                spacing: 14

                ChannelStrip {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    label: "MIC"
                    level: 68
                    meter: 0.45
                    gain: -6.0
                }
                ChannelStrip {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    label: "DESKTOP"
                    level: 76
                    meter: 0.62
                    gain: -12.0
                }
                ChannelStrip {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    label: "GAME"
                    level: 64
                    meter: 0.38
                    gain: -9.5
                }
                ChannelStrip {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    label: "CAMERA"
                    level: 52
                    meter: 0.0
                    gain: -3.0
                }
                ChannelStrip {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    label: "MUSIC"
                    level: 45
                    meter: 0.20
                    gain: -18.0
                }
                ChannelStrip {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    label: "AUX"
                    level: 60
                    meter: 0.0
                    gain: -60.0
                }

                Rectangle {
                    width: 1
                    Layout.fillHeight: true
                    color: Theme.line
                }

                ColumnLayout {
                    Layout.preferredWidth: 120
                    Layout.fillHeight: true
                    spacing: 4

                    SectionLabel { text: "MASTER" }

                    Item { Layout.fillHeight: true }

                    Text {
                        text: "-4.6 dB"
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: 18
                        font.bold: true
                    }
                    Text {
                        text: "peak -3.1 dB"
                        color: Theme.textDim
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }
                    Text {
                        text: "48 kHz · 2 ch"
                        color: Theme.textDim
                        font.family: Theme.uiFont
                        font.pixelSize: 10
                    }
                }
            }
        }
    }
}
