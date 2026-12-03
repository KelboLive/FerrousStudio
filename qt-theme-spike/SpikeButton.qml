import QtQuick
import QtQuick.Controls
import QtQuick.Shapes

// Themed push button. `primary` uses the 135deg accent -> accent2 gradient
// from theme.rs `gradient_rect_angled`; the flat form uses surface/hover/pressed
// values from the egui widget visuals.
Button {
    id: control

    property bool primary: false
    property bool danger: false

    implicitHeight: 30
    implicitWidth: Math.max(64, label.implicitWidth + 28)
    padding: 0
    hoverEnabled: true

    background: Item {
        // Flat button (all secondary/danger buttons).
        Rectangle {
            visible: !control.primary
            anchors.fill: parent
            radius: Theme.radiusSm
            color: control.down
                   ? Theme.pressedSurface
                   : (control.hovered ? Theme.hoverSurface : Theme.surface)
            border.width: 1
            border.color: control.danger
                          ? Theme.rec
                          : (control.hovered ? Theme.hoverBorder : Theme.lineSoft)
        }

        // Primary action: CSS 135deg linear-gradient(accent, accent2).
        Shape {
            id: primaryShape
            visible: control.primary
            anchors.fill: parent
            antialiasing: true

            readonly property real w: primaryShape.width
            readonly property real h: primaryShape.height

            ShapePath {
                strokeWidth: 0
                fillGradient: LinearGradient {
                    // Endpoints of the 135deg CSS gradient line for this rect.
                    x1: (primaryShape.w - primaryShape.h) / 4
                    y1: (primaryShape.h - primaryShape.w) / 4
                    x2: (3 * primaryShape.w + primaryShape.h) / 4
                    y2: (primaryShape.w + 3 * primaryShape.h) / 4
                    GradientStop { position: 0.0; color: Theme.accent }
                    GradientStop { position: 1.0; color: Theme.accent2 }
                }
                PathRectangle {
                    x: 0
                    y: 0
                    width: primaryShape.w
                    height: primaryShape.h
                    radius: Theme.radiusSm
                }
            }
        }

        Rectangle {
            visible: control.primary && control.down
            anchors.fill: parent
            radius: Theme.radiusSm
            color: Qt.rgba(0, 0, 0, 0.12)
        }

        // Keyboard focus ring, 2 px accent (3 px high contrast).
        Rectangle {
            anchors.fill: parent
            radius: Theme.radiusSm
            color: "transparent"
            border.width: control.visualFocus ? (Theme.highContrast ? 3 : 2) : 0
            border.color: Theme.accent
        }
    }

    contentItem: Text {
        id: label
        text: control.text
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        color: control.primary
               ? Theme.onAccentInk
               : (control.danger ? Theme.rec : Theme.text)
        font.family: Theme.uiFont
        font.pixelSize: Math.round(Theme.fontBody)
        font.weight: control.primary ? Font.DemiBold : Font.Medium
        elide: Text.ElideRight
        leftPadding: 12
        rightPadding: 12
    }
}
