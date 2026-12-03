import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import com.kdab.dockwidgets 2.0 as KDDW

ApplicationWindow {
    id: window
    visible: true
    x: 20
    y: 20
    width: 1440
    height: 860
    title: "Ferrous Studio — Qt Quick Docking Spike"
    color: "#0d0e11"
    palette.window: "#17191e"
    palette.windowText: "#e7e9ee"
    palette.base: "#0f1115"
    palette.alternateBase: "#191c21"
    palette.text: "#e7e9ee"
    palette.button: "#22252c"
    palette.buttonText: "#e7e9ee"
    palette.highlight: "#e08b63"
    palette.highlightedText: "#111214"
    palette.toolTipBase: "#22252c"
    palette.toolTipText: "#e7e9ee"
    palette.placeholderText: "#6e7480"

    function resetDockState() {
        // Kept intentionally small: this is a spike, not the product shell.
        console.log("spike: reset requested (restore saved layout instead)");
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 46
            color: "#17191e"

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 14
                anchors.rightMargin: 14
                spacing: 8

                Rectangle {
                    width: 18
                    height: 18
                    radius: 4
                    color: "#e08b63"
                    Text {
                        anchors.centerIn: parent
                        text: "F"
                        color: "#111214"
                        font.bold: true
                        font.pixelSize: 12
                    }
                }
                Text {
                    text: "FERROUS"
                    color: "#e7e9ee"
                    font.pixelSize: 13
                    font.bold: true
                    font.letterSpacing: 2
                }
                Text {
                    text: "Docking spike"
                    color: "#6e7480"
                    font.pixelSize: 12
                }

                Item { Layout.preferredWidth: 18 }

                Button {
                    text: "Save layout"
                    onClicked: spike.saveLayoutInteractive()
                }
                Button {
                    text: "Restore layout"
                    onClicked: spike.restoreLayoutInteractive()
                }
                Button {
                    text: "Float Stats"
                    onClicked: {
                        if (statsDw.isFloating)
                            spike.dockPanel("stats");
                        else
                            spike.floatPanel("stats");
                    }
                }

                Item { Layout.fillWidth: true }

                Text {
                    text: spike ? spike.lastMessage : ""
                    color: "#8f96a3"
                    font.pixelSize: 11
                    elide: Text.ElideRight
                    Layout.maximumWidth: 420
                }
                Rectangle {
                    width: pill.width + 16
                    height: 22
                    radius: 11
                    color: "#22252c"
                    Text {
                        id: pill
                        anchors.centerIn: parent
                        text: "KDDockWidgets 2.5.1 · Qt " + Qt.application.version
                        color: "#aeb4c0"
                        font.pixelSize: 10
                    }
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            color: "#0d0e11"

            KDDW.DockingArea {
                id: dockArea
                anchors.fill: parent
                uniqueName: "FerrousMain"

                KDDW.DockWidget {
                    id: scenesDw
                    uniqueName: "scenes"
                    title: "Scenes"
                    objectName: "dw-scenes"
                    Panel { heading: "SCENES"; kind: "scenes" }
                }

                KDDW.DockWidget {
                    id: sourcesDw
                    uniqueName: "sources"
                    title: "Sources"
                    objectName: "dw-sources"
                    Panel { heading: "SOURCES"; kind: "sources" }
                }

                KDDW.DockWidget {
                    id: previewDw
                    uniqueName: "preview"
                    title: "Preview"
                    objectName: "dw-preview"
                    Panel { heading: "PREVIEW"; kind: "preview" }
                }

                KDDW.DockWidget {
                    id: controlsDw
                    uniqueName: "controls"
                    title: "Controls"
                    objectName: "dw-controls"
                    Panel { heading: "CONTROLS"; kind: "controls" }
                }

                KDDW.DockWidget {
                    id: mixerDw
                    uniqueName: "mixer"
                    title: "Mixer"
                    objectName: "dw-mixer"
                    Panel { heading: "MIXER"; kind: "mixer" }
                }

                KDDW.DockWidget {
                    id: statsDw
                    uniqueName: "stats"
                    title: "Stats"
                    objectName: "dw-stats"
                    Panel { heading: "STATS"; kind: "stats" }
                }

                KDDW.DockWidget {
                    id: performanceDw
                    uniqueName: "performance"
                    title: "Performance"
                    objectName: "dw-performance"
                    Panel { heading: "PERFORMANCE"; kind: "performance" }
                }

                KDDW.DockWidget {
                    id: browserDw
                    uniqueName: "browser"
                    title: "Browser"
                    objectName: "dw-browser"
                    Panel { heading: "BROWSER"; kind: "browser" }
                }

                Component.onCompleted: {
                    // Center: Preview. Left: Scenes + Sources tabs.
                    addDockWidget(previewDw, KDDW.KDDockWidgets.Location_OnRight);
                    addDockWidget(scenesDw, KDDW.KDDockWidgets.Location_OnLeft, previewDw,
                                  Qt.size(300, 0));
                    scenesDw.addDockWidgetAsTab(sourcesDw);

                    // Right column: Controls, Browser below it.
                    addDockWidget(controlsDw, KDDW.KDDockWidgets.Location_OnRight, previewDw,
                                  Qt.size(330, 0));
                    addDockWidget(browserDw, KDDW.KDDockWidgets.Location_OnBottom, controlsDw);

                    // Bottom row: Mixer, then Stats + Performance tabs.
                    addDockWidget(mixerDw, KDDW.KDDockWidgets.Location_OnBottom, previewDw,
                                  Qt.size(0, 250));
                    addDockWidget(statsDw, KDDW.KDDockWidgets.Location_OnRight, mixerDw);
                    statsDw.addDockWidgetAsTab(performanceDw);

                    spike.ready();
                }
            }
        }
    }
}
