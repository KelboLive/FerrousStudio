import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ApplicationWindow {
    id: root
    width: 1280
    height: 820
    minimumWidth: 900
    minimumHeight: 600
    visible: true
    x: spikeDemoMode ? 40 : 120
    y: spikeDemoMode ? 40 : 90
    flags: spikeDemoMode ? (Qt.Window | Qt.WindowStaysOnTopHint) : Qt.Window
    title: qsTr("Ferrous · native child-HWND preview spike (Qt 6.8.3 / D3D11)")
    color: "#0e1116"

    property real nudge: 0
    property real previewPreferredWidth: 800
    property int demoStep: 0

    Component.onCompleted: {
        previewBridge.attach(root, previewArea)
        if (spikeDemoMode) {
            root.requestActivate()
            console.log("[qml] demo mode active")
        }
    }

    header: ToolBar {
        height: 48
        background: Rectangle { color: "#151a23" }

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 14
            anchors.rightMargin: 14
            spacing: 14

            Label {
                text: qsTr("FERROUS  ·  native child-HWND preview spike")
                color: "#e7edf7"
                font.pixelSize: 14
                font.bold: true
                font.letterSpacing: 0.6
            }

            Rectangle {
                width: 8
                height: 8
                radius: 4
                color: "#72d572"
            }

            Label {
                text: qsTr("Qt Quick / D3D11 RHI")
                color: "#8b9bb3"
                font.pixelSize: 12
            }

            Item { Layout.fillWidth: true }

            Label {
                text: qsTr("childFPS %1").arg(previewBridge.fps.toFixed(1))
                color: "#7fd1ff"
                font.family: "Consolas"
                font.pixelSize: 13
                font.bold: true
            }
        }
    }

    footer: Rectangle {
        height: 74
        color: "#151a23"

        ColumnLayout {
            anchors.fill: parent
            anchors.leftMargin: 14
            anchors.rightMargin: 14
            anchors.topMargin: 7
            anchors.bottomMargin: 7
            spacing: 4

            Label {
                Layout.fillWidth: true
                text: previewBridge.mappingText
                color: "#aebdd3"
                elide: Text.ElideRight
                font.family: "Consolas"
                font.pixelSize: 11
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 18

                Label {
                    text: qsTr("UI event-loop max gap: %1 ms").arg(previewBridge.uiMaxGapMs.toFixed(1))
                    color: "#9fb0c8"
                    font.family: "Consolas"
                    font.pixelSize: 11
                }

                Label {
                    Layout.fillWidth: true
                    text: qsTr("renderer: %1").arg(previewBridge.rendererInfo)
                    color: "#7f8ea6"
                    elide: Text.ElideRight
                    font.family: "Consolas"
                    font.pixelSize: 11
                }
            }
        }
    }

    SplitView {
        id: split
        anchors.fill: parent
        orientation: Qt.Horizontal

        handle: Rectangle {
            implicitWidth: 6
            color: SplitHandle.pressed ? "#4da3ff"
                   : (SplitHandle.hovered ? "#39527a" : "#242b38")
            Behavior on color { ColorAnimation { duration: 100 } }
        }

        Pane {
            id: previewPane
            SplitView.minimumWidth: 420
            SplitView.preferredWidth: root.previewPreferredWidth
            padding: 0
            background: Rectangle { color: "#0a0d12" }

            Item {
                anchors.fill: parent

                // Bright frame: visible through the rounded corners clipped out
                // of the native child surface by SetWindowRgn.
                Rectangle {
                    id: frame
                    x: 18 + root.nudge
                    y: 18
                    width: parent.width - 36
                    height: parent.height - 36
                    radius: 21
                    color: "#25324a"
                    border.width: 2
                    border.color: "#6286bd"

                    Behavior on x {
                        NumberAnimation { duration: 220; easing.type: Easing.OutCubic }
                    }

                    Label {
                        anchors.centerIn: parent
                        text: qsTr("QML placeholder — the native child HWND should cover this")
                        color: "#7e93b5"
                        font.pixelSize: 13
                    }

                    // The native child is parented to (and sized from) this item.
                    Rectangle {
                        id: previewArea
                        objectName: "previewArea"
                        x: 10
                        y: 10
                        width: frame.width - 20
                        height: frame.height - 20
                        radius: 16
                        color: "#04060a"
                    }

                    Label {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.leftMargin: 16
                        anchors.topMargin: 12
                        text: qsTr("native child HWND target")
                        color: "#93a9cc"
                        font.pixelSize: 10
                        font.letterSpacing: 0.8
                        opacity: 0.8
                    }
                }

                Label {
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 4
                    text: qsTr("rounded corners come from SetWindowRgn on the child HWND")
                    color: "#5d6f8c"
                    font.pixelSize: 10
                }
            }
        }

        Pane {
            id: controlsPane
            SplitView.minimumWidth: 330
            SplitView.preferredWidth: 360
            padding: 18
            background: Rectangle { color: "#10141c" }

            ColumnLayout {
                anchors.fill: parent
                spacing: 12

                Label {
                    text: qsTr("Bridge mechanics")
                    color: "#e7edf7"
                    font.pixelSize: 17
                    font.bold: true
                }

                Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    color: "#93a3ba"
                    font.pixelSize: 12
                    text: qsTr("A WS_CHILD HWND with a 2-buffer DXGI flip-discard swap chain is position-mapped from previewArea's scene rect × DPR. The render thread presents the animated gradient at ~60 fps.")
                }

                Rectangle { Layout.fillWidth: true; height: 1; color: "#242b38" }

                Button {
                    Layout.fillWidth: true
                    text: qsTr("Open overlapping QML popup")
                    onClicked: demoPopup.open()
                }

                Button {
                    Layout.fillWidth: true
                    text: qsTr("Move placeholder (animate x)")
                    onClicked: root.nudge = root.nudge > 0 ? 0 : 64
                }

                Button {
                    Layout.fillWidth: true
                    text: qsTr("Resize splitter (%1 px)").arg(Math.round(root.previewPreferredWidth))
                    onClicked: root.previewPreferredWidth =
                               root.previewPreferredWidth > 850 ? 620 : 980
                }

                Button {
                    Layout.fillWidth: true
                    text: qsTr("Reset layout")
                    onClicked: {
                        root.width = 1280
                        root.height = 820
                        root.previewPreferredWidth = 800
                        root.nudge = 0
                    }
                }

                Rectangle { Layout.fillWidth: true; height: 1; color: "#242b38" }

                Label {
                    text: qsTr("Airspace expectation")
                    color: "#e7edf7"
                    font.pixelSize: 13
                    font.bold: true
                }

                Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    color: "#9fb0c8"
                    font.pixelSize: 12
                    text: qsTr("The native child is composited above the Qt Quick surface, so a QML Popup drawn inside the same window is hidden wherever the child overlaps it. Clicks on the child also bypass QML. Only a separate native popup window would sit above the child.")
                }

                ComboBox {
                    Layout.fillWidth: true
                    model: [qsTr("Native child HWND (current)"),
                            qsTr("Shared D3D12 texture"),
                            qsTr("CPU readback")]
                }

                Item { Layout.fillHeight: true }

                Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    color: "#66758c"
                    font.pixelSize: 10
                    text: qsTr("Screenshots written by --demo: docked, resized, moved, popup-overlap, restored.")
                }
            }
        }
    }

    Popup {
        id: demoPopup
        parent: Overlay.overlay
        popupType: Popup.Item
        width: 430
        height: 286
        modal: false
        focus: true
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

        readonly property point anchorPoint: previewArea.mapToItem(
            root.contentItem, Math.max(24, previewArea.width - 150), 110)

        x: Math.round(anchorPoint.x)
        y: Math.round(anchorPoint.y)

        background: Rectangle {
            color: "#f4c65c"
            radius: 14
            border.width: 2
            border.color: "#fff0bf"
        }

        contentItem: ColumnLayout {
            anchors.fill: parent
            anchors.margins: 18
            spacing: 8

            Label {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignRight
                text: qsTr("AIRSPACE →")
                color: "#5a3b00"
                font.pixelSize: 11
                font.bold: true
                font.letterSpacing: 1.2
            }

            Label {
                Layout.fillWidth: true
                text: qsTr("QML Popup (in-window)")
                color: "#1d1a12"
                font.pixelSize: 20
                font.bold: true
            }

            Label {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                color: "#312a1b"
                font.pixelSize: 12
                text: qsTr("This popup overlaps the native child. The child HWND is composited above it, so the overlapped part disappears; the strip outside the child stays visible.")
            }

            ComboBox {
                Layout.fillWidth: true
                model: [qsTr("Native child HWND (current)"),
                        qsTr("Shared D3D12 texture"),
                        qsTr("CPU readback")]
            }

            Item { Layout.fillHeight: true }
        }
    }

    // Automated evidence run: resize window, resize splitter, move item, open
    // popup, capture PrintWindow + screen grabs, then quit cleanly.
    Timer {
        id: demoTimer
        interval: 1000
        repeat: true
        running: spikeDemoMode
        onTriggered: {
            switch (root.demoStep) {
            case 0:
                // Let the D3D11 debug device, shader compile and first presents
                // settle; the very first capture at t=1 s used to catch a white
                // (not yet presented) swap chain.
                break
            case 1:
                previewBridge.capture("01_docked")
                break
            case 2:
                root.width = 1400
                root.height = 900
                break
            case 3:
                root.previewPreferredWidth = 980
                break
            case 4:
                previewBridge.capture("02_resized_splitter")
                break
            case 5:
                root.nudge = 64
                break
            case 6:
                previewBridge.capture("03_moved_placeholder")
                break
            case 7:
                demoPopup.open()
                break
            case 8:
                previewBridge.capture("04_popup_overlap")
                break
            case 9:
                demoPopup.close()
                root.nudge = 0
                root.previewPreferredWidth = 820
                root.width = 1280
                root.height = 820
                break
            case 10:
                previewBridge.capture("05_restored")
                break
            case 11:
                demoTimer.stop()
                Qt.quit()
                break
            }
            root.demoStep += 1
        }
    }
}
