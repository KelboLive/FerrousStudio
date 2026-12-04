import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Small modal rename dialog used by the Scenes and Sources panels. It only
// collects a name; the panel owns the FFI call in its `submitted` handler.
Dialog {
    id: root

    property string heading: "Rename"
    property string initialText: ""
    property string hintText: ""

    signal submitted(string name)

    modal: true
    closePolicy: Popup.CloseOnEscape
    width: 380
    padding: Theme.space4
    anchors.centerIn: Overlay.overlay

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

    background: Rectangle {
        color: Theme.modalFill
        radius: Theme.radius
        border.width: 1
        border.color: Theme.accentDim
    }

    contentItem: ColumnLayout {
        spacing: Theme.space3

        Text {
            Layout.fillWidth: true
            text: root.heading
            color: Theme.text
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTitle
            font.weight: Font.DemiBold
        }

        Text {
            Layout.fillWidth: true
            text: root.hintText
            visible: text !== ""
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
        }

        TextField {
            id: field
            Layout.fillWidth: true
            Layout.topMargin: 2
            color: Theme.text
            placeholderText: "Name"
            placeholderTextColor: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontBody
            selectByMouse: true
            background: Rectangle {
                color: Theme.panel
                radius: Theme.radiusSm
                border.width: 1
                border.color: field.activeFocus ? Theme.accent : Theme.border
            }
            onAccepted: root.submitCurrent()
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 4
            spacing: Theme.space3

            Item { Layout.fillWidth: true }

            FerrousButton {
                text: "Cancel"
                compact: true
                onClicked: root.close()
            }

            FerrousButton {
                text: "Rename"
                compact: true
                accent: true
                onClicked: root.submitCurrent()
            }
        }
    }

    onOpened: {
        field.forceActiveFocus()
        field.selectAll()
    }
}
