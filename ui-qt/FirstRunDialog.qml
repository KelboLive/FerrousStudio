import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// First-run migration — the consent dialog for copying a classic (egui)
// Ferrous Studio profile into this shell.
//
// A Popup in the window's overlay layer: no KDDW dock, no schema bump, no
// native child HWND. It is shown once on a first launch when
// `ferrous_migrate_ffi.dll` finds a legacy profile and the shell has not
// answered the migration yet. Settings → "Migrate from the classic app…" opens
// it again on demand.
//
// Nothing changes until Import. The plan is the crate's redacted document:
// secret values are never present, only "redacted" (the dialog shows counts).
// The dock layout is reported only — the KDDW mapping is not implemented yet,
// and the dialog says so.
//
// Integer font.pixelSize only (Qt 6.8.3 qml.exe rejects fractional sizes).
Popup {
    id: firstRunDialog

    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.max(560, Math.min(900, (parent ? parent.width : 900) - 48))
    height: Math.max(420, Math.min(700, (parent ? parent.height : 700) - 48))
    modal: true
    dim: true
    focus: true
    padding: 0
    closePolicy: Popup.CloseOnEscape
    objectName: "firstRunDialog"

    readonly property bool applying: migrateBridge.importState === "converting"
                                     || migrateBridge.importState === "settings"
                                     || migrateBridge.importState === "collection"
    readonly property bool finished: migrateBridge.importState === "applied"
                                     || migrateBridge.importState === "failed"
                                     || migrateBridge.importState === "skipped"

    function openDialog(reload) {
        migrateBridge.clearImportResult()
        if (reload)
            migrateBridge.refresh(false)
        open()
        forceActiveFocus()
    }

    function closeDialog() {
        close()
    }

    function count(key) {
        const value = migrateBridge.counts[key]
        return value === undefined || value === null ? 0 : value
    }

    function countText(key) {
        return "" + count(key)
    }

    function layoutMappedCount() {
        if (!migrateBridge.layout || !migrateBridge.layout.mapped)
            return 0
        return migrateBridge.layout.mapped.length
    }

    function layoutLabels() {
        if (!migrateBridge.layout || !migrateBridge.layout.mapped)
            return ""
        var names = []
        for (var i = 0; i < migrateBridge.layout.mapped.length; ++i) {
            const dock = migrateBridge.layout.mapped[i]
            names.push(dock.title !== "" ? dock.title : dock.id)
        }
        return names.join(", ")
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
    }

    component Body: Text {
        width: parent ? parent.width : 0
        color: Theme.muted
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        wrapMode: Text.WordWrap
    }

    component Mono: Text {
        width: parent ? parent.width : 0
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        elide: Text.ElideMiddle
    }

    component Chip: Rectangle {
        id: chip
        property string label: ""
        property color ink: Theme.muted
        implicitWidth: chipText.implicitWidth + 14
        implicitHeight: 20
        radius: Theme.radiusSm
        color: Theme.panelFill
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

    background: Rectangle {
        color: Theme.surface
        radius: Theme.radius
        border.width: 1
        border.color: Theme.border
    }

    contentItem: Item {
        implicitWidth: 900
        implicitHeight: 700

        Column {
            anchors.fill: parent
            spacing: 0

            // ------------------------------------------------------------ header
            Item {
                width: parent.width
                height: 62

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Text {
                        text: "Migrate from the classic Ferrous Studio app"
                        color: Theme.text
                        font.family: Theme.displayFont
                        font.pixelSize: Theme.fontHeading
                        font.bold: true
                    }

                    Text {
                        text: "One-time import of your egui profile. Nothing is changed until you press Import."
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                    }
                }

                Row {
                    anchors.right: parent.right
                    anchors.rightMargin: 16
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    Chip {
                        label: migrateBridge.available
                               ? "migrate " + migrateBridge.abiVersion
                               : "migration unavailable"
                        ink: migrateBridge.available ? Theme.muted : Theme.warn
                    }

                    FerrousButton {
                        text: "Close"
                        compact: true
                        onClicked: firstRunDialog.closeDialog()
                    }
                }
            }

            Rectangle { width: parent.width; height: 1; color: Theme.lineSoft }

            // -------------------------------------------------------------- body
            ScrollView {
                id: scroll
                width: parent.width
                height: parent.height - 62 - 1 - 78 - 1
                clip: true
                contentWidth: availableWidth
                ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

                Item {
                    id: bodyHost
                    width: scroll.availableWidth
                    height: bodyColumn.height + 26

                    Column {
                    id: bodyColumn
                    x: 20
                    y: 13
                    width: parent.width - 40
                    spacing: Theme.space3

                    // Unavailable note.
                    Rectangle {
                        width: parent.width
                        height: unavailableColumn.height + 16
                        visible: !migrateBridge.available
                        color: Theme.chrome
                        border.width: 1
                        border.color: Theme.warn
                        radius: Theme.radiusSm

                        Column {
                            id: unavailableColumn
                            x: 10
                            y: 8
                            width: parent.width - 20
                            spacing: Theme.space2

                            SectionLabel { text: "MIGRATION UNAVAILABLE" }

                            Text {
                                width: parent.width
                                text: migrateBridge.detail
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // Nothing found (only reachable when opened from Settings).
                    Rectangle {
                        width: parent.width
                        height: nothingColumn.height + 16
                        visible: migrateBridge.available && !migrateBridge.busy
                                 && !migrateBridge.found
                        color: Theme.chrome
                        border.width: 1
                        border.color: Theme.border
                        radius: Theme.radiusSm

                        Column {
                            id: nothingColumn
                            x: 10
                            y: 8
                            width: parent.width - 20
                            spacing: Theme.space2

                            SectionLabel { text: "NO CLASSIC PROFILE FOUND" }

                            Text {
                                width: parent.width
                                text: migrateBridge.discoverText
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WrapAnywhere
                            }

                            Text {
                                width: parent.width
                                visible: migrateBridge.notes.length > 0
                                text: migrateBridge.notes.join("\n")
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // -------------------------------------------------- found
                    Column {
                        width: parent.width
                        visible: migrateBridge.found
                        spacing: Theme.space2

                        SectionLabel { text: "WHAT WAS FOUND" }

                        Text {
                            width: parent.width
                            text: migrateBridge.discoverText
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            wrapMode: Text.WrapAnywhere
                        }

                        Mono {
                            text: migrateBridge.configDir
                                   + (migrateBridge.envOverride ? "  ·  FERROUS_CONFIG_DIR" : "")
                        }

                        Repeater {
                            model: migrateBridge.profiles

                            Rectangle {
                                required property var modelData
                                width: parent.width
                                height: rowColumn.height + 8
                                color: Theme.panelFill
                                radius: Theme.radiusSm
                                border.width: 1
                                border.color: Theme.border

                                Column {
                                    id: rowColumn
                                    x: 8
                                    y: 4
                                    width: parent.width - 16
                                    spacing: Theme.space1

                                    Row {
                                        width: parent.width
                                        spacing: Theme.space3

                                        Text {
                                            text: "settings  ·  " + modelData.name
                                            color: Theme.text
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }

                                        Text {
                                            text: modelData.active ? "ACTIVE" : modelData.role
                                            color: modelData.active ? Theme.accent : Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }

                                        Text {
                                            text: modelData.parse
                                            color: modelData.parse === "ok" ? Theme.ok
                                                 : modelData.parse === "missing" ? Theme.faint
                                                                                 : Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }

                                        Text {
                                            visible: modelData.layout !== ""
                                            text: "layout: " + (modelData.layout !== ""
                                                               ? modelData.layout : "—")
                                            color: Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Text {
                                        width: parent.width
                                        text: modelData.path
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideMiddle
                                    }

                                    Text {
                                        width: parent.width
                                        visible: modelData.detail !== ""
                                        text: modelData.detail
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WrapAnywhere
                                    }
                                }
                            }
                        }

                        Repeater {
                            model: migrateBridge.collections

                            Rectangle {
                                required property var modelData
                                width: parent.width
                                height: collectionColumn.height + 8
                                color: Theme.panelFill
                                radius: Theme.radiusSm
                                border.width: 1
                                border.color: Theme.border

                                Column {
                                    id: collectionColumn
                                    x: 8
                                    y: 4
                                    width: parent.width - 16
                                    spacing: Theme.space1

                                    Row {
                                        width: parent.width
                                        spacing: Theme.space3

                                        Text {
                                            text: "scenes  ·  " + modelData.name
                                            color: Theme.text
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }

                                        Text {
                                            text: modelData.active ? "ACTIVE" : modelData.role
                                            color: modelData.active ? Theme.accent : Theme.faint
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }

                                        Text {
                                            text: modelData.parse
                                            color: modelData.parse === "ok" ? Theme.ok
                                                 : modelData.parse === "missing" ? Theme.faint
                                                                                 : Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Text {
                                        width: parent.width
                                        text: modelData.path
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideMiddle
                                    }

                                    Text {
                                        width: parent.width
                                        visible: modelData.detail !== ""
                                        text: modelData.detail
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        wrapMode: Text.WrapAnywhere
                                    }
                                }
                            }
                        }
                    }

                    // ------------------------------------------------ import
                    Column {
                        width: parent.width
                        visible: migrateBridge.found
                        spacing: Theme.space2

                        SectionLabel { text: "WHAT WILL BE IMPORTED" }

                        // Settings checkbox.
                        Row {
                            width: parent.width
                            spacing: Theme.space3

                            CheckBox {
                                id: settingsCheck
                                checked: migrateBridge.wantSettings
                                enabled: migrateBridge.settingsState === "ok"
                                         && !firstRunDialog.applying
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                text: "Settings"
                                onToggled: migrateBridge.wantSettings = checked
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                width: parent.width - settingsCheck.width - 12
                                text: migrateBridge.settingsState === "ok"
                                      ? countText("destinations") + " destination(s) · "
                                        + countText("hotkeys") + " hotkey(s) · "
                                        + countText("links") + " link(s) · "
                                        + countText("recording_presets") + " recording preset(s) · "
                                        + countText("soundboard_pads") + " pad(s)"
                                      : "no settings file to import"
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }

                        // Collection checkbox.
                        Row {
                            width: parent.width
                            spacing: Theme.space3

                            CheckBox {
                                id: collectionCheck
                                checked: migrateBridge.wantCollection
                                enabled: migrateBridge.collectionState === "ok"
                                         && !firstRunDialog.applying
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                text: "Scene collection"
                                onToggled: migrateBridge.wantCollection = checked
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                width: parent.width - collectionCheck.width - 12
                                text: migrateBridge.collectionState === "ok"
                                      ? countText("scenes") + " scene(s) · "
                                        + countText("sources") + " source(s) · "
                                        + countText("video_filters") + " video filter(s) · "
                                        + countText("audio_filters") + " audio filter(s)"
                                      : "no scene collection to import"
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideRight
                            }
                        }

                        Text {
                            width: parent.width
                            text: "Both are on by default. Import replaces the classic profile's "
                                  + "settings and/or the live scene collection only; it does not "
                                  + "copy files and does not change anything until you press Import."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }

                        // Overwrite confirmation (only when the engine already has scenes).
                        Rectangle {
                            width: parent.width
                            height: overwriteColumn.height + 12
                            visible: migrateBridge.overwriteRequired
                            color: Theme.chrome
                            border.width: 1
                            border.color: Theme.warn
                            radius: Theme.radiusSm

                            Column {
                                id: overwriteColumn
                                x: 10
                                y: 6
                                width: parent.width - 20
                                spacing: Theme.space1

                                CheckBox {
                                    id: overwriteCheck
                                    checked: migrateBridge.overwriteConfirmed
                                    enabled: !firstRunDialog.applying
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    text: "Replace the scene collection already open in this Qt profile"
                                    onToggled: migrateBridge.overwriteConfirmed = checked
                                }

                                Text {
                                    width: parent.width
                                    text: "This Qt profile already has scenes of its own. Importing "
                                          + "the classic collection replaces the live collection; "
                                          + "the classic files themselves are only read."
                                    color: Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }
                    }

                    // ------------------------------------------------- dropped
                    Column {
                        width: parent.width
                        visible: migrateBridge.willDrop.length > 0
                                 || migrateBridge.invalidFields.length > 0
                        spacing: Theme.space2

                        SectionLabel {
                            text: "WHAT WILL BE DROPPED (" + migrateBridge.willDrop.length
                                  + " FIELD" + (migrateBridge.willDrop.length === 1 ? "" : "S") + ")"
                        }

                        Repeater {
                            model: migrateBridge.willDrop

                            Text {
                                required property var modelData
                                width: parent.width
                                text: "· " + modelData.file + "  ·  " + modelData.path
                                color: Theme.faint
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                elide: Text.ElideMiddle
                            }
                        }

                        Text {
                            width: parent.width
                            visible: migrateBridge.invalidFields.length > 0
                            text: migrateBridge.invalidFields.length + " value(s) had the wrong type "
                                  + "or were out of range and will use their defaults."
                            color: Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }

                        Text {
                            width: parent.width
                            visible: migrateBridge.adjustedFields.length > 0
                            text: migrateBridge.adjustedFields.length + " value(s) will be clamped "
                                  + "or converted by the current settings rules."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }

                        Text {
                            width: parent.width
                            visible: migrateBridge.convertedFields.length > 0
                            text: migrateBridge.convertedFields.length + " legacy value(s) fold into "
                                  + "their current field (for example ui.reduce_motion)."
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMicro
                            wrapMode: Text.WordWrap
                        }
                    }

                    // -------------------------------------- unsupported sources
                    Column {
                        width: parent.width
                        visible: migrateBridge.skippedSources.length > 0
                        spacing: Theme.space2

                        SectionLabel {
                            text: "UNSUPPORTED SOURCES (" + migrateBridge.skippedSources.length + ")"
                        }

                        Repeater {
                            model: migrateBridge.skippedSources

                            Text {
                                required property var modelData
                                width: parent.width
                                text: "· " + modelData.scene + " / " + modelData.name
                                      + (modelData.kind !== "" ? " (" + modelData.kind + ")" : "")
                                      + " — " + modelData.reason
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // ------------------------------------------------ layout
                    Column {
                        width: parent.width
                        visible: migrateBridge.found && migrateBridge.layout !== undefined
                                 && migrateBridge.layout.state !== undefined
                        spacing: Theme.space2

                        SectionLabel { text: "DOCK LAYOUT — REPORTED, NOT APPLIED YET" }

                        Rectangle {
                            width: parent.width
                            height: layoutNoteColumn.height + 14
                            color: Theme.chrome
                            border.width: 1
                            border.color: Theme.accentDim
                            radius: Theme.radiusSm

                            Column {
                                id: layoutNoteColumn
                                x: 10
                                y: 7
                                width: parent.width - 20
                                spacing: Theme.space2

                                Text {
                                    width: parent.width
                                    text: "The classic dock arrangement is read and reported here, but "
                                          + "it is not applied: the KDDW layout mapping is not "
                                          + "implemented yet. Your current Qt layout stays as it is."
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    text: "state: " + migrateBridge.layout.state
                                          + "  ·  docks mapped: " + firstRunDialog.layoutMappedCount()
                                          + "  ·  floating windows: "
                                          + migrateBridge.layout.floatingWindows
                                          + "  ·  simple mode: "
                                          + (migrateBridge.layout.simpleMode ? "yes" : "no")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    visible: firstRunDialog.layoutLabels() !== ""
                                    text: "mapped: " + firstRunDialog.layoutLabels()
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    visible: migrateBridge.layout.cannotCarryOver !== undefined
                                             && migrateBridge.layout.cannotCarryOver.length > 0
                                    text: "cannot carry over: "
                                          + (migrateBridge.layout.cannotCarryOver !== undefined
                                             ? migrateBridge.layout.cannotCarryOver.join("; ") : "")
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }
                    }

                    // ------------------------------------------------ warnings
                    Column {
                        width: parent.width
                        visible: migrateBridge.warnings.length > 0
                        spacing: Theme.space2

                        SectionLabel {
                            text: "WARNINGS (" + migrateBridge.warnings.length + ")"
                        }

                        Repeater {
                            model: migrateBridge.warnings

                            Text {
                                required property var modelData
                                width: parent.width
                                text: "· " + modelData
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // ------------------------------------------------ blockers
                    Column {
                        width: parent.width
                        visible: migrateBridge.blocking.length > 0
                        spacing: Theme.space2

                        SectionLabel { text: "BLOCKERS" }

                        Repeater {
                            model: migrateBridge.blocking

                            Text {
                                required property var modelData
                                width: parent.width
                                text: "· " + modelData.file + " (" + modelData.code + "): "
                                      + modelData.message
                                color: Theme.rec
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // Secret policy (count only, never a value).
                    Text {
                        width: parent.width
                        visible: migrateBridge.secrets.length > 0
                        text: migrateBridge.secrets.length + " secret value(s) are carried into the "
                              + "engine without being shown here or written to a log."
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                    }

                    // Import result banner.
                    Rectangle {
                        width: parent.width
                        height: resultColumn.height + 14
                        visible: migrateBridge.importText !== "" && firstRunDialog.finished
                        color: Theme.panelFill
                        border.width: 1
                        border.color: migrateBridge.importState === "applied" ? Theme.ok
                                      : migrateBridge.importState === "failed" ? Theme.rec
                                                                              : Theme.border
                        radius: Theme.radiusSm

                        Column {
                            id: resultColumn
                            x: 10
                            y: 7
                            width: parent.width - 20
                            spacing: Theme.space1

                            Text {
                                width: parent.width
                                text: migrateBridge.importText
                                color: migrateBridge.importState === "applied" ? Theme.ok
                                      : migrateBridge.importState === "failed" ? Theme.rec
                                                                              : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                width: parent.width
                                visible: migrateBridge.done
                                text: "This answer is saved; the wizard will not appear again on "
                                      + "launch. Re-run it from View → Settings… → "
                                      + "Migrate from the classic app…"
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                wrapMode: Text.WordWrap
                            }
                        }
                    }

                    Item { width: 1; height: 4 }
                    }
                }
            }

            Rectangle { width: parent.width; height: 1; color: Theme.lineSoft }

            // ------------------------------------------------------------ footer
            Item {
                width: parent.width
                height: 78

                Column {
                    anchors.left: parent.left
                    anchors.leftMargin: 20
                    anchors.right: importRow.left
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space1

                    Text {
                        width: parent.width
                        text: migrateBridge.importText !== ""
                              ? migrateBridge.importText
                              : firstRunDialog.applying
                                ? "Working… this can take a few seconds."
                                : "Nothing is changed until you press Import. Skip is remembered."
                        color: migrateBridge.importState === "failed" ? Theme.rec
                              : migrateBridge.importState === "applied" ? Theme.ok
                                                                        : Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMicro
                        wrapMode: Text.WordWrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                    }

                    Text {
                        width: parent.width
                        text: "The classic files are only read; the plan is redacted."
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        elide: Text.ElideRight
                    }
                }

                Row {
                    id: importRow
                    anchors.right: parent.right
                    anchors.rightMargin: 20
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: Theme.space3

                    FerrousButton {
                        text: "Skip for now"
                        compact: true
                        enabled: migrateBridge.available && !firstRunDialog.applying
                        onClicked: {
                            migrateBridge.skipNow()
                            firstRunDialog.closeDialog()
                        }
                    }

                    FerrousButton {
                        visible: !firstRunDialog.finished
                        text: migrateBridge.importState === "converting"
                              || migrateBridge.importState === "settings"
                              || migrateBridge.importState === "collection"
                              ? "Importing…" : "Import"
                        accent: true
                        enabled: migrateBridge.canImport
                        opacity: enabled ? 1.0 : 0.45
                        onClicked: migrateBridge.importNow()
                    }

                    FerrousButton {
                        visible: firstRunDialog.finished
                        text: "Close"
                        accent: migrateBridge.importState === "applied"
                        onClicked: firstRunDialog.closeDialog()
                    }
                }
            }
        }
    }
}
