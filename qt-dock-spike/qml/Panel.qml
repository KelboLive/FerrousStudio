import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Rectangle {
    id: panel

    property string heading: ""
    property string kind: ""
    property color accent: "#e08b63"
    property var kddockwidgets_min_size: Qt.size(180, 120)

    readonly property color textBright: "#e7e9ee"
    readonly property color textDim: "#8b919d"
    readonly property color line: "#262a31"

    implicitWidth: 260
    implicitHeight: 180
    color: "#131519"
    border.color: "#20232a"
    border.width: 1

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 10
        spacing: 8

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Rectangle {
                width: 3
                height: 13
                radius: 1
                color: panel.accent
            }
            Text {
                text: panel.heading
                color: panel.textDim
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.5
            }
            Item { Layout.fillWidth: true }
            Rectangle {
                width: 6
                height: 6
                radius: 3
                color: "#5fbf8f"
            }
        }

        // ---------------------------------------------------------------- scenes
        ColumnLayout {
            visible: panel.kind === "scenes"
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 6

            Repeater {
                model: [
                    { name: "Scene 01 · Cold open", tag: "LIVE", tint: "#3f5b52" },
                    { name: "Scene 02 · Interview", tag: "CUE", tint: "#4a4359" },
                    { name: "Scene 03 · B-roll", tag: "", tint: "#414a58" },
                    { name: "Scene 04 · Outro", tag: "", tint: "#443c39" }
                ]
                delegate: Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 48
                    radius: 5
                    color: "#191c21"
                    border.color: modelData.tag === "LIVE" ? panel.accent : panel.line

                    RowLayout {
                        anchors.fill: parent
                        anchors.margins: 6
                        spacing: 8

                        Rectangle {
                            width: 52
                            height: 34
                            radius: 3
                            color: modelData.tint
                            Rectangle {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.margins: 3
                                width: 8
                                height: 4
                                color: "#0f1114"
                                opacity: 0.6
                            }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1
                            Text {
                                text: modelData.name
                                color: panel.textBright
                                font.pixelSize: 11
                            }
                            Text {
                                text: "1920×1080 · 59.94"
                                color: panel.textDim
                                font.pixelSize: 9
                            }
                        }
                        Text {
                            visible: modelData.tag.length > 0
                            text: modelData.tag
                            color: modelData.tag === "LIVE" ? panel.accent : panel.textDim
                            font.pixelSize: 8
                            font.bold: true
                            font.letterSpacing: 1
                        }
                    }
                }
            }
            Item { Layout.fillHeight: true }
        }

        // --------------------------------------------------------------- sources
        ColumnLayout {
            visible: panel.kind === "sources"
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 6

            Repeater {
                model: [
                    { name: "OBS Virtual Camera", meta: "1080p60 · active", on: true },
                    { name: "NDI · Studio PC", meta: "192.168.1.24", on: true },
                    { name: "SRT · Remote guest", meta: "eu-west · 2.4 Mbps", on: false },
                    { name: "Image · Logo loop", meta: "PNG sequence", on: true }
                ]
                delegate: Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 42
                    radius: 5
                    color: "#191c21"
                    RowLayout {
                        anchors.fill: parent
                        anchors.margins: 8
                        spacing: 8
                        Rectangle {
                            width: 22
                            height: 22
                            radius: 4
                            color: modelData.on ? "#2e3a35" : "#23262d"
                            Text {
                                anchors.centerIn: parent
                                text: panel.kind === "sources" ? "◉" : "·"
                                color: modelData.on ? "#6fd3a2" : "#666c77"
                                font.pixelSize: 10
                            }
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            Text {
                                text: modelData.name
                                color: panel.textBright
                                font.pixelSize: 11
                            }
                            Text {
                                text: modelData.meta
                                color: panel.textDim
                                font.pixelSize: 9
                            }
                        }
                        Text {
                            text: modelData.on ? "ON" : "OFF"
                            color: modelData.on ? "#6fd3a2" : "#666c77"
                            font.pixelSize: 8
                            font.bold: true
                        }
                    }
                }
            }
            Item { Layout.fillHeight: true }
        }

        // --------------------------------------------------------------- preview
        Rectangle {
            visible: panel.kind === "preview"
            Layout.fillWidth: true
            Layout.fillHeight: true
            color: "#08090b"
            border.color: "#2a2e36"

            Rectangle {
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.margins: 8
                width: programLabel.width + 14
                height: 20
                radius: 3
                color: "#2a1d19"
                Text {
                    id: programLabel
                    anchors.centerIn: parent
                    text: "PROGRAM"
                    color: panel.accent
                    font.pixelSize: 8
                    font.bold: true
                    font.letterSpacing: 1.2
                }
            }

            Rectangle {
                anchors.centerIn: parent
                width: Math.min(parent.width - 80, (parent.height - 60) * 16 / 9)
                height: width * 9 / 16
                color: "#0e1116"
                border.color: "#252a33"

                Rectangle {
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.verticalCenter: parent.verticalCenter
                    width: 1
                    height: parent.height
                    color: "#1c2027"
                }
                Rectangle {
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.verticalCenter: parent.verticalCenter
                    width: parent.width
                    height: 1
                    color: "#1c2027"
                }
                Text {
                    anchors.centerIn: parent
                    text: "PREVIEW"
                    color: "#3a404b"
                    font.pixelSize: 18
                    font.bold: true
                    font.letterSpacing: 5
                }
            }

            Text {
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                anchors.margins: 8
                text: "1920 × 1080 · 59.94 fps · 0 dropped"
                color: "#6e7480"
                font.pixelSize: 9
            }
        }

        // -------------------------------------------------------------- controls
        ColumnLayout {
            visible: panel.kind === "controls"
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 10

            Repeater {
                model: [
                    { label: "Master gain", value: 0.72, readout: "-3.2 dB" },
                    { label: "Preview opacity", value: 0.88, readout: "88%" },
                    { label: "Background blur", value: 0.35, readout: "12 px" }
                ]
                delegate: ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 3
                    RowLayout {
                        Layout.fillWidth: true
                        Text {
                            text: modelData.label
                            color: panel.textBright
                            font.pixelSize: 10
                        }
                        Item { Layout.fillWidth: true }
                        Text {
                            text: modelData.readout
                            color: panel.textDim
                            font.pixelSize: 9
                        }
                    }
                    Slider {
                        Layout.fillWidth: true
                        from: 0
                        to: 1
                        value: modelData.value
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6
                Repeater {
                    model: ["CUT", "AUTO", "FADE"]
                    delegate: Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredHeight: 26
                        radius: 4
                        color: index === 0 ? "#3a2a24" : "#1b1e24"
                        border.color: index === 0 ? panel.accent : panel.line
                        Text {
                            anchors.centerIn: parent
                            text: modelData
                            color: index === 0 ? panel.accent : panel.textDim
                            font.pixelSize: 8
                            font.bold: true
                            font.letterSpacing: 1
                        }
                    }
                }
            }
            Item { Layout.fillHeight: true }
        }

        // ----------------------------------------------------------------- mixer
        RowLayout {
            visible: panel.kind === "mixer"
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 6

            Repeater {
                model: [
                    { name: "CAM 1", level: 0.88 },
                    { name: "CAM 2", level: 0.62 },
                    { name: "MIC", level: 0.74 },
                    { name: "MUSIC", level: 0.45 },
                    { name: "MASTER", level: 0.81 }
                ]
                delegate: ColumnLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    spacing: 4

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        radius: 3
                        color: "#0d0f12"
                        border.color: panel.line

                        Rectangle {
                            anchors.bottom: parent.bottom
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.margins: 3
                            height: (parent.height - 6) * modelData.level
                            radius: 2
                            color: index === 4 ? "#4c6b5c" : "#3b4a56"
                            Rectangle {
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.top: parent.top
                                height: 2
                                color: index === 4 ? "#79d3a7" : "#9fb6c8"
                            }
                        }
                    }
                    Rectangle {
                        Layout.fillWidth: true
                        height: 3
                        radius: 1
                        color: "#252a31"
                        Rectangle {
                            width: parent.width * 0.62
                            height: 3
                            radius: 1
                            color: panel.accent
                        }
                    }
                    Text {
                        Layout.alignment: Qt.AlignHCenter
                        text: modelData.name
                        color: panel.textDim
                        font.pixelSize: 8
                        font.bold: true
                    }
                }
            }
        }

        // ----------------------------------------------------------------- stats
        GridLayout {
            visible: panel.kind === "stats"
            Layout.fillWidth: true
            Layout.fillHeight: true
            columns: 2
            columnSpacing: 6
            rowSpacing: 6

            Repeater {
                model: [
                    { label: "FPS", value: "59.94", unit: "frame" },
                    { label: "CPU", value: "18%", unit: "render" },
                    { label: "DROPPED", value: "0", unit: "frames" },
                    { label: "BITRATE", value: "8.4", unit: "Mbps" }
                ]
                delegate: Rectangle {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    radius: 5
                    color: "#191c21"
                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: 8
                        spacing: 0
                        Text {
                            text: modelData.label
                            color: panel.textDim
                            font.pixelSize: 8
                            font.letterSpacing: 1
                        }
                        Item { Layout.fillHeight: true }
                        Text {
                            text: modelData.value
                            color: panel.textBright
                            font.pixelSize: 17
                            font.bold: true
                        }
                        Text {
                            text: modelData.unit
                            color: "#5e6470"
                            font.pixelSize: 8
                        }
                    }
                }
            }
        }

        // ----------------------------------------------------------- performance
        ColumnLayout {
            visible: panel.kind === "performance"
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 6

            RowLayout {
                Layout.fillWidth: true
                Repeater {
                    model: 26
                    delegate: Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredHeight: 4
                        Layout.alignment: Qt.AlignBottom
                        height: 18 + (index * 37 % 40)
                        color: index % 7 === 0 ? panel.accent : "#36404b"
                    }
                }
            }
            RowLayout {
                Layout.fillWidth: true
                Text {
                    text: "Frame time 16.6 ms"
                    color: panel.textBright
                    font.pixelSize: 10
                }
                Item { Layout.fillWidth: true }
                Text {
                    text: "GPU 42% · VRAM 3.1 GB"
                    color: panel.textDim
                    font.pixelSize: 9
                }
            }
            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                color: "#0f1115"
                border.color: panel.line
                Repeater {
                    model: 6
                    Rectangle {
                        x: 10
                        y: 8 + index * ((parent.height - 16) / 6)
                        width: parent.width - 20
                        height: 1
                        color: "#1d2128"
                    }
                }
                Text {
                    anchors.centerIn: parent
                    text: "frame-time graph"
                    color: "#333944"
                    font.pixelSize: 10
                    font.letterSpacing: 1
                }
            }
        }

        // --------------------------------------------------------------- browser
        ColumnLayout {
            visible: panel.kind === "browser"
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 2

            Repeater {
                model: [
                    { text: "▾ Sequences", indent: 0, strong: true },
                    { text: "Scene 01 · Cold open", indent: 14, strong: false },
                    { text: "Scene 02 · Interview", indent: 14, strong: false },
                    { text: "▾ Media", indent: 0, strong: true },
                    { text: "logo_loop.png", indent: 14, strong: false },
                    { text: "lower_third.mov", indent: 14, strong: false },
                    { text: "▸ Audio", indent: 0, strong: true },
                    { text: "▸ Overlays", indent: 0, strong: true }
                ]
                delegate: Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 22
                    color: index === 1 ? "#20242b" : "transparent"
                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 6 + modelData.indent
                        anchors.verticalCenter: parent.verticalCenter
                        text: modelData.text
                        color: modelData.strong ? panel.textBright : panel.textDim
                        font.pixelSize: 10
                        font.bold: modelData.strong
                    }
                }
            }
            Item { Layout.fillHeight: true }
        }
    }
}
