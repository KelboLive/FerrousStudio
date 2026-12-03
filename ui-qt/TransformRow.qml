import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Label + value chip + slider. The chip is also a DragHandler: drag left/right
// to scrub the value (Shift-free, 1 px = one step). `valueEdited` fires while
// interacting and `committed` on release, so the panel can debounce FFI writes.
Item {
    id: root

    property string label: "Value"
    property real from: 0
    property real to: 100
    property real step: 1
    property real value: 0
    property int decimals: 0
    property string suffix: ""

    signal valueEdited(real value)
    signal committed()

    implicitHeight: 40

    // The Slider's own `value: root.value` binding is broken by user input, so
    // mirror external updates (panel sync after a collection refresh) here.
    onValueChanged: {
        if (Math.abs(slider.value - value) > 0.000001)
            slider.value = value
    }

    function display(value) {
        return Number(value).toFixed(root.decimals) + root.suffix
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 1

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                Layout.fillWidth: true
                text: root.label
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: 10
                elide: Text.ElideRight
            }

            Rectangle {
                id: chip
                implicitWidth: chipText.implicitWidth + 14
                height: 18
                radius: Theme.radiusSm
                color: hover.hovered ? Theme.hover : Theme.surface
                border.width: 1
                border.color: hover.hovered ? Theme.accent : Theme.border

                HoverHandler {
                    id: hover
                    cursorShape: Qt.SizeHorCursor
                }

                Text {
                    id: chipText
                    anchors.centerIn: parent
                    text: root.display(root.value)
                    color: Theme.text
                    font.family: Theme.monoFont
                    font.pixelSize: 9
                }

                property real dragStart: 0

                DragHandler {
                    id: scrub
                    xAxis.enabled: true
                    yAxis.enabled: false
                    onActiveChanged: {
                        if (active) {
                            chip.dragStart = root.value
                        } else {
                            root.committed()
                        }
                    }
                    onTranslationChanged: {
                        if (!active)
                            return
                        const v = chip.dragStart + translation.x * root.step
                        root.value = Math.max(root.from, Math.min(root.to, v))
                        root.valueEdited(root.value)
                    }
                }
            }
        }

        Slider {
            id: slider
            Layout.fillWidth: true
            from: root.from
            to: root.to
            stepSize: root.step
            snapMode: Slider.SnapAlways
            value: root.value

            background: Rectangle {
                x: 0
                y: (parent.height - 4) / 2
                width: parent.width
                height: 4
                radius: 2
                color: Theme.track

                Rectangle {
                    width: parent.width * Math.max(0, Math.min(1,
                        (slider.value - slider.from) / Math.max(0.0001, slider.to - slider.from)))
                    height: parent.height
                    radius: 2
                    color: Theme.accentDim
                }
            }

            handle: Rectangle {
                x: slider.leftPadding + (slider.availableWidth - width)
                   * Math.max(0, Math.min(1,
                        (slider.value - slider.from) / Math.max(0.0001, slider.to - slider.from)))
                y: slider.topPadding + (slider.availableHeight - height) / 2
                width: 10
                height: 10
                radius: 5
                color: slider.pressed ? Theme.accent : Theme.text
                border.width: 1
                border.color: Theme.border
            }

            onMoved: {
                root.value = value
                root.valueEdited(value)
            }
            onPressedChanged: {
                if (!pressed)
                    root.committed()
            }
        }
    }
}
