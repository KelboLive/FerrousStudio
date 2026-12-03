import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

// Bottom status bar: engine lifecycle, version/renderer/scene count, last error,
// DLL path, preview state, active theme and the real client size.
Rectangle {
    id: root

    property bool nativeFallback: false

    implicitHeight: 26
    color: Theme.chrome

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 1
        color: Theme.lineSoft
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 10
        anchors.rightMargin: 10
        spacing: 8

        Rectangle {
            width: 6
            height: 6
            radius: 3
            color: engineBridge.ready ? Theme.ok
                   : engineBridge.loaded ? Theme.warn
                                         : Theme.faint

            HoverHandler { id: engineHover }
        }

        Text {
            text: engineBridge.status
            color: engineBridge.ready ? Theme.muted : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            elide: Text.ElideRight
            Layout.maximumWidth: 210
        }

        Text {
            text: "· state: " + engineBridge.state
                  + (engineBridge.ready ? " · ready" : "")
            visible: engineBridge.state !== ""
            color: engineBridge.ready ? Theme.ok
                   : engineBridge.state === "failed" ? Theme.warn
                                                     : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
            elide: Text.ElideRight
            Layout.maximumWidth: 170
        }

        Text {
            text: "· events: " + engineBridge.eventCount
                  + (engineBridge.droppedEvents > 0
                     ? " · dropped: " + engineBridge.droppedEvents : "")
            visible: engineBridge.eventCount > 0
            color: engineBridge.droppedEvents > 0 ? Theme.warn : Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
        }

        Text {
            text: "event: " + engineBridge.lastEventKind + " · " + engineBridge.lastEvent
            visible: engineBridge.lastEvent !== ""
            color: engineBridge.lastEventError ? Theme.warn : Theme.muted
            font.family: Theme.monoFont
            font.pixelSize: 9
            elide: Text.ElideRight
            Layout.maximumWidth: 300
        }

        Text {
            text: "· " + engineBridge.sceneCount + (engineBridge.sceneCount === 1 ? " scene" : " scenes")
            visible: engineBridge.ready
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
        }

        // Soundboard stub activity: last padTriggered/padReleased/stopAll. The
        // audio backend is a follow-up; this line is the visible acknowledgement
        // while pad edits persist through SoundboardStore.
        Text {
            text: "soundboard: " + soundboardStore.lastAction
            visible: soundboardStore.lastAction !== ""
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            elide: Text.ElideRight
            Layout.maximumWidth: 190
            ToolTip.visible: soundboardHover.hovered
            ToolTip.text: soundboardStore.statusText + "\n" + soundboardStore.storagePath

            HoverHandler { id: soundboardHover }
        }

        Text {
            text: "last error: " + engineBridge.lastError
            visible: engineBridge.lastError !== ""
            color: Theme.warn
            font.family: Theme.monoFont
            font.pixelSize: 9
            elide: Text.ElideRight
            Layout.maximumWidth: 300
        }

        Text {
            text: "· " + engineBridge.libraryPath
            visible: engineBridge.loaded
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
            elide: Text.ElideMiddle
            Layout.maximumWidth: 280
        }

        FerrousButton {
            text: "Re-scan"
            compact: true
            implicitHeight: 18
            onClicked: engineBridge.probe()
        }

        Item { Layout.fillWidth: true }

        Text {
            text: root.nativeFallback
                  ? (previewBridge.active ? "preview: native child"
                                          : "preview: " + previewBridge.statusText)
                  : "preview: " + sharedPreview.pathText
                    + (sharedPreview.active && sharedPreview.fps > 0.5
                       ? " · " + sharedPreview.fps.toFixed(0) + " fps" : "")
            color: (root.nativeFallback ? previewBridge.active : sharedPreview.active)
                   ? Theme.ok : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
        }

        Rectangle {
            width: 1
            height: 12
            color: Theme.lineSoft
        }

        Text {
            text: "dock: " + dockLayout.statusText
            color: dockLayout.lastError !== "" ? Theme.warn : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
            elide: Text.ElideRight
            Layout.maximumWidth: 240
            ToolTip.visible: dockStatusHover.hovered
            ToolTip.text: dockLayout.storagePath
                         + (dockLayout.lastError !== ""
                            ? "\\n" + dockLayout.lastError : "")

            HoverHandler { id: dockStatusHover }
        }

        Rectangle {
            width: 1
            height: 12
            color: Theme.lineSoft
        }

        Text {
            text: "theme: " + Theme.themeName
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
        }

        Rectangle {
            width: 1
            height: 12
            color: Theme.lineSoft
        }

        Text {
            text: "Qt 6 · Direct3D 11"
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: 10
        }

        Rectangle {
            width: 1
            height: 12
            color: Theme.lineSoft
        }

        Text {
            text: Window.width + " × " + Window.height
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: 9
        }
    }

    ToolTip.visible: engineHover.hovered && engineBridge.detail !== ""
    ToolTip.text: engineBridge.detail
    ToolTip.delay: 400
}
