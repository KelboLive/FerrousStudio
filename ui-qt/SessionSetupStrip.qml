import QtQuick
import QtQuick.Layouts

// First-run guidance strip (owner P3): Add a source → Choose a scene → Start
// streaming. It is a 34 px row under the app bar, visible ONLY while the
// workspace is not set up (no sources or no scenes) and the engine is up, so a
// returning configured workspace never sees it. Every step calls the same entry
// point the empty states and the app bar already use — no wizard, no new state.
// The dismiss key hides it for this session; it is not persisted.
Rectangle {
    id: strip

    property bool engineReady: false
    property bool hasSources: false
    property bool hasScenes: false
    property bool dismissed: false

    signal addSourceRequested()
    signal chooseSceneRequested()
    signal streamRequested()

    readonly property bool done: hasSources && hasScenes
    visible: engineReady && !done && !dismissed
    implicitHeight: Theme.scaled(34)
    color: Theme.surface

    Accessible.role: Accessible.Grouping
    Accessible.name: qsTr("Get set up: add a source, choose a scene, start streaming")

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.dividerWidth
        color: Theme.border
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: Theme.space4
        anchors.rightMargin: Theme.space2
        spacing: Theme.space3

        Text {
            text: qsTr("GET SET UP")
            color: Theme.faint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 1
            Accessible.ignored: true
        }

        // A Step is an Item, not a layout: the MouseArea needs to anchor over the
        // whole step, which a RowLayout child may not do.
        component Step: Item {
            id: step

            required property int number
            required property string label
            required property bool complete
            required property bool active

            signal clicked()

            implicitWidth: stepRow.implicitWidth
            implicitHeight: Math.max(Theme.scaled(22), stepRow.implicitHeight)

            RowLayout {
                id: stepRow
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space2

                Rectangle {
                    implicitWidth: Theme.scaled(16)
                    implicitHeight: Theme.scaled(16)
                    radius: Theme.pill(height)
                    color: "transparent"
                    border.width: Theme.borderWidth
                    border.color: step.complete
                                  ? Qt.rgba(Theme.mockGood.r, Theme.mockGood.g, Theme.mockGood.b, 0.65)
                                  : (step.active ? Theme.accent : Theme.border)

                    Text {
                        anchors.centerIn: parent
                        text: step.complete ? "\uE73E" : String(step.number)
                        color: step.complete ? Theme.mockGood
                               : (step.active ? Theme.accent : Theme.faint)
                        font.family: step.complete ? Theme.iconFont : Theme.monoFont
                        font.pixelSize: step.complete ? Theme.iconSm : Theme.fontMicro
                        Accessible.ignored: true
                    }
                }

                Text {
                    text: step.label
                    color: step.complete ? Theme.muted
                           : (step.active ? Theme.text : Theme.faint)
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    elide: Text.ElideRight
                    Accessible.ignored: true
                }
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("Step %1: %2").arg(step.number).arg(step.label)
            Accessible.description: step.complete ? qsTr("Done") : ""
            Accessible.onPressAction: if (!step.complete && step.active) step.clicked()

            MouseArea {
                anchors.fill: parent
                anchors.margins: -Theme.space1
                enabled: strip.visible && step.active && !step.complete
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                onClicked: step.clicked()
            }
        }

        Step {
            number: 1
            label: qsTr("Add a source")
            complete: strip.hasSources
            active: true
            onClicked: strip.addSourceRequested()
        }

        Rectangle {
            implicitWidth: 1
            implicitHeight: Theme.scaled(12)
            color: Theme.lineSoft
            Accessible.ignored: true
        }

        Step {
            number: 2
            label: qsTr("Choose a scene")
            complete: strip.hasScenes
            active: strip.hasSources
            onClicked: strip.chooseSceneRequested()
        }

        Rectangle {
            implicitWidth: 1
            implicitHeight: Theme.scaled(12)
            color: Theme.lineSoft
            Accessible.ignored: true
        }

        Step {
            number: 3
            label: qsTr("Start streaming")
            complete: false
            active: strip.hasSources && strip.hasScenes
            onClicked: strip.streamRequested()
        }

        Item { Layout.fillWidth: true }

        // Dismiss for this session; a configured workspace never shows the strip.
        Item {
            implicitWidth: Theme.scaled(22)
            implicitHeight: Theme.scaled(22)

            Text {
                anchors.centerIn: parent
                text: "\uE711"
                color: dismissHover.hovered ? Theme.text : Theme.faint
                font.family: Theme.iconFont
                font.pixelSize: Theme.iconSm
                Accessible.ignored: true
            }

            HoverHandler { id: dismissHover }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("Dismiss setup steps")
            Accessible.onPressAction: strip.dismissed = true

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: strip.dismissed = true
            }
        }
    }
}
