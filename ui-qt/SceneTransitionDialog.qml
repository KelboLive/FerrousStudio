import QtQuick

// Per-scene transition override (Task A; wave 4 layout): opened from a scene's
// context menu and from the Scenes dock's transition card.
//
// Leaving "Use collection default" checked writes no `transition` key, which is
// exactly how the engine models the override (Option<Transition> is None).
//
// Layout follows docs/mockups/ui-recovery.html §3: the scene's own name is the
// subtitle, the override state is one header chip, and the body is the editor —
// eight kind cards, the stinger's path / cut point / duration, and the one honest
// non-control (no stinger audio track). The Program switch itself is played by
// the engine (GPU mix for anything but a cut), not by this dialog.
// The dialog's height is its content's; the body scrolls when the window is
// shorter than that (no scrollbar is drawn: the kit has no Ferrous one).
FerrousDialog {
    id: dialog

    property int sceneIndex: -1
    property string sceneName: ""
    property var sceneTransition: null
    property var collectionTransition: ({ "kind": { "kind": "fade" }, "duration_ms": 300 })
    property var pendingValue: null
    property bool dirty: false
    // The engine's own `stinger: …` line, when a host knows the media could not
    // be opened. Empty means nothing is known: the shell has no file check.
    property string mediaError: ""

    implicitWidth: 560
    implicitHeight: dialog.headerHeight + dialog.footerHeight
                    + Theme.dividerWidth * 2
                    + editor.implicitHeight + Theme.space4 * 2
    title: qsTr("Scene transition")
    subtitle: qsTr("%1 · overrides the collection default while this scene is live.")
              .arg(dialog.sceneName)
    footerText: dialog.dirty ? qsTr("Changes are not saved yet.")
                             : (editor.statusText !== ""
                                ? editor.statusText
                                : qsTr("%1 · plays on the next Program switch.")
                                      .arg(editor.summary(dialog.pendingValue !== null
                                                          ? dialog.pendingValue
                                                          : dialog.collectionTransition)))
    footerTextWarn: dialog.dirty

    function openFor(index, name, transition, fallback) {
        sceneIndex = index
        sceneName = name
        collectionTransition = fallback
        // Set the mode before the transition, so the editor's load() reads the
        // right "use collection default" state for this scene. (The property
        // used to keep the value of the previously opened scene: toggling once
        // broke its binding and the next open inherited the toggle.)
        editor.useDefault = transition === null
        sceneTransition = transition
        pendingValue = transition
        dirty = false
        editor.statusText = ""
        open()
        forceActiveFocus()
    }

    function save() {
        if (sceneIndex < 0)
            return
        // A field still being edited (a path typed, then Return) has not
        // committed yet; commit the editor so Apply never writes a stale value.
        editor.commit()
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
        Rectangle {
            // State of the thing being edited, not a control: no hover, no press.
            width: headerChip.implicitWidth + Theme.space3 * 2
            height: Theme.controlSm
            radius: Theme.pill(height)
            color: dialog.sceneTransition === null ? "transparent" : Theme.accentSoft
            border.width: Theme.borderWidth
            border.color: dialog.sceneTransition === null ? Theme.lineSoft : Theme.accentDim

            Text {
                id: headerChip
                anchors.centerIn: parent
                text: dialog.sceneTransition === null ? qsTr("collection default")
                                                      : qsTr("scene override")
                color: dialog.sceneTransition === null ? Theme.faint : Theme.accent
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.letterSpacing: 0.4
            }
        },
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
            Accessible.name: qsTr("Apply the scene transition")
            Accessible.description: dialog.dirty
                                    ? qsTr("Saves this scene's transition override.")
                                    : qsTr("Nothing to apply: the transition has not changed.")
            onClicked: dialog.save()
        }
    ]

    onAccepted: {
        if (dialog.dirty)
            dialog.save()
        else
            dialog.close()
    }

    Flickable {
        id: body
        anchors.fill: parent
        contentWidth: width
        contentHeight: bodyColumn.implicitHeight + Theme.space4 * 2
        boundsBehavior: Flickable.StopAtBounds
        clip: true

        // The editor is taller than the dialog at 125/150 % and at 200 % text; the
        // body scrolls from the keyboard too, and it is a named stop so the
        // scroll keys have an owner.
        activeFocusOnTab: true
        Accessible.role: Accessible.Pane
        Accessible.name: qsTr("Transition settings")
        Keys.onPressed: function (event) {
            const page = Math.max(40, height * 0.9)
            const maxY = Math.max(0, contentHeight - height)
            if (event.key === Qt.Key_PageDown) {
                contentY = Math.min(maxY, contentY + page)
                event.accepted = true
            } else if (event.key === Qt.Key_PageUp) {
                contentY = Math.max(0, contentY - page)
                event.accepted = true
            } else if (event.key === Qt.Key_Home) {
                contentY = 0
                event.accepted = true
            } else if (event.key === Qt.Key_End) {
                contentY = maxY
                event.accepted = true
            }
        }

        Column {
            id: bodyColumn
            x: Theme.space6
            y: Theme.space4
            width: body.width - Theme.space6 * 2
            spacing: Theme.space3

            TransitionEditor {
                id: editor
                width: parent.width
                transition: dialog.sceneTransition
                fallback: dialog.collectionTransition
                allowDefault: true
                useDefault: dialog.sceneTransition === null
                mediaError: dialog.mediaError
                onEdited: function (value) {
                    dialog.pendingValue = value
                    dialog.dirty = true
                }
            }
        }
    }
}
