import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ApplicationWindow {
    id: root
    width: 1280
    height: 820
    visible: true
    title: "Ferrous Studio - Qt shared-texture spike"
    color: "#0a0e14"

    Component.onCompleted: spike.attach(root)

    function syncFormat() {
        const name = spike.formatName
        formatCombo.currentIndex = name === "RGBA16F" ? 1 : (name === "RGBA8" ? 2 : 0)
    }

    Connections {
        target: spike

        function onStatsChanged() { root.syncFormat() }
        function onDemoOpenPopup() { popup.open() }
        function onDemoClosePopup() { popup.close() }
        function onDemoOpenCombo() { overlayCombo.popup.open() }
        function onDemoCloseCombo() { overlayCombo.popup.close() }
        function onDemoShowFloating() { floating.show() }
        function onDemoHideFloating() { floating.hide() }
        function onDemoNarrow() { sidebar.Layout.preferredWidth = 430 }
        function onDemoWide() { sidebar.Layout.preferredWidth = 300 }
    }

    Rectangle {
        id: topBar
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 64
        color: "#101722"

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 16
            anchors.rightMargin: 16
            spacing: 10

            Text {
                text: "FERROUS"
                color: "#eef4fb"
                font.pixelSize: 18
                font.bold: true
                font.letterSpacing: 2.5
            }
            Text {
                text: "Qt Quick / shared D3D11 texture"
                color: "#7f93aa"
                font.pixelSize: 12
            }
            Item { Layout.fillWidth: true }

            Text {
                text: "format"
                color: "#7f93aa"
                font.pixelSize: 11
            }
            ComboBox {
                id: formatCombo
                Layout.preferredWidth: 170
                model: ["BGRA8 (createFrom)", "RGBA16F (createFrom)", "RGBA8 (fromNative)"]
                currentIndex: 0
                onActivated: {
                    if (index === 0) spike.setFormat("bgra8")
                    else if (index === 1) spike.setFormat("rgba16f")
                    else spike.setFormat("rgba8")
                }
            }
            Button {
                text: "Popup"
                onClicked: popup.open()
            }
            Button {
                text: "Floating"
                onClicked: floating.show()
            }
            Button {
                text: "Capture"
                onClicked: spike.capture("manual")
            }
            Button {
                text: "Quit"
                onClicked: spike.quit()
            }
        }
    }

    Text {
        id: stats
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: topBar.bottom
        height: 32
        leftPadding: 16
        rightPadding: 16
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
        text: spike.statsText
        color: "#9fb4cc"
        font.pixelSize: 12
        font.family: "Consolas"
    }

    RowLayout {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: stats.bottom
        anchors.bottom: parent.bottom
        spacing: 0

        Rectangle {
            id: sidebar
            Layout.preferredWidth: 300
            Layout.fillHeight: true
            color: "#0d141e"

            ColumnLayout {
                anchors.fill: parent
                anchors.margins: 16
                spacing: 10

                Text {
                    text: "PREVIEW PIPELINE"
                    color: "#ffcc00"
                    font.pixelSize: 11
                    font.bold: true
                    font.letterSpacing: 1.5
                }
                Text {
                    Layout.fillWidth: true
                    text: "The producer renders off-Qt into an NT-handle texture. "
                          + "The consumer opens it on Qt's D3D11 RHI device and wraps it "
                          + "in a QSGSimpleTextureNode. Popups and floating QML windows "
                          + "now compose over the video."
                    color: "#a9bdd3"
                    font.pixelSize: 12
                    wrapMode: Text.WordWrap
                    lineHeight: 1.25
                }

                Rectangle {
                    Layout.fillWidth: true
                    height: 1
                    color: "#1a2736"
                }

                Text {
                    text: "MAPPING"
                    color: "#5f7a96"
                    font.pixelSize: 10
                    font.bold: true
                    font.letterSpacing: 1.2
                }
                Text {
                    Layout.fillWidth: true
                    text: video.mappingText
                    color: "#c7d8ea"
                    font.pixelSize: 11
                    font.family: "Consolas"
                    wrapMode: Text.WrapAnywhere
                }

                Text {
                    text: "PRODUCER"
                    color: "#5f7a96"
                    font.pixelSize: 10
                    font.bold: true
                    font.letterSpacing: 1.2
                }
                Text {
                    Layout.fillWidth: true
                    text: spike.producerInfo
                    color: "#8fa8c2"
                    font.pixelSize: 11
                    font.family: "Consolas"
                    wrapMode: Text.WrapAnywhere
                }

                Item { Layout.fillHeight: true }

                Rectangle {
                    Layout.fillWidth: true
                    height: 92
                    radius: 8
                    color: "#101c28"
                    border.color: "#1d3145"
                    Column {
                        anchors.fill: parent
                        anchors.margins: 10
                        spacing: 4
                        Text {
                            text: "KEYED MUTEX"
                            color: "#5f7a96"
                            font.pixelSize: 10
                            font.bold: true
                            font.letterSpacing: 1.2
                        }
                        Text {
                            text: "producer 0 -> 1\nconsumer 1 -> 0\nfence owned per Qt frame"
                            color: "#8fa8c2"
                            font.pixelSize: 11
                            font.family: "Consolas"
                            lineHeight: 1.3
                        }
                    }
                }
            }
        }

        Rectangle {
            id: previewContainer
            Layout.fillWidth: true
            Layout.fillHeight: true
            color: "#05080c"

            Rectangle {
                id: previewFrame
                anchors.fill: parent
                anchors.margins: 18
                radius: 18
                color: "#000000"
                border.color: "#22344a"
                border.width: 1
                clip: true

                TextureItem {
                    id: video
                    anchors.fill: parent
                    producer: spike.producer
                }

                Rectangle {
                    anchors.top: parent.top
                    anchors.left: parent.left
                    anchors.margins: 12
                    width: overlayLabel.implicitWidth + 18
                    height: 26
                    radius: 6
                    color: "#990b1119"
                    border.color: "#55ffcc00"
                    Text {
                        id: overlayLabel
                        anchors.centerIn: parent
                        text: "QML overlay over imported texture"
                        color: "#ffcc00"
                        font.pixelSize: 11
                    }
                }

                // No always-running QML animation here on purpose: the
                // TextureItem drives the window update at the producer cadence.

                ComboBox {
                    id: overlayCombo
                    anchors.top: parent.top
                    anchors.right: parent.right
                    anchors.margins: 12
                    width: 190
                    z: 20
                    model: ["Overlay frame 1", "Overlay frame 2", "Overlay frame 3"]
                }

                Component.onCompleted: {
                    // Keep the ComboBox popup in-scene so its overlap with the
                    // GPU texture is a true same-scenegraph test.
                    overlayCombo.popup.popupType = Popup.Item
                }
            }
        }
    }

    Popup {
        id: popup
        parent: previewFrame
        width: 360
        height: 196
        x: 90
        y: 96
        padding: 0
        modal: false
        focus: true
        closePolicy: Popup.NoAutoClose
        popupType: Popup.Item

        background: Rectangle {
            color: "#f2ffd84d"
            radius: 12
            border.color: "#ffe066"
            border.width: 2
        }

        contentItem: Column {
            spacing: 8
            anchors.fill: parent
            anchors.margins: 16

            Text {
                text: "QML Popup over GPU texture"
                color: "#111111"
                font.pixelSize: 18
                font.bold: true
            }
            Text {
                width: parent.width
                text: "popupType: Popup.Item. This uses the same Qt Quick "
                      + "scene graph as the imported shared texture, so there is "
                      + "no child-HWND airspace hole."
                color: "#1b1b1b"
                font.pixelSize: 12
                wrapMode: Text.WordWrap
            }
            Rectangle {
                width: 132
                height: 36
                radius: 8
                color: "#1b5e20"
                Text {
                    anchors.centerIn: parent
                    text: "INSIDE QML"
                    color: "#ffffff"
                    font.pixelSize: 11
                    font.bold: true
                }
            }
        }
    }

    Window {
        id: floating
        transientParent: root
        flags: Qt.Tool | Qt.FramelessWindowHint
        width: 430
        height: 150
        color: "transparent"
        visible: false
        x: root.x + 360
        y: root.y + 250

        Rectangle {
            anchors.fill: parent
            color: "#ee0d1a26"
            radius: 14
            border.color: "#66ffcc00"
            border.width: 2

            Column {
                anchors.centerIn: parent
                spacing: 6
                Text {
                    text: "Floating QML Window"
                    color: "#ffcc00"
                    font.pixelSize: 18
                    font.bold: true
                }
                Text {
                    text: "A separate top-level QWindow sitting over the texture"
                    color: "#cfe0f0"
                    font.pixelSize: 12
                }
            }
        }
    }
}
