import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Small modal rename dialog used by the Scenes and Sources panels. It only
// collects a name; the panel owns the FFI call in its `submitted` handler.
// Chrome is the shared FerrousDialog surface (C13).
FerrousDialog {
    id: root

    property string heading: qsTr("Rename")
    property string initialText: ""
    property string hintText: ""

    signal submitted(string name)

    implicitWidth: 400
    implicitHeight: 240
    title: root.heading
    subtitle: qsTr("Names are saved to the scene collection.")

    function openFor(title, text, hint) {
        root.heading = title
        root.initialText = text
        root.hintText = hint
        field.text = text
        root.open()
    }

    function submitCurrent() {
        const name = field.text.trim()
        if (name.length === 0)
            return
        root.submitted(name)
        root.close()
    }

    // --verify (a11y): drive the real field so Escape/Return travel the
    // shipping key path rather than calling submitCurrent() directly.
    function focusField() {
        field.forceActiveFocus(Qt.TabFocusReason)
        return field.activeFocus
    }

    function setFieldTextForVerify(text) {
        field.text = text
        return field.text
    }

    onAccepted: root.submitCurrent()

    footerActions: [
        FerrousButton {
            text: qsTr("Cancel")
            compact: true
            onClicked: root.close()
        },
        FerrousButton {
            text: qsTr("Rename")
            accent: true
            implicitHeight: Theme.controlMd
            enabled: field.text.trim() !== ""
            onClicked: root.submitCurrent()
        }
    ]

    Column {
        anchors.fill: parent
        anchors.leftMargin: Theme.space6
        anchors.rightMargin: Theme.space6
        anchors.topMargin: Theme.space5
        spacing: Theme.space2

        Text {
            width: parent.width
            text: qsTr("Name")
            color: Theme.muted
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
        }

        FerrousField {
            id: field
            width: parent.width
            placeholderText: qsTr("Name")
            onAccepted: root.submitCurrent()
        }

        Text {
            width: parent.width
            visible: text !== ""
            text: root.hintText
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }
    }

    onOpened: {
        field.forceActiveFocus()
        field.selectAll()
    }
}
