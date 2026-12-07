import QtQuick
import FerrousShell 1.0
import com.kdab.dockwidgets 2.0

// Dock title bar for KDDockWidgets (loaded through FerrousViewFactory::titleBarFilename()).
//
// It is loaded by URL, not through the module, so the module import above is what brings the
// Theme singleton into scope — same-module files get that scope for free, URL-loaded ones do not.
//
// It replaces KDDW's SystemPalette-driven TitleBar.qml with the kit's dock header
// (docs/mockups/ui-studio-v4.html ".dockh"): 30 px, the dock's name as a tracked 9 px
// kicker, the dock's registered actions beside it (DockActions.qml), a 1 px rule
// underneath, and 24 px keys for Float / Close drawn in the shell's own state model
// (hover +4.5 % white, 2 px focus ring, disabled 40 %). It derives from TitleBarBase, which owns
// the drag area, the double-click handler and the C++ wiring (titleBarCpp), exactly as KDDW
// documents for custom title bars. Floating windows load the same file.
//
// No stock Qt controls are used. The keys are Rectangle + MouseArea like KDDW's own, but they
// take Tab focus and Return/Space, and carry an Accessible name: KDDW's keys had neither, which
// is why DockRail used to carry a "Panel menu" with the same commands.
TitleBarBase {
    id: root

    heightWhenVisible: Theme.rowDock
    color: Theme.panelFill

    Accessible.role: Accessible.ToolBar
    Accessible.name: qsTr("%1 panel header").arg(root.title)

    // The mockup's header is one row at 100 % on a 1440 px window. Docks can be
    // far narrower and Windows text size runs to 225 %, so the row degrades in
    // a stated order instead of painting over its neighbours (the a11y text-size
    // case at 200 % caught exactly that): the kicker elides first, then the lead
    // actions drop (the preview's frame switch), then the right actions; the
    // Float/Close keys stay, because they are the only way to close a dock.
    // `clip` is the last line of defence for anything the budgets miss.
    clip: true

    readonly property int kickerMin: Theme.scaled(24)

    function fits(extra) {
        return root.width >= root.kickerMin + extra + actions.implicitWidth
                           + keys.width + Theme.space3 * 4
    }

    // The dock's name: the mockup's `.kicker` — 9 px uppercase tracked faint,
    // brighter while this dock holds focus. The mockup sets 9.5 px; Qt 6.8.3
    // drops a fractional pixelSize, so 9 (Theme.qml's integer ramp).
    // Width is capped against the right action row (not the lead row, which
    // sits after it) so elision works without a circular anchor.
    Text {
        id: kicker
        anchors.left: parent.left
        anchors.leftMargin: Theme.space3 + Theme.space1
        anchors.verticalCenter: parent.verticalCenter
        width: Math.max(0, Math.min(implicitWidth, actions.x - x - Theme.space3))
        text: DockActions.kickerFor(root.title) !== "" ? DockActions.kickerFor(root.title)
                                                       : root.title
        color: root.isFocused ? Theme.text : Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        font.capitalization: Font.AllUppercase
        font.letterSpacing: 1.2
        elide: Text.ElideRight
        Accessible.ignored: true
    }

    // Lead actions: the mockup's `.dockh` splits its content around a `grow`
    // spacer — the preview's segmented switch and the mixer's LUFS / 48 kHz
    // chips hug the kicker; "+"/"⌕" and the clip/Reset chips sit right. Panels
    // register the lead half through DockActions.registerLead.
    Row {
        id: lead
        anchors.left: kicker.right
        anchors.leftMargin: Theme.space2 + 1   // mockup .dockh gap: 7px
        anchors.verticalCenter: parent.verticalCenter
        spacing: Theme.space1 + 1              // mockup .dockh gap: 7px
        // Dropped before anything else when the row cannot hold it (see fits()).
        visible: root.fits(lead.implicitWidth)

        Loader {
            sourceComponent: DockActions.leadComponentFor(root.title)
        }
    }

    // The mockup's `.dockh` carries the dock's own actions beside the kicker
    // ("+" and the search lens on Scenes, the segmented view switch on
    // Preview…). Panels register a Component of those actions through
    // DockActions.qml keyed by their dock title; this Loader instantiates it.
    // Without an entry the row is empty and the header is kicker + keys alone.
    Row {
        id: actions
        anchors.right: keys.left
        anchors.verticalCenter: parent.verticalCenter
        spacing: Theme.space1
        // Second to go, after the lead row (see fits()).
        visible: root.width >= actions.implicitWidth + keys.width
                            + root.kickerMin + Theme.space3 * 3

        Loader {
            sourceComponent: DockActions.componentFor(root.title)
        }
    }

    // Float/Close are KDDW's own contract with the dock (drag, undock, close);
    // the mockup's header draws no keys, but removing them would strand the
    // user. They sit last, quiet, in the same key visual as the panel actions.
    Row {
        id: keys
        anchors.right: parent.right
        anchors.rightMargin: Theme.space2
        anchors.verticalCenter: parent.verticalCenter
        spacing: Theme.space1

        DockHeaderKey {
            visible: root.minimizeButtonVisible
            iconName: "minimize"
            label: qsTr("Minimize %1").arg(root.title)
            onTriggered: root.minimizeButtonClicked()
        }

        DockHeaderKey {
            visible: root.floatButtonVisible
            iconName: "float"
            label: qsTr("Float %1").arg(root.title)
            onTriggered: root.floatButtonClicked()
        }

        DockHeaderKey {
            visible: root.maximizeButtonVisible
            iconName: root.maximizeUsesRestoreIcon ? "restore" : "maximize"
            label: root.maximizeUsesRestoreIcon ? qsTr("Restore %1").arg(root.title)
                                                : qsTr("Maximize %1").arg(root.title)
            onTriggered: root.maximizeButtonClicked()
        }

        DockHeaderKey {
            enabled: root.closeButtonEnabled
            iconName: "close"
            label: qsTr("Close %1").arg(root.title)
            onTriggered: root.closeButtonClicked()
        }
    }

    // The rule under the header. The mockup's .dockh carries `border-bottom:
    // 1px solid var(--line)` — the full line token, not the softened lineSoft
    // hairline — and this rule is also what separates the header from the
    // flat panel below it now that the panel root has no frame of its own.
    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.dividerWidth
        color: Theme.border
    }
}
