import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Numeric field used by the Settings window: an editable value, a drag grip
// and tiny step buttons. Qt Quick Controls' SpinBox only handles integers, and
// several schema fields are floats (`ui.ui_scale`), so this small control owns
// the from/to/step/unit contract instead.
Item {
    id: root

    property real from: 0
    property real to: 100
    property real step: 1
    property int decimals: 0
    property string unit: ""
    property real value: 0
    // Set by the caller while it loads a value; suppresses commit feedback.
    property bool loading: false
    property bool readOnly: false
    // When true the drag grip updates the field while dragging and emits one
    // `committed` when the drag ends. Needed where a commit rebuilds the row
    // (the Filters panel), so a live rebuild cannot cancel the drag.
    property bool commitOnRelease: false
    // Accessible name for the editable value (the visible label is a sibling
    // Text, which Qt does not associate). Set by every call site.
    property string accessibleName: ""
    // Spoken value with its unit: "60 fps", "-6.0 dB". The unit is optional.
    property string accessibleValue: textFor(value) + (unit !== "" ? " " + unit : "")

    signal committed(real value)

    implicitWidth: 168
    implicitHeight: Theme.controlMd
    readonly property real stepScale: Math.max(1, Math.round(6 / Math.max(1, step)))

    function textFor(v) {
        return Number(v).toFixed(decimals)
    }

    function clamp(v) {
        return Math.max(from, Math.min(to, v))
    }

    function rounded(v) {
        if (step <= 0)
            return v
        const steps = Math.round((v - from) / step)
        const snapped = from + steps * step
        const factor = Math.pow(10, decimals)
        return Math.round(snapped * factor) / factor
    }

    function commitText() {
        if (readOnly)
            return
        const parsed = Number(field.text)
        if (!isFinite(parsed))
            return
        setFromUser(parsed)
    }

    function setFromUser(v) {
        const next = clamp(rounded(v))
        if (!loading) {
            value = next
            field.text = textFor(next)
            committed(next)
        }
    }

    function bump(direction) {
        setFromUser(value + direction * step)
    }

    // Re-applies `value` to the field text. Needed when a caller sets the same
    // value the control already holds (no valueChanged), e.g. a fresh row whose
    // parameter is 0.
    function refreshText() {
        field.text = textFor(value)
    }

    Component.onCompleted: refreshText()

    onValueChanged: {
        if (!field.activeFocus)
            field.text = textFor(value)
    }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusControl
        color: Theme.surface
        border.width: field.activeFocus ? Theme.focusWidth : Theme.borderWidth
        border.color: field.activeFocus ? Theme.accent : Theme.border
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        // Drag grip: horizontal drag changes the value by one step per few px.
        Rectangle {
            Layout.preferredWidth: 14
            Layout.fillHeight: true
            color: gripHover.hovered ? Theme.hoverSurface : "transparent"
            opacity: root.readOnly ? 0.4 : 1

            HoverHandler {
                id: gripHover
                cursorShape: root.readOnly ? Qt.ArrowCursor : Qt.SizeHorCursor
            }

            DragHandler {
                id: drag
                target: null
                enabled: !root.readOnly
                property real startValue: 0
                onTranslationChanged: {
                    if (!active)
                        return
                    const delta = Math.round(drag.translation.x / 5) * root.step
                    if (root.commitOnRelease) {
                        const next = root.clamp(root.rounded(startValue + delta))
                        root.value = next
                        field.text = root.textFor(next)
                    } else {
                        root.setFromUser(startValue + delta)
                    }
                }
                onActiveChanged: {
                    if (active)
                        startValue = root.value
                    else if (root.commitOnRelease)
                        root.setFromUser(root.value)
                }
            }

            Column {
                anchors.centerIn: parent
                spacing: Theme.space1

                Repeater {
                    model: 3
                    Rectangle {
                        width: 4
                        height: 1
                        color: Theme.faint
                    }
                }
            }
        }

        Rectangle {
            Layout.preferredWidth: Theme.dividerWidth
            Layout.fillHeight: true
            color: Theme.lineSoft
        }

        TextField {
            id: field
            Layout.fillWidth: true
            Layout.fillHeight: true
            readOnly: root.readOnly
            selectByMouse: true
            horizontalAlignment: Text.AlignRight
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontTable
            color: Theme.text
            leftPadding: 6
            rightPadding: 4
            topPadding: 0
            bottomPadding: 0
            Accessible.name: root.accessibleName
            Accessible.description: root.accessibleValue
            background: Rectangle { color: "transparent" }

            validator: DoubleValidator {
                bottom: root.from
                top: root.to
                decimals: root.decimals
                notation: DoubleValidator.StandardNotation
            }

            onEditingFinished: root.commitText()
            onActiveFocusChanged: {
                if (!activeFocus)
                    root.commitText()
            }
            Keys.onUpPressed: root.bump(1)
            Keys.onDownPressed: root.bump(-1)
        }

        Text {
            Layout.rightMargin: 4
            visible: root.unit !== ""
            text: root.unit
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMicro
        }

        Column {
            Layout.preferredWidth: 14
            Layout.fillHeight: true
            spacing: 0
            visible: !root.readOnly

            Rectangle {
                width: parent.width
                height: parent.height / 2
                color: upHover.hovered ? Theme.hoverSurface : "transparent"

                Text {
                    anchors.centerIn: parent
                    text: "+"
                    color: Theme.muted
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }

                HoverHandler { id: upHover }
                TapHandler { onTapped: root.bump(1) }
            }

            Rectangle {
                width: parent.width
                height: parent.height / 2
                color: downHover.hovered ? Theme.hoverSurface : "transparent"

                Text {
                    anchors.centerIn: parent
                    text: "-"
                    color: Theme.muted
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                }

                HoverHandler { id: downHover }
                TapHandler { onTapped: root.bump(-1) }
            }
        }
    }
}
