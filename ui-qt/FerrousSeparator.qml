import QtQuick 2.6
import com.kdab.dockwidgets 2.0
import FerrousShell 1.0

// FerrousSeparator.qml — KDDW's Separator repainted as the mockup's grid gap.
//
// The mockup's studio area is `display:grid; gap:1px; background:var(--line)`
// (docs/mockups/ui-studio-v4.html): flat cells separated by 1 px line-coloured
// hairlines. KDDW's stock separator is a 5 px `systemPalette.window` strip
// between the group frames — a dark gutter, not a hairline. The ViewFactory
// points KDDW here (FerrousViewFactory::separatorFilename()); the fill is the
// theme's border token (the mockup's --line), and Config::setSeparatorThickness(1)
// in main.cpp makes the strip 1 px.
//
// Same contract as the stock file: the SeparatorView drives the drag, so the
// MouseArea forwards press/release/move/double-click exactly as KDDW's own.
// Note the grab target is now 1 px wide — resizing a dock means aiming at the
// hairline; logged as the known cost of grid parity in docs/wip/ui-parity.
Rectangle {
    id: root

    anchors.fill: parent

    color: Theme.border

    readonly property SeparatorView kddwSeparator: parent // qmllint disable incompatible-type

    MouseArea {
        cursorShape: root.kddwSeparator ? (root.kddwSeparator.isVertical ? Qt.SizeVerCursor : Qt.SizeHorCursor) : Qt.SizeHorCursor
        anchors.fill: parent
        onPressed: {
            root.kddwSeparator.onMousePressed();
        }

        onReleased: {
            root.kddwSeparator.onMouseReleased();
        }

        onPositionChanged: mouse => {
            root.kddwSeparator.onMouseMoved(Qt.point(mouse.x, mouse.y));
        }

        onDoubleClicked: {
            root.kddwSeparator.onMouseDoubleClicked();
        }
    }
}