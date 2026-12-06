import QtQuick
import QtQuick.Controls

// The one popup-menu surface (docs/mockups/ui-kit.html "Menu"): popupFill, 1 px border,
// radius 6 rows inside a radiusControl plate, 4 px inset. Items are FerrousMenuItem; a plain
// MenuSeparator below is restyled by FerrousMenuRule.
Menu {
    id: menu

    padding: Theme.space2
    topPadding: Theme.space2
    bottomPadding: Theme.space2

    background: Rectangle {
        color: Theme.popupFill
        radius: Theme.radiusControl
        border.width: Theme.borderWidth
        border.color: Theme.border
    }
}
