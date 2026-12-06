import QtQuick 2.9

// FerrousDockWidgetView.qml — KDDW's DockWidgetView with the white fill removed.
//
// WHY THIS FILE EXISTS. KDDW's stock DockWidgetView is a `Rectangle` with no
// `color`, i.e. opaque white. Our panels are rounded (Theme.radius, 12 on
// Graphite), so the white showed through the corner cut-outs as bright wedges
// wherever two docks met (measured: pure #FFFFFF at the Scenes/Sources
// boundary in parity-dock-chrome-normal.png, same defect on every dock edge,
// on all three themes). The ViewFactory points KDDW at this file instead —
// same contract as the stock view (an Item filling the dock widget, exposing
// `dockWidgetCpp`), only transparent, so whatever the window paints behind
// the group shows through instead.
//
// Registered via FerrousViewFactory::dockwidgetFilename() in main.cpp; a
// missing resource degrades to KDDW's stock file (the old white look), never
// to a missing view.

Rectangle {
    id: root

    readonly property QtObject dockWidgetCpp: parent

    anchors.fill: parent
    color: "transparent"
}