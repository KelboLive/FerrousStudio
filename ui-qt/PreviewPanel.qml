import QtQuick
import QtQuick.Layouts

// Centre canvas dock. `previewArea` is the dark 16:9 rectangle that a native
// child HWND (Ferrous A0/preview) will be attached to in the next phase:
//
//     auto *item = window->findChild<QQuickItem *>("previewArea");
//     const QRect r = item->mapRectToScene(item->boundingRect()).toRect();
//     // create WS_CHILD HWND parented to window->winId(), move to r * DPR
//
// Keep controls outside this item: a child HWND draws above all QML siblings.
Rectangle {
    id: root

    property string sceneName: "Main Scene"
    property real measuredFps: 0
    property alias previewItem: previewArea

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    // The native child's rounded clip follows the active palette radius.
    Binding {
        target: previewBridge
        property: "cornerRadius"
        value: Theme.radiusSm
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Text {
                text: "PROGRAM PREVIEW"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Rectangle {
                width: 5
                height: 5
                radius: 3
                color: Theme.live
            }

            Item { Layout.fillWidth: true }

            Text {
                text: root.sceneName
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 11
            }
        }

        Item {
            id: stage
            Layout.fillWidth: true
            Layout.fillHeight: true

            Rectangle {
                id: previewArea
                objectName: "previewArea"
                anchors.centerIn: parent
                width: Math.max(0, Math.min(parent.width, parent.height * 16 / 9))
                height: width * 9 / 16
                color: "#05070a"
                radius: Theme.radiusSm
                border.width: 1
                border.color: Theme.border

                // Corner ticks read as a canvas without painting a full grid.
                Repeater {
                    model: 4
                    Rectangle {
                        width: 18
                        height: 1
                        color: Theme.faint
                        opacity: 0.45
                        x: index % 2 === 0 ? 12 : previewArea.width - 30
                        y: index < 2 ? 12 : previewArea.height - 13
                    }
                }

                Text {
                    anchors.centerIn: parent
                    visible: !previewBridge.active
                    text: "Preview"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Math.max(20, Math.min(38, previewArea.width / 18))
                    font.bold: true
                    font.letterSpacing: 4
                    opacity: 0.7
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.top: parent.top
                    anchors.margins: 12
                    width: programLabel.implicitWidth + 14
                    height: 20
                    radius: Theme.radiusSm
                    color: Qt.rgba(0, 0, 0, 0.55)
                    border.width: 1
                    border.color: Theme.border

                    Text {
                        id: programLabel
                        anchors.centerIn: parent
                        text: "PROGRAM"
                        color: Theme.live
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                        font.bold: true
                        font.letterSpacing: 1.1
                    }
                }

                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 14
                    visible: !previewBridge.active
                    text: previewBridge.enabled ? "No engine preview attached"
                                                : "Native preview disabled"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: 11
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            Text {
                text: "1920 × 1080"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Text {
                text: "60 fps target"
                color: Theme.muted
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Text {
                text: previewBridge.active
                      ? "native child · " + previewBridge.fps.toFixed(0) + " fps"
                      : previewBridge.statusText
                color: previewBridge.active ? Theme.ok : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 10
            }

            Item { Layout.fillWidth: true }

            Text {
                text: root.measuredFps > 0.5
                      ? root.measuredFps.toFixed(0) + " fps compositor"
                      : "compositor idle"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 10
            }
        }
    }
}
