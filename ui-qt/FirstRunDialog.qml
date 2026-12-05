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
// The dock layout is applied by the shell (DockLayoutController) after the
// settings/scene halves; the section below says what was applied and what a
// KDDW projection cannot carry.
//
// Integer font.pixelSize only (Qt 6.8.3 qml.exe rejects fractional sizes).
FerrousDialog {
    id: firstRunDialog

    implicitWidth: 900
    implicitHeight: 700
    title: qsTr("Migrate from the classic Ferrous Studio app")
    subtitle: qsTr("One-time import of your egui profile. Nothing is changed until you "
                   + "press Import.")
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

    // What the KDDW projection cannot carry: the per-plan entries recorded by
    // the apply (custom docks, crate warnings) when there are any, otherwise
    // the fixed limits so the dialog is honest before Import too.
    function notCarriedLabels() {
        if (migrateBridge.layoutNotCarried && migrateBridge.layoutNotCarried.length > 0)
            return migrateBridge.layoutNotCarried
        return migrateBridge.layoutLimits
    }

    component SectionLabel: Text {
        color: Theme.text
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontMeta
        font.weight: Font.DemiBold
        font.letterSpacing: Theme.uppercaseHeaders ? 1.2 : 0
    }

    component Body: Text {
        width: parent ? parent.width : 0
        color: Theme.muted
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontBody
        lineHeight: 16
        lineHeightMode: Text.FixedHeight
        wrapMode: Text.WordWrap
    }

    component Mono: Text {
        width: parent ? parent.width : 0
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMeta
        elide: Text.ElideMiddle
    }

    headerActions: [
        FerrousButton {
            text: qsTr("Close")
            compact: true
            onClicked: firstRunDialog.closeDialog()
        }
    ]

    footerText: migrateBridge.importText !== ""
                ? migrateBridge.importText
                : firstRunDialog.applying
                  ? qsTr("Working… this can take a few seconds.")
                  : qsTr("Nothing is changed until you press Import. Skip is remembered.")
    footerTextWarn: migrateBridge.importState === "failed"

    footerActions: [
        FerrousButton {
            text: qsTr("Skip for now")
            compact: true
            enabled: migrateBridge.available && !firstRunDialog.applying
            onClicked: {
                migrateBridge.skipNow()
                firstRunDialog.closeDialog()
            }
        },
        FerrousButton {
            visible: !firstRunDialog.finished
            text: migrateBridge.importState === "converting"
                  || migrateBridge.importState === "settings"
                  || migrateBridge.importState === "collection"
                  ? qsTr("Importing…") : qsTr("Import")
            accent: true
            implicitHeight: Theme.controlMd
            enabled: migrateBridge.canImport
            onClicked: migrateBridge.importNow()
        },
        FerrousButton {
            visible: firstRunDialog.finished
            text: qsTr("Close")
            accent: migrateBridge.importState === "applied"
            implicitHeight: Theme.controlMd
            onClicked: firstRunDialog.closeDialog()
        }
    ]

    // -------------------------------------------------------------- body
    ScrollView {
        // Page Up/Down and Home/End belong to the scroll area, not to a
        // focused child: the pane is its own Tab stop and moves its own flickable
        // (measured: with the flickable focused, Page Down left contentY at 0).
        activeFocusOnTab: true
        Accessible.role: Accessible.Pane
        Accessible.name: qsTr("Migration preview")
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
        id: scroll
        anchors.fill: parent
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

                            FerrousCheck {
                                id: settingsCheck
                                checked: migrateBridge.wantSettings
                                enabled: migrateBridge.settingsState === "ok"
                                         && !firstRunDialog.applying
                                font.pixelSize: Theme.fontBody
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

                            FerrousCheck {
                                id: collectionCheck
                                checked: migrateBridge.wantCollection
                                enabled: migrateBridge.collectionState === "ok"
                                         && !firstRunDialog.applying
                                font.pixelSize: Theme.fontBody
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

                                FerrousCheck {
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

                        SectionLabel {
                            text: migrateBridge.layoutApplied
                                  ? "DOCK LAYOUT — APPLIED"
                                  : migrateBridge.layoutApplyState === "refused"
                                    ? "DOCK LAYOUT — NOT APPLIED"
                                    : "DOCK LAYOUT — APPLIED ON IMPORT"
                        }

                        Rectangle {
                            width: parent.width
                            height: layoutNoteColumn.height + 14
                            color: Theme.chrome
                            border.width: 1
                            border.color: migrateBridge.layoutApplied ? Theme.ok
                                          : migrateBridge.layoutApplyState === "refused"
                                            ? Theme.warn : Theme.accentDim
                            radius: Theme.radiusSm

                            Column {
                                id: layoutNoteColumn
                                x: 10
                                y: 7
                                width: parent.width - 20
                                spacing: Theme.space2

                                // Status line: what was applied (or why not).
                                Text {
                                    width: parent.width
                                    visible: migrateBridge.layoutApplyText !== ""
                                    text: migrateBridge.layoutApplyText
                                    color: migrateBridge.layoutApplied ? Theme.ok : Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    visible: !migrateBridge.layoutApplied
                                             && migrateBridge.layoutApplyState !== "refused"
                                    text: "The classic arrangement is applied through the Qt dock "
                                          + "layout when you press Import: the same panels, the "
                                          + "same order, the same tab groups. Nothing is applied "
                                          + "before that."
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
                            }
                        }

                        // What a KDDW projection cannot carry. After an apply the
                        // per-plan entries (custom docks, crate warnings) come
                        // first, then the fixed limits.
                        Column {
                            width: parent.width
                            spacing: Theme.space1

                            Text {
                                width: parent.width
                                text: "cannot carry over ("
                                      + firstRunDialog.notCarriedLabels().length + ")"
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMicro
                                font.weight: Font.DemiBold
                            }

                            Repeater {
                                model: firstRunDialog.notCarriedLabels()

                                Text {
                                    required property string modelData
                                    width: parent.width
                                    text: "· " + modelData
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

}

