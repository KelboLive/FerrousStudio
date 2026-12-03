import QtQuick
import QtQuick.Shapes

// Shared panel chrome: rounded fill + hairline + the Studio Glass film/sheen.
// Mirrors theme.rs `card()`, `glass_body()` and `sheen()`.
Item {
    id: root

    property color fill: Theme.panelFill
    property color stroke: Theme.lineSoft
    property real cornerRadius: Theme.radius
    property bool showGlass: Theme.fullGlass

    Rectangle {
        id: base
        anchors.fill: parent
        radius: root.cornerRadius
        color: root.fill
    }

    // theme.rs glass_body(): white 6/255 at the top fading to transparent.
    Rectangle {
        anchors.fill: parent
        radius: root.cornerRadius
        visible: root.showGlass
        gradient: Gradient {
            GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, Theme.glassBodyTopAlpha) }
            GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0) }
        }
    }

    // theme.rs sheen(): alpha falls from the top-left corner to zero at the
    // half-way point of the diagonal, then stays transparent. The Rust mesh is
    // alpha = a8 * max(0, 1 - x/w - y/h), which is exactly this gradient ramp.
    Shape {
        id: sheen
        anchors.fill: parent
        visible: root.showGlass
        antialiasing: true

        ShapePath {
            strokeWidth: 0
            fillGradient: LinearGradient {
                x1: 0
                y1: 0
                x2: sheen.width
                y2: sheen.height
                GradientStop { position: 0.0; color: Qt.rgba(1, 1, 1, Theme.glassSheenAlpha) }
                GradientStop { position: 0.5; color: Qt.rgba(1, 1, 1, 0) }
                GradientStop { position: 1.0; color: Qt.rgba(1, 1, 1, 0) }
            }
            PathRectangle {
                x: 0
                y: 0
                width: sheen.width
                height: sheen.height
                radius: root.cornerRadius
            }
        }
    }

    // theme.rs sheen()/glass_body() 1 px top and left highlights.
    Rectangle {
        visible: root.showGlass
        x: root.cornerRadius
        y: 0
        width: Math.max(0, root.width - root.cornerRadius * 2)
        height: 1
        color: Qt.rgba(1, 1, 1, Theme.glassSheenEdgeAlpha)
    }
    Rectangle {
        visible: root.showGlass
        x: 0
        y: root.cornerRadius
        width: 1
        height: Math.max(0, root.height - root.cornerRadius * 2)
        color: Qt.rgba(1, 1, 1, Theme.glassSheenEdgeAlpha * 0.5)
    }

    // Hairline last, so the border reads over the sheen.
    Rectangle {
        anchors.fill: parent
        radius: root.cornerRadius
        color: "transparent"
        border.width: 1
        border.color: root.stroke
    }
}
