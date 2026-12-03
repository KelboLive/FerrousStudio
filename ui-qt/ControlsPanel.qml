import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Right Controls dock: three tabs of source/output parameters. The controls
// are live QML values only; they are intentionally not wired to the engine in
// Phase 1 (see README TODOs).
Rectangle {
    id: root

    property string sceneName: "Main Scene"

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                text: "CONTROLS"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                implicitWidth: sceneTag.implicitWidth + 12
                height: 18
                radius: Theme.radiusSm
                color: Theme.surface
                border.width: 1
                border.color: Theme.border

                Text {
                    id: sceneTag
                    anchors.centerIn: parent
                    text: root.sceneName
                    color: Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: 9
                    elide: Text.ElideRight
                    width: Math.min(implicitWidth, 120)
                }
            }
        }

        TabBar {
            id: tabs
            Layout.fillWidth: true
            spacing: 2
            background: Rectangle { color: "transparent" }

            TabBtn { text: "Video" }
            TabBtn { text: "Audio" }
            TabBtn { text: "Output" }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: tabs.currentIndex

            // ---------------------------------------------------------- Video
            ColumnLayout {
                spacing: 4

                ParamRow { label: "Exposure"; from: -100; to: 100; value: 8 }
                ParamRow { label: "Contrast"; from: 0; to: 200; value: 108 }
                ParamRow { label: "Saturation"; from: 0; to: 200; value: 116 }
                ParamRow { label: "Gamma"; from: 50; to: 250; value: 100 }
                ParamRow { label: "Temperature"; from: 2000; to: 12000; value: 6500; suffix: " K" }
                ParamRow { label: "Sharpness"; from: 0; to: 100; value: 24 }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    Layout.topMargin: 4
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
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                    elide: Text.ElideRight
                }
            }

            // ---------------------------------------------------------- Audio
            ColumnLayout {
                spacing: 4

                ParamRow { label: "Mic Gain"; from: -60; to: 20; value: -6; suffix: " dB"; decimals: 1 }
                ParamRow { label: "Desktop Gain"; from: -60; to: 20; value: -12; suffix: " dB"; decimals: 1 }
                ParamRow { label: "Monitor"; from: 0; to: 100; value: 40 }
                ParamRow { label: "Noise Gate"; from: -60; to: 0; value: -38; suffix: " dB" }
                ParamRow { label: "Compressor"; from: 0; to: 100; value: 30 }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    Layout.topMargin: 4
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
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                }
            }

            // --------------------------------------------------------- Output
            ColumnLayout {
                spacing: 4

                ParamRow { label: "Video Bitrate"; from: 1000; to: 20000; value: 8000; suffix: " kbps" }
                ParamRow { label: "Keyframe Interval"; from: 1; to: 10; value: 2; suffix: " s" }
                ParamRow { label: "Audio Bitrate"; from: 64; to: 320; value: 160; suffix: " kbps" }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    Layout.topMargin: 4

                    Rectangle {
                        implicitWidth: encoderTag.implicitWidth + 12
                        height: 18
                        radius: Theme.radiusSm
                        color: Theme.surface
                        border.width: 1
                        border.color: Theme.border

                        Text {
                            id: encoderTag
                            anchors.centerIn: parent
                            text: "ENCODER"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: 9
                            font.letterSpacing: 1
                        }
                    }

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
                    FerrousButton { Layout.fillWidth: true; text: "1080p60"; selected: true }
                    FerrousButton { Layout.fillWidth: true; text: "1440p60" }
                }

                Item { Layout.fillHeight: true }

                Text {
                    Layout.fillWidth: true
                    text: "NVIDIA GeForce RTX 4070 Ti SUPER"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 10
                    elide: Text.ElideRight
                }
            }
        }
    }
}
