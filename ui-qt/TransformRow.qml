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

    implicitHeight: Theme.rowFormSlider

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
        spacing: Theme.space2

        RowLayout {
            Layout.fillWidth: true
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: root.label
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
                elide: Text.ElideRight
            }

            Rectangle {
                id: chip
                implicitWidth: chipText.implicitWidth + Theme.space4
                implicitHeight: Theme.controlMd
                radius: Theme.radiusControl
                color: hover.hovered ? Theme.hover : Theme.surface
                border.width: Theme.borderWidth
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
                    font.pixelSize: Theme.fontTable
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
            // 24 px hit target for a 6 px track: the handle can be grabbed in
            // the whole row height, not just on the 10 px puck.
            implicitHeight: Theme.controlSm
            Accessible.role: Accessible.Slider
            Accessible.name: root.label
            // Value with its unit/suffix ("1280 px", "100 %"); updated from the
            // same binding the chip shows so it never freezes.
            Accessible.description: root.display(root.value)
            from: root.from
            to: root.to
            stepSize: root.step
            snapMode: Slider.SnapAlways
            value: root.value

            background: Rectangle {
                x: 0
                y: (parent.height - 6) / 2
                width: parent.width
                height: 6
                radius: 3
                color: Theme.track

                Rectangle {
                    width: parent.width * Math.max(0, Math.min(1,
                        (slider.value - slider.from) / Math.max(0.0001, slider.to - slider.from)))
                    height: parent.height
                    radius: 3
                    color: Theme.accentDim
                }
            }

            // Form slider language (C10): 10 px round handle; the mixer fader is
            // the only other slider and it stays a 20x10 audio key.
            handle: Rectangle {
                x: slider.leftPadding + (slider.availableWidth - width)
                   * Math.max(0, Math.min(1,
                        (slider.value - slider.from) / Math.max(0.0001, slider.to - slider.from)))
                y: slider.topPadding + (slider.availableHeight - height) / 2
                width: 10
                height: 10
                radius: 5
                color: slider.pressed ? Theme.accent : Theme.text
                border.width: Theme.borderWidth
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
