import QtQuick

// Mixer channel strip: label, peak meter, vertical fader, dB readout, mute.
// Geometry/colour are theme tokens; the fader is a custom item because the
// Rust mixer fader is custom-painted (mixer.rs:516-721), not an egui Slider.
Item {
    id: strip

    property string label: "MIC"
    property real value: 0.65
    property real meterLevel: 0.62
    property bool muted: false

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: Theme.glassy ? Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.8)
                            : Theme.surface
        border.width: 1
        border.color: Theme.lineSoft
    }

    Text {
        id: title
        anchors.top: parent.top
        anchors.topMargin: 9
        anchors.horizontalCenter: parent.horizontalCenter
        text: Theme.uppercaseHeaders ? strip.label.toUpperCase() : strip.label
        color: Theme.text
        font.family: Theme.uiFont
        font.pixelSize: Math.round(Theme.fontDock + 1)
        font.weight: Font.DemiBold
    }

    Item {
        id: faderArea
        anchors.top: title.bottom
        anchors.topMargin: 8
        anchors.bottom: dbText.top
        anchors.bottomMargin: 6
        anchors.left: parent.left
        anchors.right: parent.right

        // ------------------------------------------------------------- meter
        Item {
            id: meter
            anchors.left: parent.left
            anchors.leftMargin: 8
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: 12

            Rectangle {
                anchors.fill: parent
                radius: 2
                color: Theme.bg
                border.width: 1
                border.color: Theme.lineSoft
            }

            Item {
                id: meterClip
                anchors.fill: parent
                anchors.margins: 2
                clip: true

                Rectangle {
                    anchors.fill: parent
                    opacity: strip.muted ? 0.35 : 1
                    gradient: Gradient {
                        GradientStop { position: 0.00; color: Theme.live }
                        GradientStop { position: 0.14; color: Theme.warn }
                        GradientStop { position: 0.32; color: Theme.ok }
                        GradientStop { position: 1.00; color: Theme.ok }
                    }
                }

                // Hide the unlit top of the scale. Kept fully opaque: the muted
                // dim is applied to the gradient above, not to this mask, so the
                // mask still clips the lit segment at the right height.
                Rectangle {
                    anchors.top: parent.top
                    anchors.left: parent.left
                    anchors.right: parent.right
                    height: Math.max(0, (1 - Math.max(0, Math.min(1, strip.meterLevel))) * parent.height)
                    color: Theme.bg
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    y: Math.max(0, (1 - Math.max(0, Math.min(1, strip.meterLevel))) * parent.height - 1)
                    height: 2
                    color: Theme.text
                    opacity: strip.muted ? 0.35 : 1
                    visible: strip.meterLevel > 0
                }
            }
        }

        // ------------------------------------------------------------- fader
        Item {
            id: fader
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: 26

            Rectangle {
                id: faderTrack
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: 4
                radius: 2
                color: Theme.track
            }

            Rectangle {
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottom: parent.bottom
                width: 4
                height: Math.max(0, (1 - strip.value) * fader.height)
                color: Theme.accent
                opacity: 0.65
            }

            Rectangle {
                id: faderHandle
                anchors.horizontalCenter: parent.horizontalCenter
                y: Math.max(0, Math.min(parent.height - height,
                                        (1 - strip.value) * (parent.height - height)))
                width: parent.width
                height: 12
                radius: Math.min(Theme.radiusSm, 5)
                color: Theme.text
                border.width: 1
                border.color: Theme.lineSoft

                Rectangle {
                    anchors.centerIn: parent
                    width: parent.width - 8
                    height: 1
                    color: Theme.muted
                }
            }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.SizeVerCursor
                onPressed: (mouse) => strip.setFromY(mouse.y)
                onPositionChanged: (mouse) => { if (pressed) strip.setFromY(mouse.y) }
            }
        }
    }

    Text {
        id: dbText
        anchors.bottom: muteButton.top
        anchors.bottomMargin: 6
        anchors.horizontalCenter: parent.horizontalCenter
        text: strip.value <= 0.001
              ? "-∞"
              : (Math.round(-60 + strip.value * 60) + " dB")
        color: Theme.muted
        font.family: Theme.monoFont
        font.pixelSize: Math.round(Theme.fontCaption)
    }

    Rectangle {
        id: muteButton
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 8
        anchors.horizontalCenter: parent.horizontalCenter
        width: parent.width - 16
        height: 22
        radius: Theme.radiusSm
        color: strip.muted
               ? Qt.rgba(Theme.rec.r, Theme.rec.g, Theme.rec.b, 0.20)
               : (muteMouse.containsMouse ? Theme.hoverSurface : "transparent")
        border.width: 1
        border.color: strip.muted ? Theme.rec : Theme.lineSoft

        Text {
            anchors.centerIn: parent
            text: "MUTE"
            color: strip.muted ? Theme.rec : Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Math.round(Theme.fontCaption)
            font.weight: Font.DemiBold
        }

        MouseArea {
            id: muteMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: strip.muted = !strip.muted
        }
    }

    function setFromY(y) {
        value = Math.max(0, Math.min(1, 1 - y / fader.height))
    }
}
