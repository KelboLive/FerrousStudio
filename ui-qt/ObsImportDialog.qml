import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Dialogs

// Import from OBS — detect an install, preview one scene collection, review the
// mapping, then confirm. The preview never changes the live collection: only
// the "Import collection" press calls obsImportBridge.confirmImport(), which
// hands the document to ferrous_engine_set_collection through EngineBridge.
//
// The OBS profile is a separate, clearly labelled choice: "Apply profile" merges
// the profile onto the current Settings and queues apply_settings_async. The
// profile reader never reads the OBS stream key.
//
// A Popup in the window's overlay layer: no KDDW dock, no schema bump, no
// native child HWND. Integer font.pixelSize only (Qt 6.8.3 qml.exe).
Popup {
    id: obsDialog

    property int selectedProfile: obsImportBridge.profiles.length > 0 ? 0 : -1
    property bool showSkipped: false

    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.max(560, Math.min(940, (parent ? parent.width : 940) - 48))
    height: Math.max(420, Math.min(720, (parent ? parent.height : 720) - 48))
    modal: true
    dim: true
    focus: true
    padding: 0
    closePolicy: Popup.CloseOnEscape
    objectName: "obsImportDialog"

    function openDialog() {
        open()
        forceActiveFocus()
        // Detect once, and only while there is nothing to show. Reopening keeps
        // the preview the person already reviewed (and its list entry).
        if (obsImportBridge.available && !obsImportBridge.busy
                && obsImportBridge.collections.length === 0
                && !obsImportBridge.hasReport)
            obsImportBridge.detect()
    }

    function closeDialog() {
        close()
    }

    function count(key) {
        const value = obsImportBridge.counts[key]
        return value === undefined || value === null ? 0 : value
    }

    function statusColor(status) {
        if (status === "ok")
            return Theme.ok
        if (status === "warn")
            return Theme.warn
        if (status === "fail")
            return Theme.rec
        return Theme.faint
    }

    function rowColor(status) {
        if (status === "unsupported")
            return Theme.warn
        if (status === "mapped")
            return Theme.ok
        return Theme.faint
    }

    component Chip: Rectangle {
        id: chip
        property string label: ""
        property color fill: Theme.panelFill
        property color ink: Theme.muted
        implicitWidth: chipText.implicitWidth + 16
        implicitHeight: 22
        radius: Theme.radiusSm
        color: chip.fill
        border.width: 1
        border.color: Theme.border

        Text {
            id: chipText
            anchors.centerIn: parent
            text: chip.label
            color: chip.ink
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
    }

    background: Rectangle {
        color: Theme.modalFill
        radius: Theme.radius
        border.width: 1
        border.color: Theme.border
    }

    // Detection fills the list asynchronously; select the first profile so the
    // separate Apply button is usable without an extra click.
    Connections {
        target: obsImportBridge

        function onInstallChanged() {
            if (obsDialog.selectedProfile < 0 && obsImportBridge.profiles.length > 0) {
                obsDialog.selectedProfile = 0
                profileList.currentIndex = 0
            }
            // Re-sync the collection row after a scan/selection change unless
            // the keyboard owns it (arrow navigation sets it directly).
            if (!collectionList.activeFocus
                    && collectionList.currentIndex !== obsImportBridge.collectionIndex)
                collectionList.currentIndex = obsImportBridge.collectionIndex
        }
    }

    contentItem: Item {
        implicitWidth: 940
        implicitHeight: 720

        Column {
            anchors.fill: parent
            spacing: 0

            // ---------------------------------------------------------- header
            Item {
                width: parent.width
                height: 58

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Text {
                        text: "Import from OBS"
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontHeading
                        font.bold: true
                    }

                    Text {
                        text: "Preview a scene collection and review what will not map. "
                              + "Nothing changes until you press Import."
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    Chip {
                        label: "ABI " + (obsImportBridge.abiVersion !== ""
                                           ? obsImportBridge.abiVersion : "unavailable")
                    }

                    FerrousButton {
                        text: "Close"
                        compact: true
                        onClicked: obsDialog.closeDialog()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ------------------------------------------------------- detection
            Item {
                width: parent.width
                height: 52

                Row {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    Rectangle {
                        width: 8
                        height: 8
                        radius: 4
                        color: obsImportBridge.available
                               ? (obsImportBridge.installFound ? Theme.ok : Theme.warn)
                               : Theme.rec
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    Column {
                        width: parent.width - 330
                        spacing: Theme.space1

                        Text {
                            width: parent.width
                            text: !obsImportBridge.available
                                  ? "OBS import bridge unavailable - " + obsImportBridge.detail
                                  : obsImportBridge.detectText !== ""
                                    ? obsImportBridge.detectText
                                    : obsImportBridge.hasReport
                                      ? "Previewing " + obsImportBridge.previewPath
                                      : "Choose an OBS collection or browse a scene "
                                        + "collection file."
                            color: obsImportBridge.available ? Theme.muted : Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            elide: Text.ElideRight
                        }

                        Text {
                            width: parent.width
                            text: "No file is written to the OBS folders. The imported "
                                  + "collection is kept in memory until you confirm."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            elide: Text.ElideRight
                        }
                    }

                    FerrousButton {
                        text: obsImportBridge.busy ? "Scanning..." : "Scan folder..."
                        compact: true
                        enabled: obsImportBridge.available && !obsImportBridge.busy
                        onClicked: portableDialog.open()
                    }

                    FerrousButton {
                        text: "Browse file..."
                        compact: true
                        enabled: obsImportBridge.available && !obsImportBridge.busy
                        onClicked: collectionDialog.open()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ----------------------------------------------------------- body
            Row {
                width: parent.width
                height: parent.height - 58 - 1 - 52 - 1 - 66

                // ---- left: collections + profiles
                Column {
                    width: 280
                    height: parent.height
                    spacing: 0

                    Item {
                        width: parent.width
                        height: 34
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 20
                            anchors.verticalCenter: parent.verticalCenter
                            text: "OBS COLLECTIONS (" + obsImportBridge.collections.length + ")"
                        }
                    }

                    ListView {
                        id: collectionList
                        width: parent.width - 12
                        height: parent.height - 34 - 190
                        x: 6
                        clip: true
                        model: obsImportBridge.collections
                        currentIndex: obsImportBridge.collectionIndex
                        boundsBehavior: Flickable.StopAtBounds

                        // Keyboard path: Tab reaches the list, arrows move the
                        // row, Enter previews it (the same call the rows use).
                        activeFocusOnTab: true
                        keyNavigationEnabled: true
                        Accessible.role: Accessible.List
                        Accessible.name: qsTr("OBS scene collections")
                        Keys.onReturnPressed: obsImportBridge.selectCollection(currentIndex)
                        Keys.onEnterPressed: obsImportBridge.selectCollection(currentIndex)

                        delegate: Rectangle {
                            width: collectionList.width
                            height: 44
                            radius: Theme.radiusSm
                            color: ListView.isCurrentItem ? Theme.accentSoft
                                                          : (collectionHover.hovered
                                                             ? Theme.hover : "transparent")
                            border.width: ListView.isCurrentItem
                                          ? (collectionList.activeFocus ? 2 : 1) : 0
                            border.color: ListView.isCurrentItem ? Theme.accent
                                                                 : "transparent"

                            HoverHandler { id: collectionHover }

                            Column {
                                anchors.left: parent.left
                                anchors.leftMargin: 10
                                anchors.right: parent.right
                                anchors.rightMargin: 10
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: Theme.space1

                                Text {
                                    width: parent.width
                                    text: modelData.name
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    font.bold: ListView.isCurrentItem
                                    elide: Text.ElideRight
                                }

                                Text {
                                    width: parent.width
                                    text: modelData.path
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideMiddle
                                }
                            }

                            TapHandler {
                                onTapped: {
                                    collectionList.currentIndex = index
                                    collectionList.forceActiveFocus()
                                    obsImportBridge.selectCollection(index)
                                }
                            }
                        }
                    }

                    Item {
                        width: parent.width
                        height: 34
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 20
                            anchors.verticalCenter: parent.verticalCenter
                            text: "PROFILE (SEPARATE CHOICE)"
                        }
                    }

                    ListView {
                        id: profileList
                        width: parent.width - 12
                        height: 62
                        x: 6
                        clip: true
                        model: obsImportBridge.profiles
                        currentIndex: obsDialog.selectedProfile
                        boundsBehavior: Flickable.StopAtBounds

                        // Keyboard path: arrows choose, Enter re-applies the
                        // same choice the mouse makes (cheap property write).
                        activeFocusOnTab: true
                        keyNavigationEnabled: true
                        Accessible.role: Accessible.List
                        Accessible.name: qsTr("OBS profile")
                        onCurrentIndexChanged: {
                            if (currentIndex >= 0)
                                obsDialog.selectedProfile = currentIndex
                        }
                        Keys.onReturnPressed: obsDialog.selectedProfile = currentIndex
                        Keys.onEnterPressed: obsDialog.selectedProfile = currentIndex

                        delegate: Rectangle {
                            width: profileList.width
                            height: 28
                            radius: Theme.radiusSm
                            color: ListView.isCurrentItem ? Theme.accentSoft : "transparent"
                            border.width: ListView.isCurrentItem
                                          && profileList.activeFocus ? 2 : 0
                            border.color: Theme.text

                            Text {
                                anchors.left: parent.left
                                anchors.leftMargin: 10
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                text: modelData.name
                                color: ListView.isCurrentItem ? Theme.text : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                elide: Text.ElideRight
                            }

                            TapHandler {
                                onTapped: {
                                    profileList.currentIndex = index
                                    profileList.forceActiveFocus()
                                    obsDialog.selectedProfile = index
                                }
                            }
                        }

                        Text {
                            anchors.centerIn: parent
                            visible: profileList.count === 0
                            text: "No OBS profile found"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }

                    Item {
                        width: parent.width
                        height: 94

                        Column {
                            anchors.left: parent.left
                            anchors.leftMargin: 12
                            anchors.right: parent.right
                            anchors.rightMargin: 12
                            spacing: Theme.space2

                            FerrousButton {
                                width: parent.width
                                text: obsImportBridge.profileState === "applying"
                                      ? "Reading profile..."
                                      : "Apply profile (separate)"
                                compact: true
                                enabled: obsImportBridge.available
                                         && obsImportBridge.profileState !== "applying"
                                         && obsDialog.selectedProfile >= 0
                                         && engineBridge.ready
                                onClicked: obsImportBridge.applyProfile(
                                               obsDialog.selectedProfile)
                            }

                            Text {
                                width: parent.width
                                text: obsImportBridge.profileText !== ""
                                      ? obsImportBridge.profileText
                                      : "Optional. Merges the profile's canvas, frame rate, "
                                        + "bitrate and service onto your current Settings. "
                                        + "Your stream key is not read from OBS."
                                color: obsImportBridge.profileState === "failed" ? Theme.warn
                                                                                 : Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                                maximumLineCount: 4
                                elide: Text.ElideRight
                            }
                        }
                    }
                }

                Rectangle {
                    width: 1
                    height: parent.height
                    color: Theme.lineSoft
                }

                // ---- right: report
                Column {
                    width: parent.width - 281
                    height: parent.height
                    spacing: 0

                    // counts / summary
                    Item {
                        width: parent.width
                        height: 64

                        Column {
                            anchors.left: parent.left
                            anchors.leftMargin: 18
                            anchors.right: parent.right
                            anchors.rightMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space3

                            Text {
                                width: parent.width
                                text: obsImportBridge.busy ? "Reading the collection..."
                                      : obsImportBridge.hasReport
                                        ? obsImportBridge.reportName + "  -  "
                                          + obsImportBridge.reportSummary
                                        : obsImportBridge.reportError !== ""
                                          ? obsImportBridge.reportError
                                          : "Pick a collection on the left (or browse a file) "
                                            + "to see its mapping."
                                color: obsImportBridge.reportError !== "" ? Theme.warn
                                                                          : Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            Row {
                                spacing: Theme.space3

                                Chip {
                                    label: count("scenes") + " scenes"
                                    ink: Theme.muted
                                }
                                Chip {
                                    label: count("items") + " items"
                                    ink: Theme.muted
                                }
                                Chip {
                                    label: count("mapped") + " mapped"
                                    ink: Theme.ok
                                }
                                Chip {
                                    label: count("unsupported") + " unsupported"
                                    ink: count("unsupported") > 0 ? Theme.warn : Theme.muted
                                }
                                Chip {
                                    label: obsImportBridge.skipped.length + " skipped"
                                    ink: Theme.muted
                                }
                                Chip {
                                    label: obsImportBridge.warnings.length + " warnings"
                                    ink: obsImportBridge.warnings.length > 0 ? Theme.warn
                                                                              : Theme.muted
                                }
                            }
                        }
                    }

                    Rectangle {
                        width: parent.width
                        height: 1
                        color: Theme.lineSoft
                    }

                    // sources table
                    Item {
                        width: parent.width
                        height: 30
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: "PER-SOURCE MAPPING"
                        }
                        SectionLabel {
                            anchors.right: parent.right
                            anchors.rightMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: obsImportBridge.hasReport
                                  ? obsImportBridge.sources.length + " ROW(S)" : ""
                        }
                    }

                    ListView {
                        id: sourceList
                        width: parent.width - 24
                        height: parent.height - 64 - 1 - 30 - 132
                        x: 12
                        clip: true
                        model: obsImportBridge.sources
                        boundsBehavior: Flickable.StopAtBounds

                        delegate: Rectangle {
                            width: sourceList.width
                            height: modelData.reason !== "" && modelData.reason !== undefined
                                    ? 46 : 32
                            radius: Theme.radiusSm
                            color: index % 2 === 0 ? Theme.panelFill : "transparent"

                            Row {
                                anchors.left: parent.left
                                anchors.leftMargin: 8
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.top: parent.top
                                anchors.topMargin: 6
                                spacing: Theme.space3

                                Text {
                                    width: 150
                                    text: modelData.scene + " / " + modelData.item
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    elide: Text.ElideRight
                                }

                                Text {
                                    width: 150
                                    text: modelData.obsKind
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    width: 150
                                    text: modelData.mapped
                                          ? "-> " + modelData.label
                                          : "unsupported" + (modelData.bridged
                                                             ? " (runs in OBS)" : " (not imported)")
                                    color: obsDialog.rowColor(modelData.status)
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                }

                                Text {
                                    width: parent.width - 468
                                    text: modelData.reason !== undefined ? modelData.reason : ""
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    elide: Text.ElideRight
                                    visible: modelData.reason !== undefined
                                             && modelData.reason !== ""
                                }
                            }

                            Rectangle {
                                visible: modelData.notes !== undefined
                                         && modelData.notes.length > 0
                                anchors.left: parent.left
                                anchors.leftMargin: 8
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                anchors.top: parent.top
                                anchors.topMargin: 28
                                height: 1
                                color: Theme.lineSoft
                            }
                        }

                        Text {
                            anchors.centerIn: parent
                            visible: sourceList.count === 0
                            text: obsImportBridge.hasReport
                                  ? "This collection has no items."
                                  : "No preview yet."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                        }
                    }

                    // skipped / warnings
                    Rectangle {
                        width: parent.width
                        height: 1
                        color: Theme.lineSoft
                    }

                    Item {
                        width: parent.width
                        height: 30
                        SectionLabel {
                            anchors.left: parent.left
                            anchors.leftMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: "SKIPPED (" + obsImportBridge.skipped.length
                                  + ")  -  WARNINGS (" + obsImportBridge.warnings.length + ")"
                        }
                        FerrousButton {
                            anchors.right: parent.right
                            anchors.rightMargin: 18
                            anchors.verticalCenter: parent.verticalCenter
                            text: obsDialog.showSkipped ? "Hide skipped" : "Show skipped"
                            compact: true
                            onClicked: obsDialog.showSkipped = !obsDialog.showSkipped
                        }
                    }

                    ScrollView {
                        width: parent.width
                        height: 100
                        clip: true
                        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                        contentWidth: availableWidth

                        Column {
                            width: parent.width
                            spacing: Theme.space1

                            Repeater {
                                model: obsDialog.showSkipped
                                       ? obsImportBridge.skipped : []

                                delegate: Text {
                                    width: parent.width - 36
                                    x: 18
                                    text: "- " + modelData.kind + ": "
                                          + (modelData.item !== "" ? modelData.item + " - " : "")
                                          + (modelData.reason !== ""
                                             ? modelData.reason : modelData.message)
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }
                            }

                            Repeater {
                                model: obsImportBridge.warnings

                                delegate: Text {
                                    width: parent.width - 36
                                    x: 18
                                    text: "! " + modelData
                                    color: Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }
                            }

                            Text {
                                x: 18
                                width: parent.width - 36
                                visible: obsImportBridge.hasReport
                                         && obsImportBridge.warnings.length === 0
                                         && obsImportBridge.skipped.length === 0
                                text: "Nothing skipped; no warnings."
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 1
                color: Theme.lineSoft
            }

            // ---------------------------------------------------------- footer
            Item {
                width: parent.width
                height: 66

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: parent.right
                    anchors.rightMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space2

                    Text {
                        width: parent.width
                        text: obsImportBridge.importText !== ""
                              ? obsImportBridge.importText
                              : obsImportBridge.hasReport
                                ? "Confirm to replace the live collection. Review the "
                                  + "unsupported rows and warnings above."
                                : "Preview is mandatory: the live collection is untouched "
                                  + "until Import collection is pressed."
                        color: obsImportBridge.importState === "failed" ? Theme.warn
                              : obsImportBridge.importState === "imported" ? Theme.ok
                                                                           : Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        text: "Unsupported items are listed with their reason. \"Runs in OBS\" "
                              + "items keep working only while OBS Studio (and the plugin) is "
                              + "installed."
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    FerrousButton {
                        text: "Clear preview"
                        compact: true
                        enabled: obsImportBridge.hasReport && !obsImportBridge.busy
                        onClicked: {
                            obsImportBridge.clearPreview()
                        }
                    }

                    FerrousButton {
                        text: obsImportBridge.importState === "imported"
                              ? "Imported" : "Import collection"
                        accent: obsImportBridge.importState !== "imported"
                        compact: false
                        enabled: obsImportBridge.available
                                 && obsImportBridge.hasReport
                                 && !obsImportBridge.busy
                                 && obsImportBridge.importState !== "imported"
                        onClicked: obsImportBridge.confirmImport()
                    }
                }
            }
        }
    }

    FileDialog {
        id: collectionDialog
        title: "Choose an OBS scene collection"
        nameFilters: ["OBS scene collection (*.json)", "All files (*)"]
        onAccepted: obsImportBridge.importFile(selectedFile.toString())
    }

    FolderDialog {
        id: portableDialog
        title: "Choose the OBS data folder (the one containing 'basic')"
        onAccepted: obsImportBridge.scan(selectedFolder.toString())
    }
}
