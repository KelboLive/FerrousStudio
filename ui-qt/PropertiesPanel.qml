import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// Properties dock for the source selected in SourcesPanel. Name, kind,
// visibility and the basic transform come from EngineBridge.sources (parsed
// collection JSON); edits go back through ferrous_source_update_json (name /
// transform) and ferrous_source_set_visible. Native size/error comes from
// ferrous_source_info.
Rectangle {
    id: root

    property real selectedSourceId: -1
    property real tx: 0
    property real ty: 0
    property real tscale: 1
    property real topacity: 1
    property string infoText: ""

    // "Filters…" switches the Properties group to the Filters tab (KDDW).
    signal filtersRequested()

    readonly property var sourceData: {
        const list = engineBridge.sources
        for (let i = 0; i < list.length; ++i) {
            if (Number(list[i].id) === Number(root.selectedSourceId)) {
                const item = list[i]
                return {
                    valid: true,
                    id: item.id,
                    name: item.name,
                    kind: item.kind,
                    kindLabel: item.kindLabel,
                    visible: item.visible,
                    locked: item.locked,
                    x: item.x,
                    y: item.y,
                    scaleX: item.scaleX,
                    scaleY: item.scaleY,
                    opacity: item.opacity
                }
            }
        }
        return { valid: false }
    }

    function syncFromSource() {
        const source = root.sourceData
        if (!source.valid)
            return
        root.tx = Number(source.x)
        root.ty = Number(source.y)
        root.tscale = Number(source.scaleX)
        root.topacity = Number(source.opacity)
        const info = JSON.parse(engineBridge.sourceInfo(Number(source.id)))
        if (info.width > 0 && info.height > 0)
            root.infoText = "native " + info.width + " × " + info.height
        else if (info.error !== undefined && info.error !== "")
            root.infoText = "source error: " + info.error
        else
            root.infoText = "native size not reported yet"
    }

    function commitTransform() {
        const source = root.sourceData
        if (!source.valid)
            return
        engineBridge.setSourceTransform(Number(source.id), root.tx, root.ty,
                                        root.tscale, root.topacity)
    }

    // Used by --verify and by the Reset button.
    function setTransform(x, y, scale, opacity) {
        root.tx = x
        root.ty = y
        root.tscale = scale
        root.topacity = opacity
        root.commitTransform()
    }

    function toggleVisibility() {
        const source = root.sourceData
        if (source.valid)
            engineBridge.setSourceVisible(Number(source.id), !source.visible)
    }

    color: Theme.panelFill
    radius: Theme.radius
    border.width: 1
    border.color: Theme.lineSoft

    onSourceDataChanged: {
        if (root.sourceData.valid)
            root.syncFromSource()
        else
            root.infoText = ""
    }

    Timer {
        id: commitDebounce
        interval: 140
        repeat: false
        onTriggered: root.commitTransform()
    }

    Component.onCompleted: if (root.sourceData.valid) root.syncFromSource()

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: Theme.pad
        spacing: Theme.gap

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            Text {
                text: "PROPERTIES"
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: 10
                font.bold: true
                font.letterSpacing: 1.2
            }

            Item { Layout.fillWidth: true }

            Text {
                text: root.sourceData.valid ? ("id " + root.sourceData.id) : "no selection"
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 8
                elide: Text.ElideRight
            }
        }

        Rectangle {
            Layout.fillWidth: true
            height: 1
            color: Theme.lineSoft
        }

        // Empty state.
        Text {
            Layout.fillWidth: true
            visible: !root.sourceData.valid
            text: "Select a source in the Sources dock to edit its transform."
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 11
            wrapMode: Text.WordWrap
        }

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: root.sourceData.valid
            spacing: 4

            Text {
                Layout.fillWidth: true
                text: root.sourceData.valid ? root.sourceData.name : ""
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: 14
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                Rectangle {
                    implicitWidth: kindText.implicitWidth + 12
                    height: 18
                    radius: Theme.radiusSm
                    color: Theme.surface
                    border.width: 1
                    border.color: Theme.border

                    Text {
                        id: kindText
                        anchors.centerIn: parent
                        text: root.sourceData.valid ? root.sourceData.kindLabel : ""
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: 9
                    }
                }

                Text {
                    Layout.fillWidth: true
                    text: root.sourceData.valid && root.sourceData.locked ? "locked" : ""
                    visible: text !== ""
                    color: Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: 8
                }

                FerrousButton {
                    text: root.sourceData.valid && root.sourceData.visible ? "Visible" : "Hidden"
                    compact: true
                    selected: root.sourceData.valid ? root.sourceData.visible : false
                    onClicked: root.toggleVisibility()
                }

                FerrousButton {
                    text: "Filters…"
                    compact: true
                    enabled: root.sourceData.valid
                    onClicked: root.filtersRequested()

                    ToolTip.visible: hovered
                    ToolTip.text: "Edit this source's video and audio filter chains"
                }
            }

            Text {
                Layout.fillWidth: true
                text: root.sourceData.valid
                      ? (root.sourceData.kind + " · " + root.infoText)
                      : ""
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 8
                elide: Text.ElideRight
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.topMargin: 4
                height: 1
                color: Theme.lineSoft
            }

            TransformRow {
                Layout.fillWidth: true
                label: "X"
                from: -1920
                to: 1920
                step: 1
                decimals: 0
                suffix: " px"
                value: root.tx
                onValueEdited: function (v) {
                    root.tx = v
                    commitDebounce.restart()
                }
                onCommitted: root.commitTransform()
            }

            TransformRow {
                Layout.fillWidth: true
                label: "Y"
                from: -1080
                to: 1080
                step: 1
                decimals: 0
                suffix: " px"
                value: root.ty
                onValueEdited: function (v) {
                    root.ty = v
                    commitDebounce.restart()
                }
                onCommitted: root.commitTransform()
            }

            TransformRow {
                Layout.fillWidth: true
                label: "Scale"
                from: 0.05
                to: 3
                step: 0.01
                decimals: 2
                value: root.tscale
                onValueEdited: function (v) {
                    root.tscale = v
                    commitDebounce.restart()
                }
                onCommitted: root.commitTransform()
            }

            TransformRow {
                Layout.fillWidth: true
                label: "Opacity"
                from: 0
                to: 1
                step: 0.01
                decimals: 2
                value: root.topacity
                onValueEdited: function (v) {
                    root.topacity = v
                    commitDebounce.restart()
                }
                onCommitted: root.commitTransform()
            }

            Item { Layout.fillHeight: true }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                FerrousButton {
                    Layout.fillWidth: true
                    text: "Reset"
                    compact: true
                    onClicked: root.setTransform(0, 0, 1, 1)
                }

                FerrousButton {
                    Layout.fillWidth: true
                    text: "Apply"
                    compact: true
                    accent: true
                    onClicked: root.commitTransform()
                }
            }

            Text {
                Layout.fillWidth: true
                text: engineBridge.collectionStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: 8
                elide: Text.ElideRight
            }
        }
    }
}
