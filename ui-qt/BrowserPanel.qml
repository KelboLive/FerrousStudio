import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Custom/Browser dock. The QML part is the chrome and the placeholder; the
// live page is a WebView2 child HWND positioned over `browserArea` by
// WebViewHost. Keep every QML control (address bar, buttons, popups) outside
// browserArea: the native child always composites above in-scene QML.
Rectangle {
    id: root

    property alias browserItem: browserArea

    color: Theme.panel

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 38
            color: Theme.chrome

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 1
                color: Theme.lineSoft
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 6
                anchors.rightMargin: 6
                spacing: Theme.space2

                FerrousButton {
                    text: "Back"
                    compact: true
                    enabled: browserBridge.canGoBack
                    onClicked: browserBridge.goBack()
                }

                FerrousButton {
                    text: "Fwd"
                    compact: true
                    enabled: browserBridge.canGoForward
                    onClicked: browserBridge.goForward()
                }

                FerrousButton {
                    text: "Reload"
                    compact: true
                    onClicked: browserBridge.reload()
                }

                TextField {
                    id: urlField

                    Layout.fillWidth: true
                    Layout.preferredHeight: 24
                    text: ""
                    placeholderText: "https://example.com"
                    placeholderTextColor: Theme.faint
                    color: Theme.text
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    selectByMouse: true
                    leftPadding: 7
                    rightPadding: 7

                    background: Rectangle {
                        radius: Theme.radiusSm
                        color: Theme.panel
                        border.width: 1
                        border.color: urlField.activeFocus ? Theme.accent : Theme.border
                    }

                    Component.onCompleted: {
                        text = browserBridge.url
                        cursorPosition = 0
                    }
                    onActiveFocusChanged: {
                        if (!activeFocus) {
                            text = browserBridge.url
                            cursorPosition = 0
                        }
                    }
                    onAccepted: {
                        browserBridge.navigate(text)
                        focus = false
                    }
                }

                Connections {
                    target: browserBridge
                    function onUrlChanged() {
                        if (!urlField.activeFocus) {
                            urlField.text = browserBridge.url
                            urlField.cursorPosition = 0
                        }
                    }
                }

                FerrousButton {
                    text: "Go"
                    compact: true
                    accent: true
                    onClicked: browserBridge.navigate(urlField.text)
                }

                Rectangle {
                    width: 7
                    height: 7
                    radius: 3.5
                    color: browserBridge.ready ? Theme.ok
                           : browserBridge.status.indexOf("failed") >= 0 ? Theme.warn
                                                                         : Theme.faint
                    Layout.leftMargin: 2
                }
            }
        }

        // The native WebView2 child is placed exactly over this item in
        // physical pixels. Anything painted here is only visible while the
        // page is loading, hidden by the airspace guard, or floating without a
        // usable parent.
        Rectangle {
            id: browserArea

            Layout.fillWidth: true
            Layout.fillHeight: true
            property real cornerRadius: Theme.radius
            radius: cornerRadius
            color: Theme.bg
            border.width: 1
            border.color: Theme.border
            clip: true

            ColumnLayout {
                anchors.centerIn: parent
                width: Math.min(parent.width - 40, 460)
                spacing: Theme.space3
                visible: !browserBridge.pageVisible

                Text {
                    Layout.alignment: Qt.AlignHCenter
                    text: "BROWSER"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    font.letterSpacing: 1.4
                }

                Text {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.fillWidth: true
                    text: {
                        if (browserBridge.floatingBlocked)
                            return "The live page cannot follow this dock into a floating window."
                        if (!browserBridge.ready)
                            return browserBridge.status
                        if (browserBridge.covered)
                            return "Live page hidden while a QML overlay covers this dock."
                        return browserBridge.status
                    }
                    color: browserBridge.status.indexOf("failed") >= 0
                           || browserBridge.floatingBlocked ? Theme.warn : Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    horizontalAlignment: Text.AlignHCenter
                    wrapMode: Text.WordWrap
                }

                Text {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.fillWidth: true
                    text: browserBridge.url
                    visible: text !== ""
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    horizontalAlignment: Text.AlignHCenter
                    elide: Text.ElideMiddle
                }

                Text {
                    Layout.alignment: Qt.AlignHCenter
                    text: "WebView2 " + browserBridge.runtimeVersion
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }

                Text {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.topMargin: 4
                    text: "Native page · in-scene QML cannot draw over it"
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                }
            }
        }
    }
}
