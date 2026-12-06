import QtQuick
import QtQuick.Controls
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
// native child HWND. Layout follows docs/mockups/ui-recovery.html §2 with the
// part the bridge really has: detection, the collection/profile lists, the
// report's own counts, the per-item mapping (unsupported rows keep the
// importer's sentence) and the skipped/warning list. Selection and per-conflict
// answers are not in ObsImportBridge yet, so this dialog does not draw controls
// for them - it previews the whole collection, which is what the bridge does.
//
// Integer font.pixelSize only (Qt 6.8.3 qml.exe).
FerrousDialog {
    id: obsDialog

    property int selectedProfile: obsImportBridge.profiles.length > 0 ? 0 : -1
    property bool showSkipped: false

    implicitWidth: 940
    implicitHeight: 640
    title: qsTr("Import from OBS")
    subtitle: qsTr("Preview a scene collection and review what will not map. "
                   + "Nothing changes until you press Import.")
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

    // What happened to one item, in the report's own words: mapped items name
    // their Ferrous kind, an unsupported item says whether it still runs through
    // the OBS bridge or is not imported at all.
    function sourceResultText(row) {
        if (row.mapped === true)
            return "→ " + row.label
        if (row.bridged === true)
            return "unsupported · runs in OBS"
        return "unsupported · not imported"
    }

    function sourceResultInk(row) {
        if (row.mapped === true)
            return Theme.ok
        return row.bridged === true ? Theme.warn : Theme.faint
    }

    component Chip: Rectangle {
        id: chip
        property string label: ""
        property color ink: Theme.muted
        implicitWidth: chipText.implicitWidth + 14
        implicitHeight: 20
        width: implicitWidth
        height: implicitHeight
        radius: Theme.pill(height)
        color: Qt.rgba(chip.ink.r, chip.ink.g, chip.ink.b, 0.10)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(chip.ink.r, chip.ink.g, chip.ink.b, 0.42)

        Text {
            id: chipText
            anchors.centerIn: parent
            text: chip.label
            color: chip.ink
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.weight: Font.DemiBold
        }
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
        font.weight: Font.DemiBold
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

    headerActions: [
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: obsDialog.closeDialog()
        }
    ]

    footerText: obsImportBridge.importText !== ""
                ? obsImportBridge.importText
                : obsImportBridge.hasReport
                  ? qsTr("Confirm to replace the live collection. Review the unsupported "
                         + "rows and warnings above.")
                  : qsTr("Preview is mandatory: the live collection is untouched until "
                         + "Import collection is pressed.")
    footerTextWarn: obsImportBridge.importState === "failed"

    footerActions: [
        FerrousButton {
            text: qsTr("Clear preview")
            compact: true
            enabled: obsImportBridge.hasReport && !obsImportBridge.busy
            onClicked: obsImportBridge.clearPreview()
        },
        FerrousButton {
            text: obsImportBridge.importState === "imported"
                  ? qsTr("Imported") : qsTr("Import collection")
            accent: obsImportBridge.importState !== "imported"
            implicitHeight: Theme.controlMd
            enabled: obsImportBridge.available
                     && obsImportBridge.hasReport
                     && !obsImportBridge.busy
                     && obsImportBridge.importState !== "imported"
            onClicked: obsImportBridge.confirmImport()
        }
    ]

    Column {
        anchors.fill: parent
        spacing: 0

        Rectangle {
            width: parent.width
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ------------------------------------------------------- detection
        Item {
            id: detectStrip
            width: parent.width
            height: 56

            Rectangle {
                width: 8
                height: 8
                radius: 4
                x: Theme.space6
                y: Theme.space4 + Theme.space1
                color: obsImportBridge.available
                       ? (obsImportBridge.installFound ? Theme.ok : Theme.warn)
                       : Theme.warn
            }

            Column {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6 + 8 + Theme.space3
                anchors.right: scanButton.left
                anchors.rightMargin: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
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
                    color: obsImportBridge.available ? Theme.text : Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    elide: Text.ElideRight
                }

                Text {
                    width: parent.width
                    text: qsTr("No file is written to the OBS folders. The imported "
                               + "collection is kept in memory until you confirm.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }

            FerrousButton {
                id: scanButton
                text: obsImportBridge.busy ? "Scanning..." : "Scan folder..."
                compact: true
                anchors.right: browseButton.left
                anchors.rightMargin: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                enabled: obsImportBridge.available && !obsImportBridge.busy
                onClicked: portableDialog.open()
            }

            FerrousButton {
                id: browseButton
                text: "Browse file..."
                compact: true
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                enabled: obsImportBridge.available && !obsImportBridge.busy
                onClicked: collectionDialog.open()
            }
        }

        Rectangle {
            width: parent.width
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ----------------------------------------------------------- body
        Row {
            width: parent.width
            height: Math.max(0, parent.height - detectStrip.height - Theme.dividerWidth * 2)

            // ---- left: collections + profiles
            Column {
                width: 280
                height: parent.height
                spacing: 0

                Item {
                    width: parent.width
                    height: 30

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space6
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("OBS COLLECTIONS (%1)").arg(
                                  obsImportBridge.collections.length)
                    }
                }

                ListView {
                    id: collectionList
                    width: parent.width - 12
                    height: Math.max(0, parent.height - 30 - 30 - 62 - 100)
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
                            anchors.leftMargin: Theme.space3
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space3
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space1

                            Text {
                                width: parent.width
                                text: modelData.name
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontBody
                                font.weight: ListView.isCurrentItem ? Font.DemiBold
                                                                    : Font.Normal
                                elide: Text.ElideRight
                            }

                            Text {
                                width: parent.width
                                text: modelData.path
                                color: ListView.isCurrentItem || collectionHover.hovered
                                       ? Theme.muted : Theme.faint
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
                    height: 30

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space6
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("PROFILE (SEPARATE CHOICE)")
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
                        border.width: ListView.isCurrentItem && profileList.activeFocus ? 2 : 0
                        border.color: Theme.text

                        Text {
                            anchors.left: parent.left
                            anchors.leftMargin: Theme.space3
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space2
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
                    height: 100

                    Column {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space3
                        anchors.verticalCenter: parent.verticalCenter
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
                            lineHeight: 13
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                            maximumLineCount: 4
                            elide: Text.ElideRight
                        }
                    }
                }
            }

            Rectangle {
                width: Theme.dividerWidth
                height: parent.height
                color: Theme.lineSoft
            }

            // ---- right: report
            Column {
                width: parent.width - 280 - Theme.dividerWidth
                height: parent.height
                spacing: 0

                // counts / summary
                Item {
                    width: parent.width
                    height: 68

                    Rectangle {
                        x: 12
                        y: Theme.space3
                        width: parent.width - 24
                        height: 52
                        radius: Theme.radiusSm
                        color: Theme.panelFill
                        border.width: Theme.borderWidth
                        border.color: obsImportBridge.reportError !== ""
                                      ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b,
                                                0.42)
                                      : Theme.border

                        Column {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: Theme.space3
                            anchors.rightMargin: Theme.space3
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space1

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
                                spacing: Theme.space2

                                Chip {
                                    label: obsDialog.count("scenes") + " scenes"
                                    ink: Theme.muted
                                }
                                Chip {
                                    label: obsDialog.count("items") + " items"
                                    ink: Theme.muted
                                }
                                Chip {
                                    label: obsDialog.count("mapped") + " mapped"
                                    ink: Theme.ok
                                }
                                Chip {
                                    label: obsDialog.count("unsupported") + " unsupported"
                                    ink: obsDialog.count("unsupported") > 0 ? Theme.warn
                                                                            : Theme.muted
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
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // sources table
                Item {
                    width: parent.width
                    height: 26

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("PER-SOURCE MAPPING")
                    }

                    SectionLabel {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: obsImportBridge.hasReport
                              ? obsImportBridge.sources.length + " ROW(S)" : ""
                    }
                }

                ListView {
                    id: sourceList
                    width: parent.width - Theme.space5 * 2
                    height: Math.max(0, parent.height - 68 - Theme.dividerWidth - 26
                                     - Theme.dividerWidth - 26 - 96)
                    x: Theme.space5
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
                            anchors.leftMargin: Theme.space2
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space2
                            anchors.top: parent.top
                            anchors.topMargin: 6
                            spacing: Theme.space3

                            Text {
                                width: 150
                                text: modelData.scene + " / " + modelData.item
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            Text {
                                width: 132
                                text: modelData.obsKind
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                width: 150
                                text: obsDialog.sourceResultText(modelData)
                                color: obsDialog.sourceResultInk(modelData)
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                width: parent.width - 456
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
                            anchors.leftMargin: Theme.space2
                            anchors.right: parent.right
                            anchors.rightMargin: Theme.space2
                            anchors.top: parent.top
                            anchors.topMargin: 28
                            height: Theme.dividerWidth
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
                        font.pixelSize: Theme.fontTable
                    }
                }

                // skipped / warnings
                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                Item {
                    width: parent.width
                    height: 26

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("SKIPPED (%1)  -  WARNINGS (%2)")
                              .arg(obsImportBridge.skipped.length)
                              .arg(obsImportBridge.warnings.length)
                    }

                    FerrousButton {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space5
                        anchors.verticalCenter: parent.verticalCenter
                        text: obsDialog.showSkipped ? "Hide skipped" : "Show skipped"
                        compact: true
                        onClicked: obsDialog.showSkipped = !obsDialog.showSkipped
                    }
                }

                ScrollView {
                    // Page Up/Down and Home/End belong to the scroll area, not to a
                    // focused child: the pane is its own Tab stop and moves its own flickable
                    // (measured: with the flickable focused, Page Down left contentY at 0).
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Pane
                    Accessible.name: qsTr("Import summary")
                    Keys.onPressed: function (event) {
                        if (!contentItem)
                            return
                        const page = Math.max(40, height * 0.9)
                        const maxY = Math.max(0, contentItem.contentHeight - contentItem.height)
                        if (event.key === Qt.Key_PageDown) {
                            contentItem.contentY = Math.min(maxY, contentItem.contentY + page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_PageUp) {
                            contentItem.contentY = Math.max(0, contentItem.contentY - page)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Home) {
                            contentItem.contentY = 0
                            event.accepted = true
                        } else if (event.key === Qt.Key_End) {
                            contentItem.contentY = maxY
                            event.accepted = true
                        }
                    }
                    width: parent.width
                    height: 96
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
                                width: parent.width - 24
                                x: Theme.space5
                                text: "· " + modelData.kind + ": "
                                      + (modelData.item !== "" ? modelData.item + " - " : "")
                                      + (modelData.reason !== ""
                                         ? modelData.reason : modelData.message)
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: 13
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }

                        Repeater {
                            model: obsImportBridge.warnings

                            delegate: Text {
                                width: parent.width - 24
                                x: Theme.space5
                                text: "! " + modelData
                                color: Theme.warn
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: 13
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }

                        Text {
                            x: Theme.space5
                            width: parent.width - 24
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
