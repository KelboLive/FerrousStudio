pragma Singleton
import QtQuick

// Dark palette loosely matching Ferrous Studio's egui theme.
QtObject {
    readonly property color bg: "#0f1116"
    readonly property color panel: "#171a21"
    readonly property color surface: "#222733"
    readonly property color hover: "#2b3240"
    readonly property color pressed: "#39414f"
    readonly property color track: "#2f3542"
    readonly property color line: "#2a303b"
    readonly property color text: "#e7eaf0"
    readonly property color textDim: "#8a93a4"
    readonly property color accent: "#e8a33d"
    readonly property color accentDim: "#7c5a24"
    readonly property color record: "#e5484d"
    readonly property color meter: "#4cc38a"

    // Hover feedback duration. Short enough to feel instant, long enough that
    // the animation is the only thing driving repaints while hovered.
    readonly property int animMs: 90

    readonly property string uiFont: "Segoe UI"
}
