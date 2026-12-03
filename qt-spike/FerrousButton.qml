import QtQuick
import QtQuick.Controls

Button {
    id: control

    property bool accent: false
    property bool compact: false

    hoverEnabled: true
    implicitHeight: compact ? 20 : 30
    leftPadding: compact ? 6 : 12
    rightPadding: compact ? 6 : 12
    font.family: Theme.uiFont
    font.pixelSize: compact ? 9 : 12
    font.bold: accent

    contentItem: Text {
        text: control.text
        font: control.font
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        color: {
            if (control.accent)
                return control.checked ? "#161006" : "#161006";
            if (control.checked)
                return Theme.text;
            return control.hovered ? Theme.text : Theme.textDim;
        }
        Behavior on color { ColorAnimation { duration: Theme.animMs } }
    }

    background: Rectangle {
        radius: control.compact ? 4 : 6
        color: {
            if (control.accent) {
                if (control.down)
                    return "#c98a2c";
                if (control.hovered)
                    return "#f0b355";
                return Theme.accent;
            }
            if (control.checked)
                return Theme.accentDim;
            if (control.down)
                return Theme.pressed;
            if (control.hovered)
                return Theme.hover;
            return Theme.surface;
        }
        border.width: 1
        border.color: control.accent
                      ? "transparent"
                      : (control.checked ? Theme.accent : Theme.line)
        Behavior on color { ColorAnimation { duration: Theme.animMs; easing.type: Easing.OutCubic } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
    }
}
