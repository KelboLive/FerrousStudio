import QtQuick
import FerrousShell 1.0
import com.kdab.dockwidgets 2.0

// Dock tab strip for KDDockWidgets (FerrousViewFactory::tabbarFilename()).
//
// Loaded by URL, not through the module, so the module import above is what brings the Theme
// singleton into scope.
//
// Kit "Tabs" (docs/UI-REDESIGN-COVERAGE.md nook 5): 28 px, the current tab on the panel colour
// with a 2 px accent underline, hover +4.5 % white, quiet muted labels. It derives from
// TabBarBase, which owns the visibility rule (shown only with 2+ tabs), the current-tab
// plumbing and the drag redirector; this file supplies what KDDW calls back for:
// getTabAtIndex() and getTabIndexAtPosition(). Clicks and drags arrive through KDDW's
// redirector (the mouse area above everything), so the tabs draw and are hit-tested, and do not
// handle the mouse themselves - the same arrangement as KDDW's own TabBar.qml.
//
// Not done here: tab reordering (KDDW's Qt Quick backend has none) and a per-tab close key.
TabBarBase {
    id: root

    implicitHeight: Theme.controlMd

    function getTabAtIndex(index) {
        return tabs.itemAt(index)
    }

    // `globalPoint` is a global position, as in KDDW's TabBar.qml. When nothing is under it the
    // current tab is returned, as KDDW's does.
    function getTabIndexAtPosition(globalPoint) {
        for (let i = 0; i < tabs.count; ++i) {
            const tab = tabs.itemAt(i)
            if (!tab)
                continue
            const local = tab.mapFromGlobal(globalPoint.x, globalPoint.y)
            if (tab.contains(local))
                return i
        }
        return root.currentTabIndex
    }

    // The strip: panel colour, rule underneath.
    Rectangle {
        anchors.fill: parent
        z: -1
        color: Theme.panelFill

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }
    }

    Row {
        id: strip
        anchors.left: parent.left
        anchors.leftMargin: Theme.space2
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        spacing: Theme.space1

        Repeater {
            id: tabs
            model: root.groupCpp ? root.groupCpp.tabBar.dockWidgetModel : 0

            delegate: Rectangle {
                id: tab

                required property int index
                required property string title
                // KDDW finds tabs by this property.
                readonly property int tabIndex: index
                readonly property bool current: index === root.currentTabIndex

                height: strip.height
                width: Math.min(Theme.scaled(180), label.implicitWidth + Theme.space5 + Theme.space2)
                radius: Theme.radiusSm
                color: current ? Theme.panel
                               : tabHover.hovered ? Theme.hover : "transparent"

                Accessible.role: Accessible.PageTab
                Accessible.name: tab.title
                Accessible.selected: tab.current

                HoverHandler { id: tabHover }

                Text {
                    id: label
                    anchors.centerIn: parent
                    width: Math.min(implicitWidth, tab.width - Theme.space5)
                    text: tab.title
                    color: tab.current || tabHover.hovered ? Theme.text : Theme.muted
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    font.weight: tab.current ? Font.DemiBold : Font.Normal
                    elide: Text.ElideRight
                    Accessible.ignored: true
                }

                // Current-tab marker: 2 px accent underline inside the tab.
                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    anchors.leftMargin: Theme.space2
                    anchors.rightMargin: Theme.space2
                    height: Theme.focusWidth
                    radius: 1
                    color: Theme.accent
                    visible: tab.current
                }
            }
        }
    }
}
