import QtQuick
import QtQuick.Controls

// 1 px rule with 6 px above and below (kit "Context menu": separators as 1 px + 6 px spacing).
MenuSeparator {
    padding: 0
    topPadding: Theme.space2
    bottomPadding: Theme.space2
    implicitHeight: Theme.space3 + Theme.dividerWidth
    contentItem: Rectangle {
        implicitHeight: Theme.dividerWidth
        color: Theme.lineSoft
    }
}
