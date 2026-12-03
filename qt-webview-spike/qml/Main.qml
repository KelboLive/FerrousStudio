import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ApplicationWindow {
    id: root
    width: spikeAuto ? 1440 : 1400
    height: spikeAuto ? 820 : 860
    minimumWidth: 980
    minimumHeight: 640
    visible: true
    x: spikeAuto ? 40 : 120
    y: spikeAuto ? 40 : 80
    flags: spikeAuto ? (Qt.Window | Qt.WindowStaysOnTopHint) : Qt.Window
    title: qsTr("Ferrous — WebView2 dock spike (Qt 6.8.3 / QML)")
    color: "#0b0e13"

    property bool popupShown: false

    function showSpikePopup() { popupShown = true }
    function hideSpikePopup() { popupShown = false }
    function pulseDockWidth() {
        dockPane.SplitView.preferredWidth = 660
        pulseBack.start()
    }

    Timer {
        id: pulseBack
        interval: 450
        onTriggered: dockPane.SplitView.preferredWidth = 540
    }

    Component.onCompleted: {
        bridge.attach(root, browserDock, qmlProbe)
        console.log("[qml] attached browserDock; auto=" + spikeAuto)
        if (spikeAuto)
            root.requestActivate()
    }

    // ------------------------------------------------------------------ shell
    RowLayout {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            Layout.preferredWidth: 208
            Layout.fillHeight: true
            color: "#0e121a"

            ColumnLayout {
                anchors.fill: parent
                anchors.margins: 16
                spacing: 6

                RowLayout {
                    spacing: 10
                    Rectangle {
                        width: 30; height: 30; radius: 8
                        color: "#1b2a3f"
                        border.width: 1
                        border.color: "#3d5b82"
                        Label {
                            anchors.centerIn: parent
                            text: "F"
                            color: "#7fd1ff"
                            font.pixelSize: 16
                            font.bold: true
                        }
                    }
                    ColumnLayout {
                        spacing: 0
                        Label {
                            text: "FERROUS"
                            color: "#eaf1fb"
                            font.pixelSize: 14
                            font.bold: true
                            font.letterSpacing: 1.4
                        }
                        Label {
                            text: "STUDIO"
                            color: "#64748b"
                            font.pixelSize: 9
                            font.letterSpacing: 2.2
                        }
                    }
                    Item { Layout.fillWidth: true }
                }

                Item { Layout.preferredHeight: 18 }

                Label {
                    text: "WORKSPACE"
                    color: "#526176"
                    font.pixelSize: 9
                    font.letterSpacing: 1.4
                }

                                Repeater {
                    model: [
                        { name: "Dashboard", glyph: "▦" },
                        { name: "Sources", glyph: "◉" },
                        { name: "Scenes", glyph: "▤" },
                        { name: "Browser docks", glyph: "◫", current: true },
                        { name: "Settings", glyph: "⚙" }
                    ]
                    Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredHeight: 34
                        radius: 8
                        color: modelData.current === true ? "#172438" : "transparent"
                        border.width: modelData.current === true ? 1 : 0
                        border.color: "#2f4c70"
                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 10
                            anchors.rightMargin: 8
                            spacing: 9
                            Label {
                                text: modelData.glyph
                                color: modelData.current === true ? "#7fd1ff" : "#5f7089"
                                font.pixelSize: 13
                            }
                            Label {
                                Layout.fillWidth: true
                                text: modelData.name
                                color: modelData.current === true ? "#dce8f8" : "#8494aa"
                                font.pixelSize: 12
                                font.bold: modelData.current === true
                            }
                        }
                    }
                }

                Item { Layout.fillHeight: true }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 1
                    color: "#1b2433"
                }

                Label {
                    text: "WEBVIEW2 RUNTIME"
                    color: "#526176"
                    font.pixelSize: 9
                    font.letterSpacing: 1.2
                }
                Label {
                    Layout.fillWidth: true
                    text: bridge.runtimeVersion
                    color: bridge.webReady ? "#8fe3a5" : "#c8a35d"
                    font.family: "Consolas"
                    font.pixelSize: 10
                    elide: Text.ElideMiddle
                }
                Label {
                    text: "Evergreen · " + (spikeAuto ? "auto" : "interactive")
                    color: "#526176"
                    font.pixelSize: 9
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0

            // ---------------------------------------------------------- top bar
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: 50
                color: "#10151f"

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 18
                    anchors.rightMargin: 18
                    spacing: 10

                    Label {
                        text: "Browser dock"
                        color: "#e7eefb"
                        font.pixelSize: 14
                        font.bold: true
                    }
                    Label {
                        text: "/"
                        color: "#3b485c"
                    }
                    Label {
                        text: "native WebView2 child HWND"
                        color: "#8595ad"
                        font.pixelSize: 12
                    }

                    Item { Layout.fillWidth: true }

                    Rectangle {
                        width: 8; height: 8; radius: 4
                        color: bridge.webReady ? "#63d68b" : "#c8a35d"
                    }
                    Label {
                        text: bridge.status
                        color: "#9fb0c6"
                        font.pixelSize: 11
                        elide: Text.ElideRight
                        Layout.maximumWidth: 420
                    }
                }
            }

            // --------------------------------------------------------- content
            SplitView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                orientation: Qt.Horizontal

                handle: Rectangle {
                    implicitWidth: 5
                    color: SplitHandle.pressed ? "#4da3ff"
                           : (SplitHandle.hovered ? "#35527a" : "#1a2230")
                }

                Pane {
                    SplitView.fillWidth: true
                    SplitView.minimumWidth: 420
                    padding: 0
                    background: Rectangle { color: "#0a0d13" }

                    ColumnLayout {
                        anchors.fill: parent
                        anchors.margins: 22
                        spacing: 14

                        RowLayout {
                            Layout.fillWidth: true
                            Label {
                                text: qsTr("Scene 3 — dock probe")
                                color: "#e8f0fc"
                                font.pixelSize: 19
                                font.bold: true
                            }
                            Item { Layout.fillWidth: true }
                            Label {
                                text: spikePhase
                                color: "#6b7c93"
                                font.family: "Consolas"
                                font.pixelSize: 10
                            }
                        }

                        Label {
                            Layout.fillWidth: true
                            wrapMode: Text.WordWrap
                            text: qsTr("The right-hand browser dock is a real Win32 child window created by WebView2 and parented to this QML window's HWND. It is positioned from a QML placeholder, scaled by the device pixel ratio, and clipped with SetWindowRgn.")
                            color: "#8fa0b8"
                            font.pixelSize: 12
                            lineHeight: 1.25
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredHeight: 196
                            radius: 12
                            color: "#0d131d"
                            border.width: 1
                            border.color: "#202c3d"

                            Rectangle {
                                anchors.fill: parent
                                anchors.margins: 16
                                radius: 8
                                gradient: Gradient {
                                    orientation: Gradient.Horizontal
                                    GradientStop { position: 0.0; color: "#122338" }
                                    GradientStop { position: 0.55; color: "#1b3a4d" }
                                    GradientStop { position: 1.0; color: "#2a2340" }
                                }
                                Row {
                                    anchors.centerIn: parent
                                    spacing: 14
                                    Repeater {
                                        model: [0.35, 0.62, 0.46, 0.82, 0.58, 0.71]
                                        Rectangle {
                                            width: 30
                                            height: 26 + modelData * 92
                                            radius: 5
                                            color: Qt.rgba(0.5, 0.8, 1.0, 0.18 + modelData * 0.35)
                                            border.width: 1
                                            border.color: Qt.rgba(0.55, 0.8, 1.0, 0.4)
                                        }
                                    }
                                }
                            }
                            Label {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.margins: 12
                                text: "QML CONTENT (left of dock)"
                                color: "#6f8199"
                                font.pixelSize: 9
                                font.letterSpacing: 1.1
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 10

                            TextField {
                                id: qmlProbe
                                objectName: "qmlProbe"
                                Layout.preferredWidth: 300
                                placeholderText: qsTr("QML focus probe — click and type")
                                color: "#e8f0fc"
                                placeholderTextColor: "#62738c"
                                font.pixelSize: 12
                                selectByMouse: true
                                background: Rectangle {
                                    implicitHeight: 36
                                    radius: 8
                                    color: qmlProbe.activeFocus ? "#122033" : "#0d131d"
                                    border.width: 1
                                    border.color: qmlProbe.activeFocus ? "#4d9de0" : "#263245"
                                }
                                onActiveFocusChanged: console.log(
                                    "[qml] qmlProbe activeFocus=" + activeFocus)
                                onTextChanged: if (text.length > 40) text = text.substring(0, 40)
                            }

                            Button {
                                text: qsTr("Focus web")
                                onClicked: bridge.focusWeb()
                                background: Rectangle {
                                    implicitWidth: 92; implicitHeight: 36; radius: 8
                                    color: parent.down ? "#21456b"
                                           : (parent.hovered ? "#1b3450" : "#15253a")
                                    border.width: 1
                                    border.color: "#31557d"
                                }
                                contentItem: Label {
                                    text: parent.text
                                    color: "#bcd6f2"
                                    font.pixelSize: 12
                                    horizontalAlignment: Text.AlignHCenter
                                    verticalAlignment: Text.AlignVCenter
                                }
                            }

                            Button {
                                text: qsTr("Overlap popup")
                                onClicked: root.showSpikePopup()
                                background: Rectangle {
                                    implicitWidth: 122; implicitHeight: 36; radius: 8
                                    color: parent.down ? "#4c3a1a"
                                           : (parent.hovered ? "#3c2f16" : "#2a2314")
                                    border.width: 1
                                    border.color: "#7a5c24"
                                }
                                contentItem: Label {
                                    text: parent.text
                                    color: "#e7c677"
                                    font.pixelSize: 12
                                    horizontalAlignment: Text.AlignHCenter
                                    verticalAlignment: Text.AlignVCenter
                                }
                            }

                            Button {
                                text: qsTr("Reload")
                                onClicked: bridge.reload()
                                background: Rectangle {
                                    implicitWidth: 78; implicitHeight: 36; radius: 8
                                    color: parent.down ? "#202a38" : "#141b26"
                                    border.width: 1
                                    border.color: "#263245"
                                }
                                contentItem: Label {
                                    text: parent.text
                                    color: "#93a6bf"
                                    font.pixelSize: 12
                                    horizontalAlignment: Text.AlignHCenter
                                    verticalAlignment: Text.AlignVCenter
                                }
                            }

                            Item { Layout.fillWidth: true }
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            radius: 10
                            color: "#0c1119"
                            border.width: 1
                            border.color: "#1c2634"

                            ColumnLayout {
                                anchors.fill: parent
                                anchors.margins: 14
                                spacing: 7
                                Label {
                                    text: "WHAT THIS PROVES"
                                    color: "#5f7089"
                                    font.pixelSize: 9
                                    font.letterSpacing: 1.3
                                }
                                Label {
                                    Layout.fillWidth: true
                                    wrapMode: Text.WordWrap
                                    text: qsTr("• Native child HWND sits above Qt Quick: QML popups cannot cover it.\n• Clicks, wheel and keys go straight to the page.\n• Focus is shared at the Win32 level, not in Qt's focus model.\n• Bounds are physical pixels derived from the QML scene rect × DPR.")
                                    color: "#8293aa"
                                    font.pixelSize: 11
                                    lineHeight: 1.35
                                }
                                Item { Layout.fillHeight: true }
                            }
                        }
                    }
                }

                Pane {
                    id: dockPane
                    SplitView.minimumWidth: 380
                    SplitView.preferredWidth: 540
                    SplitView.fillHeight: true
                    padding: 14
                    background: Rectangle { color: "#0d1119" }

                    ColumnLayout {
                        anchors.fill: parent
                        spacing: 8

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            Label {
                                text: "BROWSER DOCK"
                                color: "#93a6bf"
                                font.pixelSize: 10
                                font.bold: true
                                font.letterSpacing: 1.4
                            }
                            Rectangle {
                                width: 6; height: 6; radius: 3
                                color: bridge.webReady ? "#63d68b" : "#c8a35d"
                            }
                            Label {
                                text: "WebView2 / native child"
                                color: "#5f7089"
                                font.pixelSize: 10
                            }
                            Item { Layout.fillWidth: true }
                            Label {
                                text: "rounded r12"
                                color: "#526176"
                                font.pixelSize: 9
                            }
                        }

                        Rectangle {
                            id: dockFrame
                            Layout.fillWidth: true
                            Layout.fillHeight: true
                            radius: 14
                            color: "#0b0f16"
                            border.width: 1
                            border.color: "#2a3546"

                            // Placeholder content sits under the native child.
                            ColumnLayout {
                                anchors.centerIn: parent
                                spacing: 5
                                Label {
                                    text: "native WebView2 surface"
                                    color: "#5b6c84"
                                    font.pixelSize: 12
                                }
                                Label {
                                    text: "waiting for browserDock…"
                                    color: "#3e4c60"
                                    font.pixelSize: 10
                                }
                            }

                            // The native child is sized from this item (2 px inset
                            // leaves the QML border and rounded corners visible).
                            Item {
                                id: browserDock
                                objectName: "browserDock"
                                anchors.fill: parent
                                anchors.margins: 2
                                property real cornerRadius: 12
                            }

                            // Deliberately drawn above the dock with z:999
                            // inside the same frame. The part that lands on the
                            // native child is invisible: the HWND lives above
                            // the whole QML scene.
                            Rectangle {
                                id: popupCard
                                visible: root.popupShown
                                z: 999
                                width: 470
                                height: 260
                                radius: 14
                                color: "#241b0c"
                                border.width: 2
                                border.color: "#e0a63c"
                                x: -190
                                y: 80

                                ColumnLayout {
                                    anchors.fill: parent
                                    anchors.margins: 18
                                    spacing: 8

                                    RowLayout {
                                        Label {
                                            text: "QML POPUP  z=999"
                                            color: "#f2c76e"
                                            font.pixelSize: 13
                                            font.bold: true
                                            font.letterSpacing: 1.1
                                        }
                                        Item { Layout.fillWidth: true }
                                        Rectangle {
                                            width: 8; height: 8; radius: 4
                                            color: "#e0a63c"
                                        }
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        wrapMode: Text.WordWrap
                                        text: qsTr("This card is ordinary Qt Quick content drawn on top of the dock. Its right side overlaps the WebView2 HWND — that part will be clipped away, proving the airspace limitation.")
                                        color: "#d8bc86"
                                        font.pixelSize: 12
                                        lineHeight: 1.3
                                    }
                                    Rectangle {
                                        Layout.fillWidth: true
                                        Layout.preferredHeight: 64
                                        radius: 8
                                        color: "#3a2c12"
                                        border.width: 1
                                        border.color: "#6e5420"
                                        Label {
                                            anchors.centerIn: parent
                                            text: "If you can read this over the page, airspace is broken."
                                            color: "#f0d59b"
                                            font.pixelSize: 10
                                        }
                                    }
                                    Item { Layout.fillHeight: true }
                                    Label {
                                        text: "close with the Overlap popup button or wait for the auto run"
                                        color: "#8d7443"
                                        font.pixelSize: 9
                                    }
                                }
                            }

                            // QML-only affordance above the dock frame, outside
                            // the native rect, to show that QML still renders
                            // above/beside the child.
                            Rectangle {
                                visible: root.popupShown
                                z: 998
                                width: 190
                                height: 28
                                radius: 6
                                color: "#e0a63c"
                                x: dockFrame.width - 210
                                y: -34
                                Label {
                                    anchors.centerIn: parent
                                    text: "QML layer above dock"
                                    color: "#241b0c"
                                    font.pixelSize: 10
                                    font.bold: true
                                }
                            }
                        }

                        Label {
                            Layout.fillWidth: true
                            wrapMode: Text.WordWrap
                            text: qsTr("The page is a real child HWND, not a QML texture. Anything QML draws over this rect is hidden behind it.")
                            color: "#5b6c84"
                            font.pixelSize: 10
                            lineHeight: 1.2
                        }
                    }
                }
            }

            // ----------------------------------------------------------- footer
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: 86
                color: "#10151f"

                ColumnLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 16
                    anchors.rightMargin: 16
                    anchors.topMargin: 8
                    anchors.bottomMargin: 8
                    spacing: 3

                    Label {
                        Layout.fillWidth: true
                        text: bridge.mappingText.length ? bridge.mappingText
                                                        : "mapping: —"
                        color: "#9db2cf"
                        font.family: "Consolas"
                        font.pixelSize: 10
                        elide: Text.ElideRight
                    }
                    Label {
                        Layout.fillWidth: true
                        text: bridge.timingText.length ? bridge.timingText
                                                       : "startup timing: —"
                        color: "#7f93ae"
                        font.family: "Consolas"
                        font.pixelSize: 10
                        elide: Text.ElideRight
                    }
                    Label {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        text: bridge.inputLog.length ? bridge.inputLog
                                                     : "evidence log: waiting…"
                        color: "#6f849f"
                        font.family: "Consolas"
                        font.pixelSize: 10
                        elide: Text.ElideRight
                        wrapMode: Text.Wrap
                        maximumLineCount: 2
                    }
                }
            }
        }
    }
}
