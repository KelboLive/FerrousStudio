import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// List editor for a schema field of kind "list" (destinations, hotkeys, links).
// The record layout comes from `field.item`; each record is rendered with the
// same SettingsField component as a normal row, with `record` set so edits land
// in that object. The whole array is written back through the schema path, so
// the document stays one full settings object.
Column {
    id: root

    property var field: ({})
    property string path: ""
    property var records: []

    // Bumped after a nested edit so visibility conditions inside the record
    // re-evaluate without rebuilding the delegates.
    property int visibilityTick: 0
    // True while this editor is writing the array itself, so its own
    // fieldChanged signal does not reset the delegates mid-drag.
    property bool selfWrite: false

    width: parent ? parent.width : 480
    spacing: Theme.space3

    function recordFields() {
        return field.item !== undefined && field.item !== null ? field.item : []
    }

    function setPath(object, dotted, value) {
        var parts = ("" + dotted).split(".")
        var current = object
        for (var i = 0; i < parts.length - 1; ++i) {
            if (current[parts[i]] === null || typeof current[parts[i]] !== "object")
                current[parts[i]] = {}
            current = current[parts[i]]
        }
        current[parts[parts.length - 1]] = value
    }

    function reload() {
        var value = configBridge.value(path)
        if (value !== undefined && value !== null && value.length !== undefined)
            records = value
        else
            records = []
    }

    function itemDefaults() {
        var item = {}
        var fields = recordFields()
        for (var i = 0; i < fields.length; ++i)
            setPath(item, fields[i].path, fields[i].default)
        return item
    }

    function persist() {
        selfWrite = true
        configBridge.setValue(path, records)
        selfWrite = false
    }

    // Persist the whole array. Mutating a record does not change its length, so
    // the Repeater is deliberately not reset while the user is dragging/typing.
    function noteEdited() {
        visibilityTick += 1
        persist()
    }

    function addItem() {
        var next = records.slice()
        next.push(itemDefaults())
        records = next
        persist()
    }

    function removeItem(index) {
        var next = records.slice()
        next.splice(index, 1)
        records = next
        persist()
    }

    Component.onCompleted: reload()

    Connections {
        target: configBridge
        function onDocumentChanged() {
            root.reload()
        }
        function onFieldChanged(changedPath) {
            // An external write (evidence fixture, reset) must refresh the
            // cards; this editor's own writes must not.
            if (changedPath === root.path && !root.selfWrite)
                root.reload()
        }
    }

    Column {
        id: body
        width: parent.width
        spacing: Theme.space3

        Rectangle {
            width: parent.width
            height: listError.visible ? listError.implicitHeight + 12 : 0
            visible: root.records.length === 0 && root.errorText() !== ""
            color: Theme.accentSoft
            radius: Theme.radiusSm

            Text {
                id: listError
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.margins: 6
                text: root.errorText()
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                wrapMode: Text.WordWrap
            }
        }

        Repeater {
            model: root.records

            Rectangle {
                id: card

                required property int index
                required property var modelData

                width: body.width
                radius: Theme.radiusSm
                color: Theme.panelFill
                border.width: 1
                border.color: configBridge.errorAt(root.path + "[" + card.index + "]") !== ""
                              ? Theme.accentDim : Theme.border
                implicitHeight: cardColumn.implicitHeight + 16
                height: implicitHeight

                Column {
                    id: cardColumn
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.margins: 8
                    spacing: Theme.space2

                    RowLayout {
                        width: parent.width
                        spacing: Theme.space3

                        Text {
                            text: (root.field.label !== undefined ? root.field.label : "Item")
                                  + " " + (card.index + 1)
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            font.bold: true
                        }

                        Item { Layout.fillWidth: true }

                        Text {
                            visible: root.errorTextFor(card.index) !== ""
                            text: root.errorTextFor(card.index)
                            color: Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                            Layout.maximumWidth: 260
                        }

                        FerrousButton {
                            text: "Remove"
                            compact: true
                            onClicked: root.removeItem(card.index)
                        }
                    }

                    Repeater {
                        model: root.recordFields()

                        SettingsField {
                            required property var modelData

                            width: cardColumn.width
                            field: modelData
                            record: root.records[card.index]
                            owner: root
                            path: root.path + "[" + card.index + "]." + modelData.path
                        }
                    }
                }
            }
        }

        RowLayout {
            width: parent.width
            spacing: Theme.space3

            FerrousButton {
                text: "+ Add"
                compact: true
                onClicked: root.addItem()
            }

            Text {
                Layout.fillWidth: true
                text: root.errorText()
                color: Theme.warn
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }
    }

    function errorText() {
        var dependency = configBridge.revision + configBridge.errorCount
        return dependency >= 0 ? configBridge.errorAt(root.path) : ""
    }

    function errorTextFor(index) {
        var dependency = configBridge.revision + configBridge.errorCount
        return dependency >= 0 ? configBridge.errorAt(root.path + "[" + index + "]") : ""
    }
}
