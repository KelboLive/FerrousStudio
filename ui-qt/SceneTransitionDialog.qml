import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Per-scene transition override (Task A): opened from a scene's context menu.
// Leaving "Use collection default" checked writes no `transition` key, which is
// exactly how the engine models the override (Option<Transition> is None).
FerrousDialog {
    id: dialog

    property int sceneIndex: -1
    property string sceneName: ""
    property var sceneTransition: null
    property var collectionTransition: ({ "kind": { "kind": "fade" }, "duration_ms": 300 })
    property var pendingValue: null
    property bool dirty: false

    implicitWidth: 560
    implicitHeight: 320
    title: qsTr("Scene transition")
    subtitle: qsTr("%1 · overrides the collection default while this scene is live.")
              .arg(dialog.sceneName)
    footerText: dialog.dirty ? qsTr("Changes are not saved yet.")
                             : (editor.statusText !== "" ? editor.statusText
                                                         : qsTr("Applies on the next scene switch."))
    footerTextWarn: dialog.dirty

    function openFor(index, name, transition, fallback) {
        sceneIndex = index
        sceneName = name
        sceneTransition = transition
        collectionTransition = fallback
        pendingValue = transition
        dirty = false
        editor.statusText = ""
        open()
        forceActiveFocus()
    }

    function save() {
        if (sceneIndex < 0)
            return
        var ok = editor.applyScene(sceneIndex, editor.useDefault, pendingValue)
        if (ok) {
            dirty = false
            close()
        }
    }

    // --verify: apply a value through the same applyScene path the Apply button
    // uses. `value` null with useDefault true clears the override.
    function setForVerify(useDefault, value) {
        pendingValue = value
        editor.useDefault = useDefault
        editor.load()
        editor.statusText = ""
        return editor.applyScene(sceneIndex, useDefault, value)
    }

    headerActions: [
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: dialog.close()
        }
    ]

    footerActions: [
        FerrousButton {
            text: qsTr("Cancel")
            compact: true
            onClicked: dialog.close()
        },
        FerrousButton {
            text: qsTr("Apply")
            accent: true
            enabled: dialog.dirty
            onClicked: dialog.save()
        }
    ]

    onAccepted: {
        if (dialog.dirty)
            dialog.save()
        else
            dialog.close()
    }

    Column {
        anchors.fill: parent
        anchors.leftMargin: Theme.space6
        anchors.rightMargin: Theme.space6
        anchors.topMargin: Theme.space4
        anchors.bottomMargin: Theme.space4
        spacing: Theme.space3

        RowLayout {
            width: parent.width
            spacing: Theme.space3

            Text {
                Layout.fillWidth: true
                text: dialog.sceneName
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }

            Text {
                text: dialog.sceneTransition === null
                      ? qsTr("Using collection default")
                      : qsTr("Scene override")
                color: dialog.sceneTransition === null ? Theme.faint : Theme.accent
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
            }
        }

        Rectangle {
            width: parent.width
            height: 1
            color: Theme.lineSoft
        }

        TransitionEditor {
            id: editor
            width: parent.width
            transition: dialog.sceneTransition
            fallback: dialog.collectionTransition
            allowDefault: true
            useDefault: dialog.sceneTransition === null
            onEdited: function (value) {
                dialog.pendingValue = value
                dialog.dirty = true
            }
        }

        Item { width: 1; height: 1 }
    }
}
