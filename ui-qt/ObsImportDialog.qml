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
// native child HWND. Layout follows docs/mockups/ui-recovery.html §2 (900 px
// frame, 56/56 header/footer, 24/26 px tree rows, 44 px mapping rows) with the
// part the bridge really has: detection, the collection/profile lists, the
// report's own counts, the per-item mapping grouped by scene (unsupported rows
// keep the importer's sentence and say whether they are bridged or dropped),
// the skipped/warning list, and the same dialog in its report state after the
// import.
//
// Selection: the scene tree is selectable for review and the selected item's
// own detail is shown under it. Per-scene / per-item *import* selection is NOT
// in ObsImportBridge — it imports the whole previewed collection — so the keys
// in the tree report what imports instead of pretending to be controls, and the
// dialog says so in words.
//
// Integer font.pixelSize only (Qt 6.8.3 qml.exe).
FerrousDialog {
    id: obsDialog

    property int selectedProfile: obsImportBridge.profiles.length > 0 ? 0 : -1
    property bool showSkipped: false
    // The tree row the person is reading, not a selection that changes the import.
    property var selectedRow: null
    // The same dialog after the one call that changes the live collection.
    readonly property bool reportMode: obsImportBridge.importState === "imported"
                                       && obsImportBridge.hasReport
    readonly property int mappedCount: obsDialog.count("mapped")
    readonly property int bridgedCount: {
        let n = 0
        for (let i = 0; i < obsImportBridge.sources.length; ++i) {
            if (obsImportBridge.sources[i].bridged === true)
                n += 1
        }
        return n
    }
    readonly property int droppedCount: {
        let n = 0
        for (let i = 0; i < obsImportBridge.sources.length; ++i) {
            const row = obsImportBridge.sources[i]
            if (row.mapped !== true && row.bridged !== true)
                n += 1
        }
        return n
    }

    implicitWidth: 900
    implicitHeight: 640
    headerHeight: 56
    footerHeight: 56
    title: qsTr("Import from OBS")
    subtitle: obsDialog.reportMode
              ? qsTr("%1 · imported. The live collection was replaced.").arg(
                    obsImportBridge.reportName)
              : qsTr("Preview a scene collection and review what will not map. "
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

    // The scene tree: the report's own rows grouped by their scene. Nothing is
    // invented — a scene exists here because the importer reported a row for it.
    function buildTree() {
        const rows = obsImportBridge.sources
        const scenes = []
        for (let i = 0; i < rows.length; ++i) {
            const row = rows[i]
            const name = String(row.scene)
            let node = null
            for (let s = 0; s < scenes.length; ++s) {
                if (scenes[s].name === name) {
                    node = scenes[s]
                    break
                }
            }
            if (node === null) {
                node = { name: name, rows: [] }
                scenes.push(node)
            }
            node.rows.push(row)
        }
        const out = []
        for (let s = 0; s < scenes.length; ++s) {
            const node = scenes[s]
            let imports = 0
            let bridged = 0
            let dropped = 0
            for (let r = 0; r < node.rows.length; ++r) {
                const row = node.rows[r]
                if (row.mapped === true || row.bridged === true)
                    imports += 1
                if (row.bridged === true)
                    bridged += 1
                if (row.mapped !== true && row.bridged !== true)
                    dropped += 1
            }
            out.push({ section: true, label: node.name, rows: node.rows.length,
                       imports: imports, bridged: bridged, dropped: dropped })
            for (let r = 0; r < node.rows.length; ++r)
                out.push({ section: false, row: node.rows[r] })
        }
        return out
    }

    // One word per item: what the importer did, not what the dialog hopes.
    function resultWord(row) {
        if (row === null || row === undefined)
            return ""
        if (row.mapped === true)
            return qsTr("imported")
        if (row.bridged === true)
            return qsTr("bridged")
        return qsTr("dropped")
    }

    function resultInk(row) {
        if (row === null || row === undefined)
            return Theme.faint
        if (row.mapped === true)
            return Theme.ok
        if (row.bridged === true)
            return Theme.warn
        return Theme.rec
    }

    function rowNote(row) {
        if (row === null || row === undefined)
            return ""
        if (row.reason !== undefined && String(row.reason) !== "")
            return String(row.reason)
        if (row.notes !== undefined && row.notes !== null && row.notes.length > 0)
            return row.notes.join(" · ")
        return ""
    }

    function rowTitle(row) {
        if (row === null || row === undefined)
            return ""
        return row.item !== undefined && String(row.item) !== ""
               ? String(row.item) : String(row.scene)
    }

    function rowKind(row) {
        if (row === null || row === undefined)
            return ""
        const ferrous = row.ferrousKind !== undefined ? String(row.ferrousKind) : ""
        return String(row.obsKind) + (ferrous !== "" ? " → " + ferrous : "")
    }

    function keyState(imports, total) {
        if (imports <= 0)
            return "off"
        return imports >= total ? "on" : "mixed"
    }

    function imports(row) {
        return row !== null && row !== undefined
               && (row.mapped === true || row.bridged === true)
    }

    function stepState(index) {
        if (index === 0)
            return obsImportBridge.installFound || obsImportBridge.collections.length > 0
                   ? "done" : (obsImportBridge.busy ? "current" : "next")
        if (index === 1)
            return obsImportBridge.hasReport ? "done"
                 : (obsImportBridge.busy ? "current" : "next")
        return obsDialog.reportMode ? "done"
             : (obsImportBridge.hasReport ? "current" : "next")
    }

    // The three facts that change the decision, then the report's own chips.
    function headline() {
        if (!obsImportBridge.hasReport)
            return obsImportBridge.busy ? qsTr("Reading the collection…")
                                        : qsTr("Pick a collection on the left (or browse a "
                                               + "file) to review its mapping.")
        return obsImportBridge.reportName + "  ·  "
               + obsDialog.count("scenes") + qsTr(" scenes · ")
               + obsDialog.count("items") + qsTr(" sources · ")
               + obsImportBridge.unsupportedCount + qsTr(" unsupported")
    }

    // What the tree keys mean. Stated, not implied: the bridge has no selection
    // list, so the keys report state and the whole collection is what imports.
    function selectionNote() {
        if (!obsImportBridge.hasReport)
            return qsTr("Checked = the importer keeps the item; an empty key = listed here "
                        + "but not imported.")
        return qsTr("Checked = imports (%1 of %2). Per-scene selection needs a selection "
                    + "list in ObsImportBridge, which this build does not expose; Import "
                    + "writes the whole previewed collection.")
               .arg(obsDialog.importCount())
               .arg(obsImportBridge.sources.length)
    }

    function importCount() {
        let n = 0
        for (let i = 0; i < obsImportBridge.sources.length; ++i) {
            if (obsDialog.imports(obsImportBridge.sources[i]))
                n += 1
        }
        return n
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
            if (!treeList.activeFocus
                    && treeList.currentIndex !== obsImportBridge.collectionIndex)
                treeList.currentIndex = obsImportBridge.collectionIndex
        }

        // A new preview is a different set of rows; the old selection cannot
        // point at them.
        function onReportChanged() {
            obsDialog.selectedRow = null
            treeList.currentIndex = -1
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
                : !obsImportBridge.available
                  ? qsTr("OBS import bridge unavailable — %1").arg(obsImportBridge.detail)
                  : obsImportBridge.hasReport
                    ? qsTr("Preview is mandatory: the live collection is untouched until "
                           + "Import collection is pressed.")
                    : qsTr("Nothing is written to the OBS folders.")
    footerTextWarn: obsImportBridge.importState === "failed"
                    || !obsImportBridge.available
                    || obsImportBridge.reportError !== ""

    footerLead: [
        Rectangle {
            visible: obsImportBridge.hasReport
            implicitWidth: destinationText.implicitWidth + Theme.space3
            implicitHeight: 20
            width: implicitWidth
            height: implicitHeight
            radius: Theme.pill(height)
            color: Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.10)
            border.width: Theme.borderWidth
            border.color: Qt.rgba(Theme.accent2.r, Theme.accent2.g, Theme.accent2.b, 0.40)

            Text {
                id: destinationText
                anchors.centerIn: parent
                // The report's own counts, never recalculated here.
                text: "→ " + obsDialog.count("scenes") + qsTr(" scenes · ")
                      + obsDialog.count("items") + qsTr(" sources")
                color: Theme.accent2
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                font.weight: Font.DemiBold
            }

            Accessible.role: Accessible.StaticText
            Accessible.name: qsTr("What will be imported: %1 scenes, %2 sources")
                            .arg(obsDialog.count("scenes")).arg(obsDialog.count("items"))
        }
    ]

    footerActions: [
        FerrousButton {
            text: qsTr("Clear preview")
            compact: true
            enabled: obsImportBridge.hasReport && !obsImportBridge.busy
            Accessible.name: qsTr("Clear the import preview")
            Accessible.description: !obsImportBridge.hasReport
                                    ? qsTr("Nothing to clear: no collection has been scanned.")
                                    : obsImportBridge.busy
                                      ? qsTr("Unavailable while the importer is working.")
                                      : qsTr("Drops the previewed document; the live collection is untouched.")
            onClicked: obsImportBridge.clearPreview()

            FerrousToolTip {
                text: qsTr("Drops the previewed document; the live collection is untouched")
                shown: parent.hovered
            }
        },
        FerrousButton {
            text: obsDialog.reportMode ? qsTr("Imported") : qsTr("Import collection")
            accent: !obsDialog.reportMode
            implicitHeight: Theme.controlMd
            enabled: obsImportBridge.available
                     && obsImportBridge.hasReport
                     && !obsImportBridge.busy
                     && !obsDialog.reportMode
            Accessible.name: obsDialog.reportMode ? qsTr("Collection imported")
                                                  : qsTr("Import the previewed collection")
            Accessible.description: !obsImportBridge.available
                                    ? qsTr("Unavailable: the OBS import service is not connected.")
                                    : obsDialog.reportMode
                                      ? qsTr("The collection has already been imported.")
                                      : !obsImportBridge.hasReport
                                        ? qsTr("Unavailable: scan an OBS collection first.")
                                        : obsImportBridge.busy
                                          ? qsTr("Unavailable while the import is running.")
                                          : qsTr("Replaces the live scene collection with the previewed one.")
            onClicked: obsImportBridge.confirmImport()

            FerrousToolTip {
                text: !obsImportBridge.available
                              ? qsTr("OBS import bridge unavailable")
                              : obsDialog.reportMode
                                ? qsTr("This preview was already imported")
                                : obsImportBridge.hasReport
                                  ? qsTr("Writes the previewed collection over the live one")
                                  : qsTr("Review a collection first")
                shown: parent.hovered
            }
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
            height: 48

            Rectangle {
                width: 8
                height: 8
                radius: 4
                x: Theme.space6
                y: parent.height / 2 - 4
                color: !obsImportBridge.available ? Theme.warn
                       : obsImportBridge.installFound ? Theme.ok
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
                          ? qsTr("OBS import bridge unavailable")
                          : obsImportBridge.hasReport
                            ? (obsDialog.reportMode
                               ? qsTr("Imported: %1").arg(obsImportBridge.reportName)
                               : qsTr("Previewing %1").arg(obsImportBridge.previewPath))
                            : obsImportBridge.detectText !== ""
                              ? obsImportBridge.detectText
                              : qsTr("Choose an OBS collection or browse a scene "
                                     + "collection file.")
                    color: obsImportBridge.available ? Theme.text : Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontTable
                    elide: Text.ElideRight
                }

                Text {
                    width: parent.width
                    text: !obsImportBridge.available
                          ? obsImportBridge.detail.split("\n")[0]
                          : qsTr("No file is written to the OBS folders. The previewed "
                                 + "collection is kept in memory until you confirm.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }

            FerrousButton {
                id: scanButton
                text: obsImportBridge.busy ? qsTr("Scanning…") : qsTr("Scan folder…")
                compact: true
                anchors.right: browseButton.left
                anchors.rightMargin: Theme.space3
                anchors.verticalCenter: parent.verticalCenter
                enabled: obsImportBridge.available && !obsImportBridge.busy
                Accessible.name: qsTr("Scan an OBS data folder")
                Accessible.description: !obsImportBridge.available
                                        ? qsTr("Unavailable: the OBS import service is not connected.")
                                        : obsImportBridge.busy
                                          ? qsTr("Unavailable: the importer is already working.")
                                          : qsTr("Lists the scene collections in an OBS data folder.")
                onClicked: portableDialog.open()

                FerrousToolTip {
                    text: parent.enabled ? qsTr("Lists the scene collections in an OBS data folder")
                                          : qsTr("OBS import bridge unavailable")
                    shown: parent.hovered
                }
            }

            FerrousButton {
                id: browseButton
                text: qsTr("Browse file…")
                compact: true
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                enabled: obsImportBridge.available && !obsImportBridge.busy
                Accessible.name: qsTr("Browse for one OBS collection file")
                Accessible.description: !obsImportBridge.available
                                        ? qsTr("Unavailable: the OBS import service is not connected.")
                                        : obsImportBridge.busy
                                          ? qsTr("Unavailable: the importer is already working.")
                                          : qsTr("Previews one OBS scene collection file.")
                onClicked: collectionDialog.open()

                FerrousToolTip {
                    text: parent.enabled ? qsTr("Previews one OBS scene collection file")
                                          : qsTr("OBS import bridge unavailable")
                    shown: parent.hovered
                }
            }
        }

        Rectangle {
            width: parent.width
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ----------------------------------------------------- progress line
        // Three steps from real state; no spinner (a busy animation repaints
        // every frame for a modal nobody can act on — GPU budget).
        Item {
            id: stepsStrip
            width: parent.width
            height: 28

            Row {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space2

                Repeater {
                    model: [ qsTr("Detect"), qsTr("Preview"), qsTr("Import") ]

                    delegate: Row {
                        spacing: Theme.space2

                        Rectangle {
                            width: 6
                            height: 6
                            radius: 3
                            y: (parent.height - height) / 2
                            color: obsDialog.stepState(index) === "done" ? Theme.ok
                                   : obsDialog.stepState(index) === "current" ? Theme.accent
                                   : Theme.border
                        }

                        Text {
                            text: modelData
                            color: obsDialog.stepState(index) === "next" ? Theme.faint
                                                                         : Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            font.weight: obsDialog.stepState(index) === "current"
                                         ? Font.DemiBold : Font.Normal
                        }

                        Text {
                            visible: index < 2
                            text: "·"
                            color: Theme.line
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }
                }
            }

            Text {
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                width: Math.min(parent.width - 280, implicitWidth)
                text: obsImportBridge.busy
                      ? qsTr("Reading the file on a worker thread…")
                      : obsImportBridge.reportError !== ""
                        ? obsImportBridge.reportError
                        : obsImportBridge.importState === "failed"
                          ? obsImportBridge.importText
                          : obsImportBridge.hasReport
                            ? (obsDialog.reportMode
                               ? qsTr("Report: %1").arg(obsImportBridge.reportSummary)
                               : qsTr("%1 mapped · %2 bridged · %3 dropped")
                                 .arg(obsDialog.mappedCount)
                                 .arg(obsDialog.bridgedCount)
                                 .arg(obsDialog.droppedCount))
                            : ""
                color: obsImportBridge.reportError !== ""
                       || obsImportBridge.importState === "failed"
                       ? Theme.warn : Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                horizontalAlignment: Text.AlignRight
                elide: Text.ElideRight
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
            height: Math.max(0, parent.height - detectStrip.height - stepsStrip.height
                             - Theme.dividerWidth * 3)

            // ---- left: the scene tree and the separate profile choice
            Column {
                width: 300
                height: parent.height
                spacing: 0

                Item {
                    width: parent.width
                    height: 24

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space6
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("SCENES AND SOURCES (%1)")
                              .arg(obsImportBridge.sources.length)
                    }

                    SectionLabel {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space4
                        anchors.verticalCenter: parent.verticalCenter
                        text: obsImportBridge.hasReport
                              ? obsDialog.bridgedCount + qsTr(" BRIDGED")
                                + (obsDialog.droppedCount > 0
                                   ? " · " + obsDialog.droppedCount + qsTr(" DROPPED") : "")
                              : ""
                    }
                }

                ListView {
                    id: treeList
                    width: parent.width - 12
                    height: Math.max(56, parent.height - 24 - 24 - 112
                                     - (obsDialog.selectedRow !== null ? 62 : 0))
                    x: 6
                    clip: true
                    model: obsDialog.buildTree()
                    currentIndex: -1
                    boundsBehavior: Flickable.StopAtBounds

                    activeFocusOnTab: true
                    keyNavigationEnabled: true
                    Accessible.role: Accessible.List
                    Accessible.name: qsTr("OBS scenes and sources, %1 rows")
                                    .arg(obsImportBridge.sources.length)
                    Keys.onPressed: function (event) {
                        if (event.key === Qt.Key_Down) {
                            obsDialog.stepTree(1)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Up) {
                            obsDialog.stepTree(-1)
                            event.accepted = true
                        } else if (event.key === Qt.Key_Home) {
                            treeList.currentIndex = 0
                            event.accepted = true
                        } else if (event.key === Qt.Key_End) {
                            treeList.currentIndex = treeList.count - 1
                            event.accepted = true
                        }
                    }

                    delegate: Item {
                        id: treeRow
                        width: treeList.width
                        height: modelData.section === true ? 24 : 26
                        Accessible.role: modelData.section === true ? Accessible.StaticText
                                                                    : Accessible.ListItem
                        Accessible.name: modelData.section === true
                                         ? qsTr("Scene %1, %2 sources").arg(
                                               String(modelData.label)).arg(modelData.rows)
                                         : qsTr("%1, %2")
                                           .arg(obsDialog.rowTitle(modelData.row))
                                           .arg(obsDialog.resultWord(modelData.row))
                        Accessible.selected: modelData.section !== true
                                             && ListView.isCurrentItem

                        Rectangle {
                            anchors.fill: parent
                            anchors.leftMargin: 2
                            anchors.rightMargin: 2
                            radius: Theme.radius3
                            color: ListView.isCurrentItem && modelData.section !== true
                                   ? Theme.accentSoft
                                   : (treeHover.hovered && modelData.section !== true
                                      ? Theme.hover : "transparent")
                        }

                        HoverHandler { id: treeHover }

                        // Scene row: tri-state key over its rows.
                        Row {
                            visible: modelData.section === true
                            anchors.fill: parent
                            anchors.leftMargin: Theme.space2
                            anchors.rightMargin: Theme.space2
                            spacing: Theme.space2

                            ImportKey {
                                y: (parent.height - height) / 2
                                state: obsDialog.keyState(modelData.imports, modelData.rows)
                            }

                            Text {
                                y: (parent.height - height) / 2
                                width: parent.width - 60
                                text: String(modelData.label)
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                            }

                            Text {
                                y: (parent.height - height) / 2
                                text: modelData.imports + "/" + modelData.rows
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        // Item row: key + name + result word.
                        Row {
                            visible: modelData.section !== true
                            anchors.fill: parent
                            anchors.leftMargin: Theme.space4
                            anchors.rightMargin: Theme.space2
                            spacing: Theme.space2

                            ImportKey {
                                y: (parent.height - height) / 2
                                state: obsDialog.imports(modelData.row) ? "on" : "off"
                            }

                            Text {
                                y: (parent.height - height) / 2
                                width: parent.width - 92
                                text: obsDialog.rowTitle(modelData.row)
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                            }

                            Text {
                                y: (parent.height - height) / 2
                                text: obsDialog.resultWord(modelData.row)
                                color: obsDialog.resultInk(modelData.row)
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }
                        }

                        TapHandler {
                            enabled: modelData.section !== true
                            onTapped: {
                                treeList.currentIndex = index
                                treeList.forceActiveFocus()
                                obsDialog.selectedRow = modelData.row
                            }
                        }
                    }

                    Text {
                        anchors.centerIn: parent
                        width: parent.width - 24
                        visible: treeList.count === 0
                        text: !obsImportBridge.available
                              ? qsTr("Nothing to list: the import bridge is not loaded.")
                              : obsImportBridge.reportError !== ""
                                ? qsTr("The preview failed — see the message above.")
                                : obsImportBridge.busy ? qsTr("Reading the collection…")
                                                       : qsTr("No preview yet.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }
                }

                // The selected item's own detail: identity, kind, and the
                // importer's sentence — the tree is too narrow to carry it.
                Item {
                    width: parent.width
                    height: obsDialog.selectedRow !== null ? 62 : 0
                    visible: obsDialog.selectedRow !== null

                    Rectangle {
                        anchors.fill: parent
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        color: Theme.panelFill
                        radius: Theme.radiusSm
                        border.width: Theme.borderWidth
                        border.color: Theme.border

                        Column {
                            anchors.fill: parent
                            anchors.margins: Theme.space2
                            spacing: 1
                            Text {
                                width: parent.width
                                text: obsDialog.selectedRow !== null
                                      ? String(obsDialog.selectedRow.scene) + " / "
                                        + obsDialog.rowTitle(obsDialog.selectedRow)
                                      : ""
                                color: Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                            }

                            Text {
                                width: parent.width
                                text: obsDialog.selectedRow !== null
                                      ? obsDialog.rowKind(obsDialog.selectedRow) + " · "
                                        + obsDialog.resultWord(obsDialog.selectedRow)
                                      : ""
                                color: obsDialog.resultInk(obsDialog.selectedRow)
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }

                            Text {
                                width: parent.width
                                height: 24
                                text: obsDialog.selectedRow !== null
                                      ? (obsDialog.rowNote(obsDialog.selectedRow) !== ""
                                         ? obsDialog.rowNote(obsDialog.selectedRow)
                                         : qsTr("no notes for this item"))
                                      : ""
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: 1.3
                                lineHeightMode: Text.ProportionalHeight
                                wrapMode: Text.WordWrap
                                maximumLineCount: 2
                                elide: Text.ElideRight
                                FerrousToolTip {
                                    text: parent.text
                                    shown: detailHover.hovered
                                }

                                HoverHandler { id: detailHover }
                            }
                        }
                    }
                }

                // What the keys mean, and the one thing that imports.
                Text {
                    width: parent.width - 12
                    x: 6
                    height: 24
                    text: obsDialog.selectionNote()
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    lineHeight: 1.3
                    lineHeightMode: Text.ProportionalHeight
                    wrapMode: Text.WordWrap
                    maximumLineCount: 2
                    elide: Text.ElideRight
                    FerrousToolTip {
                        text: parent.text
                        shown: noteHover.hovered
                    }

                    HoverHandler { id: noteHover }
                }

                // ---- profile (a separate choice, never part of the import)
                Item {
                    width: parent.width
                    height: 112

                    Rectangle {
                        anchors.top: parent.top
                        width: parent.width
                        height: Theme.dividerWidth
                        color: Theme.lineSoft
                    }

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space3
                        anchors.top: parent.top
                        anchors.topMargin: Theme.space2
                        text: qsTr("PROFILE (SEPARATE CHOICE)")
                    }

                    FerrousButton {
                        id: applyProfileButton
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space3
                        anchors.top: parent.top
                        anchors.topMargin: Theme.space1
                        text: obsImportBridge.profileState === "applying"
                              ? qsTr("Reading…") : qsTr("Apply profile")
                        compact: true
                        enabled: obsImportBridge.available
                                 && obsImportBridge.profileState !== "applying"
                                 && obsDialog.selectedProfile >= 0
                                 && engineBridge.ready
                        Accessible.name: qsTr("Apply the OBS profile to Settings")
                        Accessible.description: !obsImportBridge.available
                                                ? qsTr("Unavailable: the OBS import service is not connected.")
                                                : obsImportBridge.profileState === "applying"
                                                  ? qsTr("Already reading the profile.")
                                                  : obsDialog.selectedProfile < 0
                                                    ? qsTr("Unavailable: pick an OBS profile first.")
                                                    : !engineBridge.ready
                                                      ? qsTr("Unavailable: the engine is not ready.")
                                                      : qsTr("Merges canvas, frame rate, bitrate and service "
                                                             + "onto the current Settings and applies them.")
                        onClicked: obsImportBridge.applyProfile(obsDialog.selectedProfile)

                        FerrousToolTip {
                            text: !obsImportBridge.available
                                          ? qsTr("OBS import bridge unavailable")
                                          : obsImportBridge.profiles.length === 0
                                            ? qsTr("No OBS profile found")
                                            : qsTr("Merges canvas, frame rate, bitrate and service "
                                                   + "onto Settings. Your stream key is not read "
                                                   + "from OBS.")
                            shown: parent.hovered
                        }
                    }

                    ListView {
                        id: profileList
                        x: 6
                        y: 30
                        width: parent.width - 12
                        height: 44
                        clip: true
                        model: obsImportBridge.profiles
                        currentIndex: obsImportBridge.profiles.length > 0
                                      ? Math.max(0, obsDialog.selectedProfile) : -1
                        boundsBehavior: Flickable.StopAtBounds

                        // Keyboard path: Tab reaches the list, arrows choose, Enter
                        // re-applies the same choice the mouse makes.
                        activeFocusOnTab: true
                        keyNavigationEnabled: true
                        Accessible.role: Accessible.List
                        Accessible.name: qsTr("OBS profile, %1 found")
                                        .arg(obsImportBridge.profiles.length)
                        onCurrentIndexChanged: {
                            if (currentIndex >= 0
                                    && currentIndex < obsImportBridge.profiles.length)
                                obsDialog.selectedProfile = currentIndex
                        }
                        Keys.onReturnPressed: obsDialog.selectedProfile = currentIndex
                        Keys.onEnterPressed: obsDialog.selectedProfile = currentIndex

                        delegate: Item {
                            width: profileList.width
                            height: 22
                            Accessible.role: Accessible.ListItem
                            Accessible.name: String(modelData.name)
                            Accessible.selected: ListView.isCurrentItem

                            Rectangle {
                                anchors.fill: parent
                                radius: Theme.radius3
                                color: ListView.isCurrentItem ? Theme.accentSoft : "transparent"
                            }

                            Text {
                                anchors.left: parent.left
                                anchors.leftMargin: Theme.space2
                                anchors.right: parent.right
                                anchors.rightMargin: Theme.space2
                                anchors.verticalCenter: parent.verticalCenter
                                text: modelData.name
                                color: ListView.isCurrentItem ? Theme.text : Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideMiddle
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
                            anchors.fill: parent
                            visible: profileList.count === 0
                            text: qsTr("No OBS profile found")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            verticalAlignment: Text.AlignVCenter
                            elide: Text.ElideRight
                        }
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space3
                        anchors.bottomMargin: Theme.space2
                        height: Math.max(30, Theme.scaled(30))
                        text: obsImportBridge.profileText !== ""
                              ? obsImportBridge.profileText
                              : qsTr("Optional and separate from the collection. Only canvas, "
                                     + "frame rate, bitrate and service merge.")
                        color: obsImportBridge.profileState === "failed" ? Theme.warn
                                                                         : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        lineHeight: 13
                        lineHeightMode: Text.FixedHeight
                        wrapMode: Text.WordWrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                        FerrousToolTip {
                            text: parent.text
                            shown: profileNoteHover.hovered
                        }

                        HoverHandler { id: profileNoteHover }
                    }
                }
            }

            Rectangle {
                width: Theme.dividerWidth
                height: parent.height
                color: Theme.lineSoft
            }

            // ---- right: summary, mapping table, skipped/warnings
            Column {
                width: parent.width - 300 - Theme.dividerWidth
                height: parent.height
                spacing: 0

                // summary: the three numbers that change the decision
                Item {
                    width: parent.width
                    height: 92

                    Rectangle {
                        x: Theme.space4
                        y: Theme.space2
                        width: parent.width - Theme.space4 * 2
                        height: 84
                        radius: Theme.radiusSm
                        color: Theme.panelFill
                        border.width: Theme.borderWidth
                        border.color: obsImportBridge.reportError !== ""
                                      || !obsImportBridge.available
                                      ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.42)
                                      : Theme.border

                        Column {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: Theme.space3
                            anchors.rightMargin: Theme.space3
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: Theme.space2

                            Text {
                                width: parent.width
                                text: !obsImportBridge.available
                                      ? qsTr("OBS import bridge unavailable — %1")
                                        .arg(obsImportBridge.detail)
                                      : obsDialog.headline()
                                color: !obsImportBridge.available ? Theme.warn : Theme.text
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                elide: Text.ElideRight
                                maximumLineCount: 1
                            }

                            Flow {
                                width: parent.width
                                spacing: Theme.space2

                                Chip {
                                    visible: obsImportBridge.hasReport
                                    label: obsDialog.count("scenes") + qsTr(" scenes")
                                    ink: Theme.muted
                                }
                                Chip {
                                    visible: obsImportBridge.hasReport
                                    label: obsDialog.count("items") + qsTr(" items")
                                    ink: Theme.muted
                                }
                                Chip {
                                    visible: obsImportBridge.hasReport
                                    label: obsDialog.mappedCount + qsTr(" mapped")
                                    ink: Theme.ok
                                }
                                Chip {
                                    visible: obsImportBridge.hasReport
                                    label: obsDialog.bridgedCount + qsTr(" bridged")
                                    ink: obsDialog.bridgedCount > 0 ? Theme.warn : Theme.muted
                                }
                                Chip {
                                    visible: obsImportBridge.hasReport && obsDialog.droppedCount > 0
                                    label: obsDialog.droppedCount + qsTr(" dropped")
                                    ink: Theme.rec
                                }
                                Chip {
                                    visible: obsImportBridge.hasReport
                                    label: obsImportBridge.skipped.length + qsTr(" skipped")
                                    ink: Theme.muted
                                }
                                Chip {
                                    visible: obsImportBridge.hasReport
                                    label: obsImportBridge.warnings.length + qsTr(" warnings")
                                    ink: obsImportBridge.warnings.length > 0 ? Theme.warn
                                                                             : Theme.muted
                                }
                            }

                            // The mockup's Rename / Merge / Skip rows are not drawn because the
                            // importer has no conflict model to answer them: say so, once.
                            Text {
                                width: parent.width
                                visible: obsImportBridge.hasReport
                                text: qsTr("No conflict model: items arrive under the names above. "
                                           + "Rename / Merge / Skip need a selection list in the "
                                           + "bridge.")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                                FerrousToolTip {
                                    text: parent.text
                                    shown: conflictHover.hovered
                                }

                                HoverHandler { id: conflictHover }
                            }
                        }
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // The mapping table: one row per item the report named.
                Item {
                    width: parent.width
                    height: 24

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space4
                        anchors.verticalCenter: parent.verticalCenter
                        text: obsDialog.reportMode
                              ? qsTr("PER-ITEM RESULT (%1)").arg(obsImportBridge.sources.length)
                              : qsTr("PER-ITEM MAPPING (%1)").arg(obsImportBridge.sources.length)
                    }

                    SectionLabel {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space4
                        anchors.verticalCenter: parent.verticalCenter
                        text: obsImportBridge.hasReport
                              ? qsTr("OBS KIND → FERROUS KIND · RESULT") : ""
                    }
                }

                ListView {
                    id: mappingList
                    width: parent.width - Theme.space4 * 2
                    height: Math.max(56, parent.height - 92 - 24 - 24 - 88
                                     - Theme.dividerWidth * 2)
                    x: Theme.space4
                    clip: true
                    model: obsImportBridge.sources
                    boundsBehavior: Flickable.StopAtBounds

                    activeFocusOnTab: true
                    Accessible.role: Accessible.List
                    Accessible.name: qsTr("OBS import mapping, %1 items")
                                    .arg(obsImportBridge.sources.length)

                    delegate: Item {
                        width: mappingList.width
                        height: 44

                        Rectangle {
                            anchors.fill: parent
                            radius: Theme.radius3
                            color: index % 2 === 0 ? Theme.panelFill : "transparent"
                        }

                        Accessible.role: Accessible.ListItem
                        Accessible.name: qsTr("%1, %2, %3")
                                         .arg(String(modelData.item))
                                         .arg(obsDialog.resultWord(modelData))
                                         .arg(String(modelData.scene))

                        Column {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.leftMargin: Theme.space2
                            anchors.rightMargin: Theme.space2
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 1

                            Row {
                                width: parent.width
                                spacing: Theme.space2

                                Text {
                                    width: parent.width - resultChip.width - Theme.space2
                                    text: String(modelData.item)
                                    color: modelData.mapped === true ? Theme.text
                                                                     : Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    font.weight: Font.DemiBold
                                    elide: Text.ElideRight
                                }

                                Chip {
                                    id: resultChip
                                    label: obsDialog.resultWord(modelData)
                                    ink: obsDialog.resultInk(modelData)
                                }
                            }

                            Text {
                                width: parent.width
                                text: String(modelData.scene) + " · "
                                      + obsDialog.rowKind(modelData)
                                      + (obsDialog.rowNote(modelData) !== ""
                                         ? " · " + obsDialog.rowNote(modelData) : "")
                                color: obsDialog.rowNote(modelData) !== ""
                                       && modelData.mapped !== true ? Theme.warn : Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                                FerrousToolTip {
                                    text: obsDialog.rowNote(modelData)
                                    shown: noteRowHover.hovered
                                }

                                HoverHandler { id: noteRowHover }
                            }
                        }
                    }

                    Text {
                        anchors.centerIn: parent
                        width: parent.width - 24
                        visible: mappingList.count === 0
                        text: !obsImportBridge.available
                              ? qsTr("The mapping is the importer's answer; without the "
                                     + "bridge there is nothing to ask.")
                              : obsImportBridge.reportError !== ""
                                ? obsImportBridge.reportError
                                : obsImportBridge.busy
                                  ? qsTr("Reading the collection on a worker thread…")
                                  : qsTr("No preview yet. Pick a collection or browse a file.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingMeta
                        lineHeightMode: Text.FixedHeight
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // skipped / warnings: the importer's own reasons, never hidden
                Item {
                    width: parent.width
                    height: 24

                    SectionLabel {
                        anchors.left: parent.left
                        anchors.leftMargin: Theme.space4
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("SKIPPED (%1) · WARNINGS (%2)")
                              .arg(obsImportBridge.skipped.length)
                              .arg(obsImportBridge.warnings.length)
                    }

                    FerrousButton {
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.space4
                        anchors.verticalCenter: parent.verticalCenter
                        text: obsDialog.showSkipped ? qsTr("Hide skipped") : qsTr("Show skipped")
                        compact: true
                        enabled: obsImportBridge.skipped.length > 0
                        Accessible.description: obsImportBridge.skipped.length > 0
                                                ? qsTr("Lists each item the importer left out and why. "
                                                       + "Filters, transitions and global audio devices "
                                                       + "have no equivalent.")
                                                : qsTr("Unavailable: nothing was skipped by the importer.")
                        onClicked: obsDialog.showSkipped = !obsDialog.showSkipped

                        FerrousToolTip {
                            text: parent.enabled
                                          ? qsTr("Filters, transitions and global audio devices have "
                                                 + "no equivalent and are listed here")
                                          : qsTr("Nothing was skipped by the importer")
                            shown: parent.hovered
                        }
                    }
                }

                ScrollView {
                    // Page Up/Down and Home/End belong to the scroll area, not to a
                    // focused child: the pane is its own Tab stop and moves its own flickable
                    // (measured: with the flickable focused, Page Down left contentY at 0).
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Pane
                    Accessible.name: qsTr("Skipped items and warnings")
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
                    height: Math.max(88, Theme.scaled(88))
                    clip: true
                    ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
                    contentWidth: availableWidth

                    Column {
                        width: parent.width
                        spacing: Theme.space1

                        Repeater {
                            model: obsImportBridge.warnings

                            delegate: Text {
                                width: parent.width - Theme.space4 * 2
                                x: Theme.space4
                                text: "! " + modelData
                                color: Theme.warn
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: 13
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }

                        Repeater {
                            model: obsDialog.showSkipped ? obsImportBridge.skipped : []

                            delegate: Text {
                                width: parent.width - Theme.space4 * 2
                                x: Theme.space4
                                text: "· " + modelData.kind + ": "
                                      + (modelData.item !== undefined && modelData.item !== ""
                                         ? modelData.item + " - " : "")
                                      + (modelData.reason !== undefined && modelData.reason !== ""
                                         ? modelData.reason : modelData.message)
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: 13
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }

                        Text {
                            x: Theme.space4
                            width: parent.width - Theme.space4 * 2
                            visible: obsImportBridge.hasReport
                                     && obsImportBridge.warnings.length === 0
                                     && !obsDialog.showSkipped
                            text: obsImportBridge.skipped.length > 0
                                  ? qsTr("%1 item(s) were left out by the importer. "
                                         + "Show skipped lists each reason.")
                                    .arg(obsImportBridge.skipped.length)
                                  : qsTr("Nothing skipped; no warnings.")
                            color: obsImportBridge.skipped.length > 0 ? Theme.warn : Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            lineHeight: 13
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                        }

                        Text {
                            x: Theme.space4
                            width: parent.width - Theme.space4 * 2
                            visible: obsImportBridge.hasReport
                                     && obsDialog.showSkipped
                                     && obsImportBridge.skipped.length === 0
                            text: qsTr("Nothing was skipped by the importer.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                        }
                    }
                }
            }
        }
    }

    // Moves the tree selection without landing on a scene header.
    function stepTree(delta) {
        if (treeList.count === 0)
            return
        let index = treeList.currentIndex < 0 ? 0 : treeList.currentIndex
        const rows = obsDialog.buildTree()
        for (let guard = 0; guard < rows.length; ++guard) {
            index = Math.max(0, Math.min(rows.length - 1, index + delta))
            if (rows[index].section !== true)
                break
            if (index === 0 || index === rows.length - 1)
                break
        }
        treeList.currentIndex = index
        treeList.positionViewAtIndex(index, ListView.Contain)
        if (index >= 0 && index < rows.length && rows[index].section !== true)
            obsDialog.selectedRow = rows[index].row
    }

    // The tri-state import key. A state mark, not a control: the bridge has no
    // per-item selection, so it must not look clickable.
    component ImportKey: Rectangle {
        id: key

        property string state: "off"

        implicitWidth: 13
        implicitHeight: 13
        width: implicitWidth
        height: implicitHeight
        radius: Theme.radius3
        color: key.state === "on" ? Theme.accent
               : key.state === "mixed" ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                 Theme.accent.b, 0.35)
               : "transparent"
        border.width: Theme.borderWidth
        border.color: key.state === "off" ? Theme.border : Theme.accent

        Icon {
            anchors.centerIn: parent
            visible: key.state === "on"
            name: "check"
            color: Theme.accentInk
            size: Theme.iconSm
            tinted: true
        }

        Text {
            anchors.centerIn: parent
            visible: key.state === "mixed"
            text: "–"
            color: Theme.text
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
        }

        Accessible.ignored: true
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

        Accessible.ignored: true
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
        font.weight: Font.DemiBold
        Accessible.ignored: true
    }

    FileDialog {
        id: collectionDialog
        title: qsTr("Choose an OBS scene collection")
        nameFilters: [qsTr("OBS scene collection (*.json)"), qsTr("All files (*)")]
        onAccepted: obsImportBridge.importFile(selectedFile.toString())
    }

    FolderDialog {
        id: portableDialog
        title: qsTr("Choose the OBS data folder (the one containing 'basic')")
        onAccepted: obsImportBridge.scan(selectedFolder.toString())
    }
}
